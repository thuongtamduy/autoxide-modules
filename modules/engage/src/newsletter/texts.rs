//! Thư hệ thống của bản tin: xác nhận đăng ký, báo đã nhận yêu cầu từ chối, báo đã xoá dữ liệu. Không phải thư quảng cáo nên
//! KHÔNG được có nội dung quảng bá (`docs/DECISIONS.md`): chỉ tên người gửi, tên danh sách và điều người nhận cần biết. Không chép
//! chữ người xem gõ vào thư: form không thể bị dùng để gửi lời nhắn cho người khác.
//!
//! Câu tiếng Anh ở đây, tiếng Việt ở `locales/vi.json`.

use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::mail::{Mail, MailTemplate};
use autoxide_kernel::time::{TimeZone, Timestamp};

use super::privacy::Held;

const CONFIRM: MailTemplate = MailTemplate::new(
    "engage.mail.newsletter_confirm",
    "Confirm your newsletter subscription",
    "Hello,\n\nSomeone, probably you, asked {sender} to send these newsletters to this address:\n\n{lists}\n\nIf you agree, open this page and confirm:\n{link}\n\nThe link works until {until}. If you did not ask for this, ignore this mail: you will receive no newsletter.\n",
);

const REFUSAL: MailTemplate = MailTemplate::new(
    "engage.mail.newsletter_refusal",
    "We received your request to stop our newsletters",
    "Hello,\n\n{sender} received your request on {received} to stop receiving:\n\n{lists}\n\nWe stopped sending on {stopped}. This is the only mail about this request.\n",
);

const REFUSAL_ALL: MailTemplate = MailTemplate::new(
    "engage.mail.newsletter_refusal_all",
    "We received your request to stop all our newsletters",
    "Hello,\n\n{sender} received your request on {received} to stop receiving any newsletter from us.\n\nWe stopped sending on {stopped}. This is the only mail about this request.\n",
);

const ERASED: MailTemplate = MailTemplate::new(
    "engage.mail.newsletter_erased",
    "Your newsletter data was deleted",
    "Hello,\n\n{sender} deleted your newsletter data on {erased}: your address, your name and your subscriptions. You will receive no newsletter from us.\n\nWe must keep the proof of your consents and refusals (their times and texts) until {until}, because the law requires it (Decree 91/2020/ND-CP, Article 11). Your address is not in it: only a code that cannot be turned back into the address. We also use that code to make sure we do not write to you again.\n",
);

const ERASED_ALL: MailTemplate = MailTemplate::new(
    "engage.mail.newsletter_erased_all",
    "Your newsletter data was deleted",
    "Hello,\n\n{sender} deleted your newsletter data on {erased}. We keep nothing about your address, and you will receive no newsletter from us.\n",
);

const ERASED_BLOCKED: MailTemplate = MailTemplate::new(
    "engage.mail.newsletter_erased_blocked",
    "Your newsletter data was deleted",
    "Hello,\n\n{sender} deleted your newsletter data on {erased}. You will receive no newsletter from us.\n\nTo keep that promise we keep one thing: a code made from your address that cannot be turned back into it, as long as we send newsletters. Write to us if you want it deleted too.\n",
);

/// Giờ Việt Nam (UTC+7, không đổi giờ mùa hè), dạng `14:05 22/12/2026 (GMT+7)`: mốc giờ trong thư là bằng chứng theo luật Việt
/// Nam nên không theo múi giờ của máy chủ.
fn local_time(at: Timestamp) -> String {
    let Some(zone) = TimeZone::fixed(7 * 3_600) else { return at.to_rfc3339() };
    let local = at.to_local(&zone);
    let (date, time) = (local.date(), local.time());
    format!(
        "{:02}:{:02} {:02}/{:02}/{} (GMT+7)",
        time.hour(),
        time.minute(),
        date.day(),
        date.month(),
        date.year()
    )
}

fn bullets(names: &[&str]) -> String {
    names.iter().map(|name| format!("- {name}")).collect::<Vec<_>>().join("\n")
}

/// Thư hỏi có đúng là người đó muốn đăng ký không.
pub(crate) fn confirm(
    translations: &Translations,
    language: Language,
    to: &str,
    sender: &str,
    lists: &[&str],
    link: &str,
    until: Timestamp,
) -> Mail {
    let (lists, until) = (bullets(lists), local_time(until));
    let params =
        [("sender", sender), ("lists", lists.as_str()), ("link", link), ("until", until.as_str())];
    CONFIRM.mail(to, translations, language, &params)
}

/// Thư báo đã nhận yêu cầu từ chối, đủ giờ nhận và giờ ngừng (NĐ 91/2020/NĐ-CP Điều 20 khoản 3). `lists` rỗng: mọi bản tin.
pub(crate) fn refusal(
    translations: &Translations,
    language: Language,
    to: &str,
    sender: &str,
    lists: &[&str],
    (received, stopped): (Timestamp, Timestamp),
) -> Mail {
    let (received, stopped) = (local_time(received), local_time(stopped));
    let names = bullets(lists);
    let params = [
        ("sender", sender),
        ("lists", names.as_str()),
        ("received", received.as_str()),
        ("stopped", stopped.as_str()),
    ];
    let template = if lists.is_empty() { REFUSAL_ALL } else { REFUSAL };
    template.mail(to, translations, language, &params)
}

/// Thư báo đã xoá dữ liệu, kèm phần còn phải giữ và tới bao giờ (Luật 91/2025/QH15 Điều 14 khoản 5); không giữ gì thì nói vậy.
pub(crate) fn erased(
    translations: &Translations,
    language: Language,
    to: &str,
    sender: &str,
    erased: Timestamp,
    held: &Held,
) -> Mail {
    let template = match held {
        Held { until: Some(_), .. } => ERASED,
        Held { until: None, blocked: true } => ERASED_BLOCKED,
        Held { until: None, blocked: false } => ERASED_ALL,
    };
    let (erased, until) = (local_time(erased), held.until.map(local_time).unwrap_or_default());
    let params = [("sender", sender), ("erased", erased.as_str()), ("until", until.as_str())];
    template.mail(to, translations, language, &params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gio_trong_thu_la_gio_viet_nam() {
        let at = Timestamp::parse_rfc3339("2026-12-22T17:05:09Z").unwrap();
        assert_eq!(local_time(at), "00:05 23/12/2026 (GMT+7)");
    }
}
