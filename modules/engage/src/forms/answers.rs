//! Kiểm câu trả lời người lạ gửi theo các trường của form: mọi trường, mọi lỗi một lần, đường dẫn `answers.<khoá>`.
//! Trường lạ bị từ chối. Câu trả lời là chữ thuần: không diễn giải HTML; nơi hiển thị phải thoát ký tự.

use autoxide_kernel::error::FieldError;
use autoxide_kernel::time::Date;
use serde_json::{Map, Number, Value};

use crate::forms::fields::{Field, FieldKind};
use crate::forms::texts::is_hidden_control;

pub(crate) type Answers = Map<String, Value>;

/// Trần cỡ JSON của mọi câu trả lời cộng lại.
pub(crate) const ANSWERS_BYTES_MAX: usize = 64 * 1024;
/// Số khoá lạ báo từng cái; phần còn lại gộp một dòng, để thân request đầy khoá rác không thành câu trả lời khổng lồ.
const UNKNOWN_SHOWN: usize = 20;
const PHONE_MAX: usize = 32;

/// Kiểm `input` theo `fields`. Trả câu trả lời đã chuẩn hoá; trường bỏ trống không có mặt.
pub(crate) fn check_answers(
    fields: &[Field],
    input: &Answers,
    problems: &mut Vec<FieldError>,
) -> Answers {
    let before = problems.len();
    let unknown: Vec<&String> =
        input.keys().filter(|key| !fields.iter().any(|field| field.key == **key)).collect();
    for key in unknown.iter().take(UNKNOWN_SHOWN) {
        // Khoá là chữ của người gửi: cắt ngắn trước khi nhắc lại trong lỗi.
        let key: String = key.chars().take(64).collect();
        problems.push(FieldError::new(
            format!("answers.{key}"),
            "unknown",
            "this form has no such field",
        ));
    }
    if unknown.len() > UNKNOWN_SHOWN {
        problems.push(
            FieldError::new("answers", "unknown", "has {count} more keys that are not fields")
                .with_param("count", unknown.len() - UNKNOWN_SHOWN),
        );
    }
    let mut clean = Answers::new();
    for field in fields {
        let path = format!("answers.{}", field.key);
        match input.get(&field.key).filter(|value| !is_blank(value)) {
            None if !field.required => {}
            None if field.kind == FieldKind::Consent => problems.push(FieldError::new(
                path,
                "consent_required",
                "must be ticked by the visitor to send this form",
            )),
            None => problems.push(FieldError::new(path, "required", "is required")),
            Some(raw) => match check_value(field, raw, &path) {
                Ok(value) => {
                    clean.insert(field.key.clone(), value);
                }
                Err(problem) => problems.push(problem),
            },
        }
    }
    let size = serde_json::to_vec(&clean).map_or(0, |json| json.len());
    if problems.len() == before && size > ANSWERS_BYTES_MAX {
        problems.push(
            FieldError::new(
                "answers",
                "length",
                "is {size} bytes of JSON; at most {max_bytes} are accepted",
            )
            .with_param("size", size)
            .with_param("max_bytes", ANSWERS_BYTES_MAX),
        );
    }
    clean
}

/// Trống: `null`, `false`, chuỗi chỉ có khoảng trắng, mảng rỗng.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn check_value(field: &Field, raw: &Value, path: &str) -> Result<Value, FieldError> {
    match field.kind {
        FieldKind::Consent => match raw {
            // Chỉ nhận đúng `true`: chuỗi "on", số 1… có thể là giá trị trang tự điền.
            Value::Bool(true) => Ok(Value::Bool(true)),
            _ => Err(FieldError::new(path, "invalid", "must be `true` or `false`")),
        },
        FieldKind::Number => check_number(field, raw, path),
        FieldKind::MultiSelect => check_choices(field, raw, path),
        _ => check_text(field, raw, path).map(Value::String),
    }
}

fn check_number(field: &Field, raw: &Value, path: &str) -> Result<Value, FieldError> {
    // Ô nhập của trình duyệt cho chuỗi: nhận cả "3" lẫn 3.
    let number: Option<Number> = match raw {
        Value::Number(number) => Some(number.clone()),
        Value::String(text) => text.trim().parse::<Number>().ok(),
        _ => None,
    };
    let Some((number, value)) = number.and_then(|number| {
        let value = number.as_f64().filter(|value| value.is_finite())?;
        Some((number, value))
    }) else {
        return Err(FieldError::new(path, "invalid", "must be a number"));
    };
    let low = field.min.is_some_and(|min| value < min);
    let high = field.max.is_some_and(|max| value > max);
    if !low && !high {
        return Ok(Value::Number(number));
    }
    Err(match (field.min, field.max) {
        (Some(min), Some(max)) => FieldError::new(path, "range", "must be between {min} and {max}")
            .with_param("min", min)
            .with_param("max", max),
        (Some(min), None) => {
            FieldError::new(path, "range", "must be at least {min}").with_param("min", min)
        }
        (_, max) => FieldError::new(path, "range", "must be at most {max}")
            .with_param("max", max.unwrap_or_default()),
    })
}

fn check_choices(field: &Field, raw: &Value, path: &str) -> Result<Value, FieldError> {
    let Value::Array(items) = raw else {
        return Err(FieldError::new(path, "invalid", "must be a JSON array"));
    };
    let mut chosen: Vec<Value> = Vec::new();
    for item in items {
        let value = item.as_str().map(str::trim).filter(|value| is_option(field, value));
        let Some(value) = value else { return Err(not_an_option(field, path)) };
        // Tối đa 100 lựa chọn mỗi trường nên dò thẳng là đủ rẻ; chọn trùng thì tính một.
        if !chosen.iter().any(|seen| seen.as_str() == Some(value)) {
            chosen.push(Value::String(value.to_owned()));
        }
    }
    Ok(Value::Array(chosen))
}

