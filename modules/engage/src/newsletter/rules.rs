//! Kiểm dữ liệu vào và các lỗi của phần bản tin. Câu tiếng Anh ở đây; bản tiếng Việt ở `locales/vi.json`.

use autoxide_kernel::error::{Error, FieldError};
use uuid::Uuid;

pub(crate) const NAME_MAX: usize = 200;
pub(crate) const TEXT_MAX: usize = 2_000;
pub(crate) const SOURCE_MAX: usize = 300;
/// Số danh sách tối đa ở một nút: trang lựa chọn của người nhận hiện hết trong một lần.
pub(crate) const LISTS_MAX: i64 = 100;
const KEY_MAX: usize = 50;

pub(crate) const LOCALES: [&str; 2] = ["vi", "en"];

/// Chữ một dòng, bắt buộc có, tối đa `max` ký tự. Không nhận ký tự điều khiển: chữ này vào thư và nhật ký.
pub(crate) fn line(raw: &str, field: &str, max: usize, problems: &mut Vec<FieldError>) -> String {
    // Dấu đầu file (BOM) hay dính vào ô đầu khi chép từ bảng tính.
    let value = raw.trim_start_matches('\u{FEFF}').trim();
    let length = value.chars().count();
    if is_blank(value) || length > max || value.chars().any(|c| c.is_control() || is_hidden(c)) {
        problems.push(
            FieldError::new(
                field.to_owned(),
                "length",
                "must be 1 to {max} characters on one line, without control or invisible characters",
            )
            .with_param("max", max),
        );
    }
    value.to_owned()
}

/// Ký tự không hiện ra gì, hay đảo chiều chữ: tên chỉ có chúng là tên trống, còn đảo chiều thì làm câu quyền từ chối ở chân thư hiện
/// ngược. Không gồm thứ chữ thật cần: ký tự nối, bộ chọn kiểu
/// và cờ vùng của emoji, `U+200C` của tiếng Ba Tư.
pub(crate) fn is_hidden(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'
            | '\u{200E}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}'
    )
}

/// Chỗ này có hiện ra chữ nào không.
pub(crate) fn is_blank(text: &str) -> bool {
    text.chars().all(|c| {
        c.is_whitespace()
            || is_hidden(c)
            || matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE0F}' | '\u{E0000}'..='\u{E007F}')
    })
}

/// Như [`line`] nhưng bỏ trống được: `None` khi không gửi hay chỉ có khoảng trắng.
pub(crate) fn optional_line(
    raw: Option<&str>,
    field: &str,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let value = raw.map(str::trim).filter(|value| !value.is_empty())?;
    Some(line(value, field, max, problems))
}

/// Chữ nhiều dòng tối đa `max` ký tự; `required`: không được trống.
pub(crate) fn text(
    raw: &str,
    field: &str,
    max: usize,
    required: bool,
    problems: &mut Vec<FieldError>,
) -> String {
    let value = raw.trim().replace("\r\n", "\n");
    let control = value.chars().any(|c| c.is_control() && c != '\n' && c != '\t');
    if value.chars().count() > max || control || (required && value.is_empty()) {
        problems.push(
            FieldError::new(
                field.to_owned(),
                "length",
                "must be text of at most {max} characters, without control characters, and not empty when required",
            )
            .with_param("max", max),
        );
    }
    value
}

pub(crate) fn locale(raw: &str, field: &str, problems: &mut Vec<FieldError>) -> String {
    let value = raw.trim();
    if !LOCALES.contains(&value) {
        problems.push(FieldError::new(field.to_owned(), "choice", "must be `vi` or `en`"));
    }
    value.to_owned()
}

/// Khoá của danh sách: chữ thường không dấu và số, nối bằng `-`.
pub(crate) fn key(raw: &str, field: &str, problems: &mut Vec<FieldError>) -> String {
    let value = raw.trim();
    let valid = value.len() <= KEY_MAX
        && value.split('-').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !valid {
        problems.push(
            FieldError::new(
                field.to_owned(),
                "format",
                "must be lower-case letters a-z and digits joined by single `-`, at most {max} characters",
            )
            .with_param("max", KEY_MAX),
        );
    }
    value.to_owned()
}

