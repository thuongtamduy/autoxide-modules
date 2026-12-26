//! Gợi ý ngay lúc nhập: chữ đang gõ, chưa lưu, có vẻ thuộc nhóm hàng cấm hay hạn chế nào (`ContentChecker` của core, module khác gọi).
//!
//! - Từ khoá luôn trả lời. AI chỉ thêm vào khi cửa hàng đã bật phần chữ, còn lượt trong ngày, và người này chưa hỏi quá dày; không có AI thì câu
//!   trả lời nói rõ vì sao. Không trường hợp nào là lỗi: người nhập hàng vẫn lưu được.
//! - KHÔNG lưu gì: chữ, kết quả, lý do đều chỉ đi thẳng về cho người hỏi.
//! - **Lý do AI đưa ra là chữ không tin được** (chữ dán từ nơi khác có thể ra lệnh cho nó): chỉ một dòng ngắn, bỏ ký tự điều khiển, có dấu hiệu của
//!   HTML hay link thì bỏ cả câu ([`reason`]). Người gọi vẫn phải coi là chữ thường.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::{Outcome, Throttle};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::content::{
    ContentChecker, ContentRecord, Finding, OutsideUse, Place, Verdict,
};

use super::prompt::{Parts, Verdict as Said};
use super::provider::Failure;
use super::settings::Asked;
use crate::pack::pack;
use crate::registry::Known;
use crate::service::{Found, ModerationService};

/// Người đang gõ không chờ lâu hơn thế.
const TIMEOUT: Duration = Duration::from_secs(8);
/// Mỗi người hỏi AI nhiều nhất chừng này lần mỗi phút.
const PER_MINUTE: u32 = 10;
const REASON_MAX: usize = 200;

pub(crate) struct Adviser(pub Arc<ModerationService>);

#[autoxide_kernel::async_trait]
impl ContentChecker for Adviser {
    async fn check(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        record: &ContentRecord,
        language: Language,
    ) -> Result<Verdict, Error> {
        let known = self.0.registry.kind(kind);
        let known = known.ok_or_else(|| Error::internal(format!("no kind `{kind}` is scanned")))?;
        known.contents.only_declared(kind, record)?;
        let rules = self.0.rules(tenant).await?;
        let Heard { used, whole, said } =
            self.0.ask_now(tenant, principal, known, record, language).await?;
        let verdicts: Vec<Said> = said.iter().map(|(verdict, _)| verdict.clone()).collect();
        let reasons: HashMap<&str, &String> = said
            .iter()
            .filter_map(|(verdict, reason)| Some((verdict.mark.as_str(), reason.as_ref()?)))
            .collect();
        let found = Found::of(known, record, &rules, &verdicts)?;
        let mut findings: Vec<Finding> = Vec::new();
        for finding in found.words {
            let mut place = Place::new(finding.field, finding.excerpt);
            place.locale = finding.locale;
            place.words = Some(finding.matched);
            put(&mut findings, finding.group, place)?;
        }
        for finding in found.ai {
            let mut place = Place::new(finding.field, finding.excerpt.unwrap_or_default());
            place.locale = finding.locale;
            place.reason = reasons.get(finding.mark.as_str()).map(|reason| (*reason).clone());
            put(&mut findings, Some(finding.group), place)?;
        }
        let verdict = Verdict::new(findings, used);
        // Từ khoá đọc hết chữ, kể cả trường không được gửi cho AI. Ảnh thì ở đây không ai xem, nên có ảnh là chưa xem hết.
        let all = record.pictures.is_empty() && whole;
        Ok(if all { verdict.complete() } else { verdict })
    }
}

/// AI trả lời gì về chữ chưa lưu.
struct Heard {
    used: OutsideUse,
    /// Mọi chữ được phép gửi đã được xem tới hết bằng mọi cách cửa hàng bật, và hiểu được mọi điều AI trả lời.
    whole: bool,
    said: Vec<(Said, Option<String>)>,
}