fn is_option(field: &Field, value: &str) -> bool {
    field.options.iter().any(|option| option.value == value)
}

fn not_an_option(field: &Field, path: &str) -> FieldError {
    let allowed: Vec<String> =
        field.options.iter().map(|option| format!("`{}`", option.value)).collect();
    FieldError::new(path, "choice", "must be one of {allowed}")
        .with_param("allowed", allowed.join(", "))
}

/// Trường nhận một chuỗi: chữ, đoạn văn, email, điện thoại, ngày, chọn một, ẩn.
fn check_text(field: &Field, raw: &Value, path: &str) -> Result<String, FieldError> {
    let Value::String(text) = raw else {
        return Err(FieldError::new(path, "invalid", "must be a string"));
    };
    let many_lines = field.kind == FieldKind::Textarea;
    let text = cleaned(text, many_lines);
    if text.chars().any(|c| c.is_control() && !(many_lines && matches!(c, '\n' | '\t'))) {
        return Err(FieldError::new(path, "invalid", "must not contain control characters"));
    }
    let valid = match field.kind {
        FieldKind::Email => modules_common::contact::normalized(&text).is_some(),
        FieldKind::Phone => is_phone(&text),
        FieldKind::Date => text.len() == 10 && Date::parse_from_str(&text, "%Y-%m-%d").is_ok(),
        FieldKind::Select => is_option(field, &text),
        _ => {
            let (default, _) = field.kind.lengths().unwrap_or((0, 0));
            let (min, max) = (field.min_length.unwrap_or(0), field.max_length.unwrap_or(default));
            let length = text.chars().count();
            if length < min as usize || length > max as usize {
                return Err(FieldError::new(
                    path,
                    "length",
                    "must be between {min} and {max} characters long",
                )
                .with_param("min", min)
                .with_param("max", max));
            }
            true
        }
    };
    if valid {
        return Ok(text);
    }
    Err(match field.kind {
        FieldKind::Email => {
            FieldError::new(path, "email", "must be an email address like `name@example.com`")
        }
        FieldKind::Phone => FieldError::new(
            path,
            "phone",
            "must be a phone number: with `+` and the country code, or a Vietnamese number such as `0912 345 678`",
        ),
        FieldKind::Date => FieldError::new(path, "date", "must be a date, `YYYY-MM-DD`"),
        _ => not_an_option(field, path),
    })
}

/// Bỏ khoảng trắng hai đầu và ký tự vô hình đổi cách đọc (đảo chiều chữ, BOM); chữ dán từ trình soạn thảo hay mang chúng nên
/// bỏ đi thay vì báo lỗi. Ngắt dòng Unicode thành ngắt dòng thường.
fn cleaned(text: &str, many_lines: bool) -> String {
    let line_break = if many_lines { '\n' } else { ' ' };
    let text: String = text
        .replace("\r\n", "\n")
        .chars()
        .map(|c| if matches!(c, '\u{2028}' | '\u{2029}') { line_break } else { c })
        .filter(|c| !is_hidden_control(*c))
        .collect();
    text.trim().to_owned()
}

/// Số điện thoại: `+` chỉ ở đầu, và đọc được thành một số đầy đủ. Số không đọc được thì từ chối ngay: lưu nó lại thì không tìm ra bài khi chủ
/// số đòi xem hay xoá dữ liệu.
fn is_phone(text: &str) -> bool {
    let rest = text.strip_prefix('+').unwrap_or(text);
    text.len() <= PHONE_MAX
        && modules_common::contact::normalized_phone(text).is_some()
        && rest.chars().all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '(' | ')' | '.'))
}

/// Câu trả lời thành chữ để hiện trong thư báo và CSV.
pub(crate) fn as_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(as_text).collect::<Vec<_>>().join("; "),
        other => other.to_string(),
    }
}

/// Mọi email có trong câu trả lời, đã chuẩn hoá: trường email, và trường chữ mà cả câu trả lời là một địa chỉ.
pub(crate) fn emails(answers: &Answers) -> Vec<String> {
    let mut found: Vec<String> = answers
        .values()
        .filter_map(Value::as_str)
        // Dài hơn một địa chỉ có thể có thì khỏi kiểm.
        .filter(|text| text.len() <= 254)
        .filter_map(modules_common::contact::normalized)
        .collect();
    found.sort();
    found.dedup();
    found
}

/// Mọi số điện thoại có trong câu trả lời, dạng quốc tế: trường điện thoại, và trường chữ mà cả câu trả lời là một số.
pub(crate) fn phones(answers: &Answers) -> Vec<String> {
    let mut found: Vec<String> = answers
        .values()
        .filter_map(Value::as_str)
        .filter(|text| text.len() <= PHONE_MAX)
        .filter_map(modules_common::contact::normalized_phone)
        .collect();
    found.sort();
    found.dedup();
    found
}

/// Email của người gửi: trường email đầu tiên có câu trả lời.
pub(crate) fn sender_email(fields: &[Field], answers: &Answers) -> Option<String> {
    fields.iter().filter(|field| field.kind == FieldKind::Email).find_map(|field| {
        answers.get(&field.key)?.as_str().and_then(modules_common::contact::normalized)
    })
}

/// Số đường link trong mọi câu trả lời.
pub(crate) fn count_links(answers: &Answers) -> usize {
    answers
        .values()
        .filter_map(Value::as_str)
        .map(|text| {
            let text = text.to_ascii_lowercase();
            text.matches("http://").count() + text.matches("https://").count()
        })
        .sum()
}