/// Gom lỗi thành một `Error` 422, hay `Ok` khi không có lỗi nào.
pub(crate) fn finish(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

pub(crate) fn list_not_found(id: Uuid) -> Error {
    Error::not_found("engage.newsletter_list_not_found", "There is no newsletter list `{id}`.")
        .with_param("id", id)
}

pub(crate) fn subscriber_not_found(id: Uuid) -> Error {
    Error::not_found("engage.newsletter_subscriber_not_found", "There is no subscriber `{id}`.")
        .with_param("id", id)
}

pub(crate) fn blocked_not_found(id: Uuid) -> Error {
    Error::not_found(
        "engage.newsletter_blocked_not_found",
        "There is no entry `{id}` in the do-not-send list.",
    )
    .with_param("id", id)
}

/// Token sai, hết hạn, hay đã dùng: cùng một câu trả lời.
pub(crate) fn link_invalid() -> Error {
    Error::not_found(
        "engage.newsletter_link_invalid",
        "This link does not work any more. Subscribe again, or use the link of a newer mail.",
    )
}

pub(crate) fn disabled() -> Error {
    Error::conflict(
        "engage.newsletter_disabled",
        "This website does not take newsletter subscriptions at the moment.",
    )
}

pub(crate) fn confirm_page_missing() -> Error {
    Error::conflict(
        "engage.newsletter_confirm_page_missing",
        "The confirmation page of the website is not set: set the tenant setting `engage.link.newsletter_confirm`.",
    )
}

pub(crate) fn list_exists(key: &str) -> Error {
    Error::conflict(
        "engage.newsletter_list_exists",
        "There is already a newsletter list with the key `{key}`.",
    )
    .with_param("key", key)
}

pub(crate) fn too_many_lists() -> Error {
    Error::conflict(
        "engage.newsletter_too_many_lists",
        "This unit already has {max} newsletter lists. Delete one first.",
    )
    .with_param("max", LISTS_MAX)
}

pub(crate) fn list_in_use() -> Error {
    Error::conflict(
        "engage.newsletter_list_in_use",
        "A campaign to this list is scheduled, being sent or paused. Cancel it first.",
    )
}

pub(crate) fn campaign_not_found(id: Uuid) -> Error {
    Error::not_found("engage.newsletter_campaign_not_found", "There is no campaign `{id}`.")
        .with_param("id", id)
}

/// Việc này không làm được ở trạng thái hiện tại của đợt gửi.
pub(crate) fn wrong_campaign_status(status: &str) -> Error {
    Error::conflict(
        "engage.newsletter_campaign_status",
        "This is not possible for a campaign that is `{status}`.",
    )
    .with_param("status", status)
}

/// Mã của đợt gửi dừng vì dữ liệu của nó vừa sang khách khác (tách / gộp khách).
pub(crate) fn tenant_changed() -> Error {
    Error::conflict(
        "engage.newsletter_tenant_changed",
        "The newsletter stopped because its data moved to another tenant (a split or a merge). Check the sender's details and the list, then resume or schedule it again.",
    )
}

/// Lý do lưu trong đợt gửi (`error_code`): hết lượt thử vì lỗi máy chủ.
pub(crate) fn run_failed() -> Error {
    Error::conflict(
        "engage.newsletter_run_failed",
        "The campaign stopped after several tries because of a server fault. Resume or schedule it again.",
    )
}

/// Lý do lưu trong đợt gửi: tài khoản của người hẹn đã bị xoá.
pub(crate) fn owner_deleted() -> Error {
    Error::forbidden(
        "engage.newsletter_schedule_owner_deleted",
        "The person who scheduled this campaign no longer has an account.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chu_mot_dong_khong_an_va_khong_dao_chieu() {
        let valid = |raw: &str| {
            let mut problems = Vec::new();
            line(raw, "name", NAME_MAX, &mut problems);
            problems.is_empty()
        };
        for good in [
            "Tin tuần",
            "Ưu đãi ❤️ 👨‍👩‍👧",
            "Иван",
            "\u{FEFF}Ada",
            "می\u{200C}خواهم",
            "🏴\u{E0067}\u{E007F}",
        ] {
            assert!(valid(good), "{good}");
        }
        for bad in ["\u{200B}", "\u{200C}", "Tin \u{202E}nầut", "a\u{2066}b", "a\nb", " "] {
            assert!(!valid(bad), "{bad:?}");
        }
        assert!(is_blank(" \u{200B}\u{2800}\t") && !is_blank("."));
    }
}
