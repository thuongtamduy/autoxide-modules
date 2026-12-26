//! Kiểm chữ người ta gõ vào: một dòng, nhiều dòng, email, số điện thoại, khoá.

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::i18n::canonical_locale;
use modules_common::contact;

pub(crate) const NAME_MAX: usize = 200;
pub(crate) const NOTE_MAX: usize = 1000;
/// Độ dài tối đa của khoá chống gửi hai lần.
pub(crate) const KEY_MAX: usize = 100;
const LOCALE_MAX: usize = 35;

/// `Debug` chỉ in tên kiểu và các trường được nêu: dữ liệu của một người không được lọt vào log.
macro_rules! hides_personal_data {
    ($type:ident $(, $field:ident)*) => {
        impl std::fmt::Debug for $type {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($type))$(.field(stringify!($field), &self.$field))*.finish_non_exhaustive()
            }
        }
    };
}
pub(crate) use hides_personal_data;

/// Ký tự không nhìn thấy hay đảo chiều chữ: dùng để giả tên, giấu chữ.
fn is_hidden(character: char) -> bool {
    character.is_control()
        || matches!(character, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// Lỗi 422 khi có gì sai.
pub(crate) fn finish(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

fn checked(
    field: &str,
    text: String,
    min: usize,
    max: usize,
    lines: bool,
    problems: &mut Vec<FieldError>,
) -> String {
    let length = text.chars().count();
    if length < min || length > max {
        problems.push(
            FieldError::new(field, "length", "must be {min} to {max} characters, not only spaces")
                .with_param("min", min)
                .with_param("max", max),
        );
    } else if text.chars().any(|one| !(lines && matches!(one, '\n' | '\t')) && is_hidden(one)) {
        problems.push(FieldError::new(
            field,
            "characters",
            "must not contain control or invisible characters",
        ));
    }
    text
}

/// Một dòng chữ: bỏ khoảng trắng hai đầu, `min`–`max` ký tự, không ký tự ẩn.
pub(crate) fn line(
    field: &str,
    text: &str,
    min: usize,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    checked(field, text.trim().to_owned(), min, max, false, problems)
}

/// Chữ nhiều dòng, có thể bỏ trống.
pub(crate) fn note(
    field: &str,
    text: Option<&str>,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let text = text?.trim().replace("\r\n", "\n");
    if text.is_empty() {
        return None;
    }
    Some(checked(field, text, 1, max, true, problems))
}

/// Một dòng chữ có thể bỏ trống.
pub(crate) fn optional(
    field: &str,
    text: Option<&str>,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    Some(line(field, text, 1, max, problems))
}

/// Số điện thoại dạng quốc tế; chữ trống là không có.
pub(crate) fn phone(
    field: &str,
    raw: Option<&str>,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let phone = contact::normalized_phone(raw);
    if phone.is_none() {
        problems.push(FieldError::new(
            field,
            "phone",
            "must be a phone number, e.g. `0912 345 678` or `+84 912 345 678`",
        ));
    }
    phone
}

pub(crate) fn email(
    field: &str,
    raw: Option<&str>,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let email = contact::normalized(raw).filter(|email| email.len() <= 320);
    if email.is_none() {
        problems.push(FieldError::new(field, "email", "must be an email address"));
    }
    email
}

pub(crate) fn locale(
    field: &str,
    raw: Option<&str>,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let locale = canonical_locale(raw).filter(|locale| locale.len() <= LOCALE_MAX);
    if locale.is_none() {
        problems.push(FieldError::new(field, "locale", "must be a language code such as `vi`"));
    }
    locale
}

/// Khoá do bên gọi chọn để lệnh gửi lại không làm hai lần.
pub(crate) fn key(field: &str, raw: &str, problems: &mut Vec<FieldError>) -> String {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':');
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > KEY_MAX || !raw.chars().all(allowed) {
        problems.push(
            FieldError::new(
                field,
                "format",
                "must be 1 to {max} letters, digits, `-`, `_`, `.` and `:`",
            )
            .with_param("max", KEY_MAX),
        );
    }
    raw.to_owned()
}

/// Một trong các giá trị cố định.
pub(crate) fn choice(
    field: &str,
    raw: &str,
    all: &[&str],
    problems: &mut Vec<FieldError>,
) -> String {
    if !all.contains(&raw) {
        problems.push(
            FieldError::new(field, "choice", "must be one of: {choices}")
                .with_param("choices", all.join(", ")),
        );
    }
    raw.to_owned()
}

/// Giá trị một bộ lọc phải nằm trong danh sách cố định.
pub(crate) fn filter(
    field: &'static str,
    raw: Option<String>,
    all: &[&str],
) -> Result<Option<String>, Error> {
    let mut problems = Vec::new();
    let value = raw.map(|raw| choice(field, &raw, all, &mut problems));
    finish(problems)?;
    Ok(value)
}

pub(crate) fn range(field: &str, value: i64, min: i64, max: i64, problems: &mut Vec<FieldError>) {
    if value < min || value > max {
        problems.push(
            FieldError::new(field, "range", "must be a whole number between {min} and {max}")
                .with_param("min", min)
                .with_param("max", max),
        );
    }
}
