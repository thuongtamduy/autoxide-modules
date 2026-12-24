//! Thư báo có bài mới, xếp cùng transaction với bài gửi: bài lưu được thì thư chắc chắn được xếp, bài bị huỷ thì không có thư.
//!
//! - Người nhận chỉ là `notify_emails` do người quản trị đặt, không bao giờ lấy từ bài gửi: form không thành máy chuyển
//!   tiếp thư rác. `Reply-To` là email người gửi, để người phụ trách trả lời thẳng.
//! - Chữ thuần; tiêu đề chỉ có tên form, không có chữ của người gửi.

use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::mail::{Mail, MailTemplate};
use autoxide_kernel::secret::sha256;

use crate::forms::answers::{Answers, as_text, sender_email};
use crate::forms::entity::SubmissionRow;
use crate::forms::service::Form;
use crate::forms::texts::text;

const NEW_SUBMISSION: MailTemplate = MailTemplate::new(
    "engage.mail.form_submission",
    "New submission: {form}",
    "Someone sent the form \"{form}\".\n\n{answers}\n\nSent at {sent_at} (UTC). Submission {id}.\n\nThis mail holds \
     personal data: use it only to answer this request.\n",
);

/// Thư báo bài `row` của `form`, mỗi người nhận một thư. `form` là đúng phiên bản người gửi đã điền.
pub(crate) fn mails(
    translations: &Translations,
    form: &Form,
    row: &SubmissionRow,
    given: &Answers,
) -> Vec<Mail> {
    let locale = form.row.default_locale.as_str();
    let language = Language::from_tag(locale).unwrap_or(Language::En);
    // Dòng sau của câu trả lời nhiều dòng thụt vào, để chữ của người gửi không giả được thành một câu trả lời khác.
    let answers: Vec<String> = form
        .fields
        .iter()
        .filter_map(|field| {
            let value = as_text(given.get(&field.key)?).replace('\n', "\n    ");
            // Ô đồng ý: nhãn là cả đoạn chữ dài, nêu khoá là đủ.
            let label = match field.consent() {
                Some(_) => field.key.as_str(),
                None => text(&field.label, locale, locale).unwrap_or(&field.key),
            };
            Some(format!("{label}: {value}"))
        })
        .collect();
    let (answers, id) = (answers.join("\n"), row.id.to_string());
    let sent_at = row.created_at.format("%Y-%m-%d %H:%M").to_string();
    let params = [
        ("form", form.row.name.as_str()),
        ("answers", answers.as_str()),
        ("id", id.as_str()),
        ("sent_at", sent_at.as_str()),
    ];
    let reply_to = sender_email(&form.fields, given);
    form.notify_emails
        .iter()
        .map(|to| {
            let mail = NEW_SUBMISSION.mail(to, translations, language, &params);
            // Băm địa chỉ: khoá có độ dài cố định, và không chép email vào hàng đợi thêm lần nữa.
            let mail = mail.dedupe_key(format!("engage.form_submission:{id}:{}", sha256(to)));
            match &reply_to {
                Some(sender) => mail.reply_to(sender.as_str()),
                None => mail,
            }
        })
        .collect()
}
