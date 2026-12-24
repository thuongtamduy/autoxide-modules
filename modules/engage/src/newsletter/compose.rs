//! Dựng thư quảng cáo: nhãn ở chủ đề, thân đã lọc, chân thư theo luật, header huỷ một chạm. Người soạn không bỏ được phần nào của
//! máy chủ: chủ đề, chân thư và header dựng lúc gửi, từ cài đặt của khách.
//!
//! Thứ tự của chân thư là của luật: thông tin người gửi (NĐ 91/2020/NĐ-CP Điều 19) đặt LIỀN TRƯỚC phần từ chối (Điều 20), và
//! phần từ chối ở cuối thư.

use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::mail::{Mail, MailTemplate};

use super::entity::{Campaign, List};
use super::settings::{Sender, host_of, with_token};

/// Nhãn thư quảng cáo, ở vị trí đầu tiên của chủ đề (NĐ 91/2020/NĐ-CP Điều 18; hiệu lực 01/10/2020). Luật nhận hai nhãn này.
const LABEL_VI: &str = "[QC]";
const LABEL_EN: &str = "[AD]";

const FOOTER: MailTemplate = MailTemplate::new(
    "engage.mail.newsletter",
    "{label} {subject}",
    "Sender: {name}\nPhone: {phone}\nEmail: {email}\nAddress: {address}\nWebsite: {website}{social}\n\nYou receive this mail because you subscribed to “{list}”. You have the right to refuse every advertisement from us, in any of these ways:\n- On the website: {link}\n- By email: write to {email}\n- By phone: call {phone}\n",
);

/// Vạch ngăn thân với chân thư ở bản chữ thuần. Không dùng `-- `: ứng dụng thư coi đó là chữ ký rồi gập hay làm mờ phần sau nó.
const RULE: &str = "----------------------------------------";

/// Nhãn theo ngôn ngữ của danh sách.
fn label(language: Language) -> &'static str {
    match language {
        Language::Vi => LABEL_VI,
        _ => LABEL_EN,
    }
}

/// Chủ đề người soạn gõ kèm nhãn (hay thứ giống nhãn) thì bỏ đi: nhãn thật do máy chủ thêm, một lần.
pub(crate) fn bare_subject(subject: &str) -> &str {
    let mut rest = subject.trim();
    loop {
        let known = [LABEL_VI, LABEL_EN].into_iter().find_map(|label| {
            let head = rest.get(..label.len())?;
            head.eq_ignore_ascii_case(label).then(|| rest.get(label.len()..)).flatten()
        });
        match known {
            Some(after) => rest = after.trim_start(),
            None => return rest,
        }
    }
}

/// Lá thư của `campaign` tới `to`; `token` là token riêng của lá thư này, đã mang ID khách (`tenancy::link_token`).
pub(crate) fn campaign_mail(
    translations: &Translations,
    campaign: &Campaign,
    list: &List,
    sender: &Sender,
    to: &str,
    token: &str,
) -> Mail {
    let language = super::service::language(&list.locale);
    let link = with_token(&sender.preferences_link, token);
    let (subject, below) =
        footer(translations, language, campaign, list, sender, &link, str::to_owned);
    let text = format!("{}\n\n{RULE}\n{below}", campaign.body_text);
    let mut mail = Mail::new(to, subject, text)
        .reply_to(sender.email.clone())
        .header(
            "List-Unsubscribe",
            format!(
                "<{}/api/v1/engage/public/newsletter/unsubscribe?token={token}>",
                sender.api_url
            ),
        )
        .header("List-Unsubscribe-Post", "List-Unsubscribe=One-Click")
        .header("List-Id", format!("<{}.{}>", list.key, list_host(sender)));
    if let Some(body) = &campaign.body_html {
        let link = format!("<a href=\"{0}\">{0}</a>", escape(&link));
        let (_, below) = footer(translations, language, campaign, list, sender, &link, escape);
        let below = below.replace('\n', "<br>\n");
        // `clear`: bảng căn trái / phải trong thân (mẫu thư hai cột) không kéo chân thư lên nằm cạnh nó.
        mail = mail.html(format!(
            "<!doctype html>\n<html lang=\"{}\"><head><meta charset=\"utf-8\"></head><body>\n<div>{body}</div>\n<br clear=\"all\">\n<hr style=\"clear:both\">\n<p style=\"clear:both\">{below}</p>\n</body></html>\n",
            language.tag()
        ));
    }
    mail
}

/// Tên miền trong `List-Id`: của website; tên miền có dấu thì dùng của API (luôn là ASCII), vì header chỉ mang được ASCII.
fn list_host(sender: &Sender) -> &str {
    let website = host_of(&sender.preferences_link);
    if website.is_ascii() { website } else { host_of(&sender.api_url) }
}

/// Chủ đề và chân thư. `quote` đổi chữ của khách cho hợp nơi đặt (giữ nguyên trong chữ thuần, thoát trong HTML); `link` đã sẵn.
fn footer(
    translations: &Translations,
    language: Language,
    campaign: &Campaign,
    list: &List,
    sender: &Sender,
    link: &str,
    quote: fn(&str) -> String,
) -> (String, String) {
    let social = sender.social.as_deref().map(|page| format!("\n{}", quote(page)));
    let values = [
        ("name", quote(&sender.name)),
        ("phone", quote(&sender.phone)),
        ("email", quote(&sender.email)),
        ("address", quote(&sender.address)),
        ("website", quote(&sender.website)),
        ("social", social.unwrap_or_default()),
        ("list", quote(&list.name)),
        ("link", link.to_owned()),
        ("label", label(language).to_owned()),
        ("subject", campaign.subject.clone()),
    ];
    let params: Vec<(&str, &str)> =
        values.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let rendered = FOOTER.render(translations, language, &params);
    (rendered.subject, rendered.text)
}

/// Thoát chữ để đặt trong HTML (thân hay thuộc tính trong ngoặc kép).
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nhan_quang_cao_khong_lap_va_khong_gia() {
        assert_eq!(bare_subject("  [QC] [ad][Qc]  Tin tuần "), "Tin tuần");
        assert_eq!(bare_subject("[QCx] Tin"), "[QCx] Tin");
        assert_eq!(bare_subject("Đà"), "Đà");
    }
}