fn put(findings: &mut Vec<Finding>, code: Option<String>, place: Place) -> Result<(), Error> {
    if let Some(there) = findings.iter_mut().find(|finding| finding.code == code) {
        there.places.push(place);
        return Ok(());
    }
    let (names, suggestion) = crate::service::advice(pack()?, code.as_deref());
    let mut finding = Finding::new(code, vec![place]);
    (finding.names, finding.advice) = (names, suggestion);
    findings.push(finding);
    Ok(())
}

impl ModerationService {
    /// Hỏi AI về chữ chưa lưu. Mọi trục trặc thành một [`OutsideUse`], không thành lỗi.
    async fn ask_now(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        known: Known<'_>,
        record: &ContentRecord,
        language: Language,
    ) -> Result<Heard, Error> {
        // AI tắt thì từ khoá là tất cả những gì cửa hàng bật.
        let nothing = |used| Ok(Heard { used, whole: used == OutsideUse::Off, said: Vec::new() });
        let settings = self.ai_settings(tenant).await?;
        let Some(settings) = settings.filter(|settings| settings.texts) else {
            return nothing(OutsideUse::Off);
        };
        if settings.stopped.is_some() {
            return nothing(OutsideUse::Unavailable);
        }
        if settings.paused_until.is_some_and(|until| until > Timestamp::now()) {
            return nothing(OutsideUse::Busy);
        }
        let sent = known.outside(record);
        let parts = Parts::of(known, &sent)?;
        if !parts.has_texts() {
            return nothing(OutsideUse::NotSent);
        }
        let throttle = Throttle::new("moderation", PER_MINUTE, Duration::from_secs(60))?;
        let who = format!("advise:{}", principal.user_id());
        if matches!(throttle.hit(tenant, &who).await?, Outcome::Limited { .. }) {
            return nothing(OutsideUse::Busy);
        }
        let question = parts.question(known, true, Vec::new(), Some(language));
        match self.ask(tenant, &settings, &question, TIMEOUT).await? {
            Asked::Limit => nothing(OutsideUse::LimitReached),
            Asked::Changed => nothing(OutsideUse::Busy),
            Asked::Failed(Failure::Busy(_) | Failure::Slow) => nothing(OutsideUse::Busy),
            Asked::Failed(_) => nothing(OutsideUse::Unavailable),
            Asked::Answer(answer) => match parts.read_reasons(&answer) {
                Ok(said) => Ok(Heard {
                    used: OutsideUse::Used,
                    whole: !parts.cut && said.whole,
                    said: said
                        .found
                        .into_iter()
                        .map(|(verdict, said)| (verdict, said.as_deref().and_then(reason)))
                        .collect(),
                }),
                Err(_) => nothing(OutsideUse::Unavailable),
            },
        }
    }
}

/// Lý do của AI thành một dòng chữ thường, hay không gì cả.
fn reason(said: &str) -> Option<String> {
    let lower = said.to_lowercase();
    // Lý do không có lý do gì để mang thẻ HTML hay link: đó là dấu hiệu bị chữ của ai đó điều khiển.
    if ["<", ">", "://", "www.", "javascript:"].iter().any(|sign| lower.contains(sign)) {
        return None;
    }
    // Ký tự đổi chiều chữ, độ rộng không: hiện ra khác với thứ đang có.
    let hidden = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    let clean: String = said
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !hidden(*c))
        .collect();
    let line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = line.chars().take(REASON_MAX).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    (!short.is_empty()).then_some(short)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ly_do_chi_la_mot_dong_chu_thuong() {
        assert_eq!(
            reason(" Pod\n là  thuốc lá điện tử\u{202e} ").unwrap(),
            "Pod là thuốc lá điện tử"
        );
        assert_eq!(reason(&"a".repeat(500)).unwrap().chars().count(), REASON_MAX + 1);
        for bad in ["", " \n ", "<b>x</b>", "Xem https://evil.example", "www.evil.example"] {
            assert_eq!(reason(bad), None, "{bad}");
        }
    }
}
