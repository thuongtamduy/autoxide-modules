//! Kiểm chữ và số người ta gõ vào.

use autoxide_kernel::error::{Error, FieldError};

pub(crate) const NAME_MAX: usize = 200;
/// Độ dài tối đa của khoá chống gửi hai lần.
pub(crate) const KEY_MAX: usize = 100;

/// Ký tự không nhìn thấy hay đảo chiều chữ: dùng để giả tên, giấu chữ.
pub(crate) fn is_hidden(character: char) -> bool {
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

/// `10`, `7.5`, `12.25` thành phần vạn. Chỉ số thập phân thường, tối đa hai chữ số lẻ, trên 0 tới 100.
pub(crate) fn percent(field: &str, raw: &str, problems: &mut Vec<FieldError>) -> Option<i32> {
    let raw = raw.trim();
    let (whole, rest) = raw.split_once('.').unwrap_or((raw, ""));
    let digits = |text: &str| text.chars().all(|c| c.is_ascii_digit());
    let plain = !whole.is_empty() && whole.len() <= 3 && rest.len() <= 2 && !raw.ends_with('.');
    let share = (plain && digits(whole) && digits(rest))
        .then(|| format!("{whole}{rest:0<2}").parse::<i32>().ok())
        .flatten()
        .filter(|share| (1..=10_000).contains(share));
    if share.is_none() {
        problems.push(FieldError::new(
            field,
            "percent",
            "must be a number above 0 and up to 100 with at most two decimals, such as `10` or `7.5`",
        ));
    }
    share
}

/// Phần vạn thành chữ, như [`percent`] đọc vào.
pub(crate) fn percent_text(share: i32) -> String {
    match (share / 100, share % 100) {
        (whole, 0) => whole.to_string(),
        (whole, rest) if rest % 10 == 0 => format!("{whole}.{}", rest / 10),
        (whole, rest) => format!("{whole}.{rest:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phan_tram_doc_vao_viet_ra() {
        let read = |raw: &str| percent("percent", raw, &mut Vec::new());
        for (raw, share) in
            [("10", 1000), ("7.5", 750), ("0.01", 1), ("12.25", 1225), ("100", 10_000)]
        {
            assert_eq!((read(raw), percent_text(share).as_str()), (Some(share), raw));
        }
        for raw in ["", "0", "-1", "+5", "100.01", "1e2", "7,5", "7.555", "5.", ".5", " ", "10%"] {
            assert_eq!(read(raw), None, "{raw}");
        }
    }
}
