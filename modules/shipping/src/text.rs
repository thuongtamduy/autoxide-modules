//! Kiểm thứ người ta gõ vào: chữ một dòng, nhiều dòng, khoảng số, lựa chọn, mã hành chính.

use autoxide_kernel::error::{Error, FieldError};
use uuid::Uuid;

pub(crate) const NAME_MAX: usize = 200;
pub(crate) const NOTE_MAX: usize = 1000;
pub(crate) const CODE_MAX: usize = 100;
/// Số tiền lớn nhất nhận vào, bằng trần của `orders`.
pub(crate) const AMOUNT_MAX: i64 = 999_999_999_999_999;

/// `Debug` chỉ in các trường được nêu: địa chỉ, số điện thoại, ghi chú không được lọt vào log.
macro_rules! hides {
    ($type:ident $(, $field:ident)*) => {
        impl std::fmt::Debug for $type {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($type))$(.field(stringify!($field), &self.$field))*.finish_non_exhaustive()
            }
        }
    };
}
pub(crate) use hides;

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
    max: usize,
    lines: bool,
    problems: &mut Vec<FieldError>,
) -> String {
    let length = text.chars().count();
    if length < 1 || length > max {
        problems.push(
            FieldError::new(field, "length", "must be 1 to {max} characters, not only spaces")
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

/// Một dòng chữ bắt buộc: bỏ khoảng trắng hai đầu, 1–`max` ký tự, không ký tự ẩn.
pub(crate) fn line(field: &str, text: &str, max: usize, problems: &mut Vec<FieldError>) -> String {
    checked(field, text.trim().to_owned(), max, false, problems)
}

/// Một dòng chữ có thể bỏ trống.
pub(crate) fn optional(
    field: &str,
    text: Option<&str>,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let text = text?.trim();
    if text.is_empty() { None } else { Some(line(field, text, max, problems)) }
}

/// Chữ nhiều dòng, có thể bỏ trống.
pub(crate) fn note(
    field: &str,
    text: Option<&str>,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let text = text?.trim().replace("\r\n", "\n");
    if text.is_empty() { None } else { Some(checked(field, text, max, true, problems)) }
}

/// Chữ do hãng vận chuyển gửi: không ai ngồi đó mà sửa, nên cắt và bỏ ký tự ẩn thay vì từ chối.
pub(crate) fn foreign(text: Option<&str>, max: usize) -> Option<String> {
    let clean: String = text?.chars().filter(|one| !is_hidden(*one)).take(max).collect();
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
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

pub(crate) fn optional_range(
    field: &str,
    value: Option<i64>,
    min: i64,
    max: i64,
    problems: &mut Vec<FieldError>,
) {
    if let Some(value) = value {
        range(field, value, min, max, problems);
    }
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

/// Mã vận đơn để so: người gõ lúc hoa lúc thường, có khi chép cả khoảng trắng.
pub(crate) fn tracking_key(code: &str) -> String {
    code.split_whitespace().collect::<String>().to_uppercase().chars().take(CODE_MAX).collect()
}

/// Nhiều ID trong một cột chữ.
pub(crate) fn ids(all: &[Uuid]) -> String {
    all.iter().map(|id| id.simple().to_string()).collect::<Vec<_>>().join(",")
}

pub(crate) fn ids_of(text: &str) -> Vec<Uuid> {
    text.split(',').filter_map(|id| Uuid::parse_str(id).ok()).collect()
}
