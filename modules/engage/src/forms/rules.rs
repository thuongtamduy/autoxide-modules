//! Kiểm các giá trị của form (trừ trường, ở `fields.rs`) và các lỗi của phần form.

use autoxide_kernel::db::is_unique_violation;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::time::{Duration, Timestamp};

use crate::forms::texts::is_plain_line;

pub(crate) const OPEN: &str = "open";
pub(crate) const CLOSED: &str = "closed";

const NAME_MAX: usize = 200;
const KEY_MAX: usize = 64;
const ORIGINS_MAX: usize = 20;
const EMAILS_MAX: usize = 10;

/// Hạn lưu bài gửi, theo ngày. Luật chỉ cho giữ trong thời gian phù hợp mục đích (Luật 91/2025/QH15 Điều 3) và không nêu số
/// ngày: mặc định một năm, form tự đặt được, không có "giữ mãi".
pub(crate) const RETENTION_DEFAULT_DAYS: i32 = 365;
const RETENTION_MAX_DAYS: i32 = 3_650;
/// Hạn lưu bài bị coi là spam.
pub(crate) const SPAM_RETENTION_DAYS: i32 = 30;

pub(crate) fn check_name(raw: &str, problems: &mut Vec<FieldError>) -> String {
    let name = raw.trim().to_owned();
    if name.is_empty() || name.chars().count() > NAME_MAX || !is_plain_line(&name) {
        problems.push(
            FieldError::new("name", "invalid", "must be 1 to {max} characters of plain text")
                .with_param("max", NAME_MAX),
        );
    }
    name
}

/// Khoá form đứng trong địa chỉ công khai: chữ thường và số nối bằng một dấu `-` hay `_`.
pub(crate) fn check_key(raw: &str, problems: &mut Vec<FieldError>) -> String {
    let key = raw.trim().to_owned();
    let valid = key.len() <= KEY_MAX
        && key.split(['-', '_']).all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !valid {
        problems.push(
            FieldError::new(
                "key",
                "invalid",
                "must be lower-case letters a-z and digits joined by single `-` or `_`, at most {max} characters",
            )
            .with_param("max", KEY_MAX),
        );
    }
    key
}

pub(crate) fn check_status(raw: &str, problems: &mut Vec<FieldError>) -> String {
    if !matches!(raw, OPEN | CLOSED) {
        problems.push(FieldError::new("status", "choice", "must be `open` or `closed`"));
    }
    raw.to_owned()
}

pub(crate) fn check_retention(days: i32, problems: &mut Vec<FieldError>) -> i32 {
    if !(1..=RETENTION_MAX_DAYS).contains(&days) {
        problems.push(
            FieldError::new("retention_days", "range", "must be between {min} and {max}")
                .with_param("min", 1)
                .with_param("max", RETENTION_MAX_DAYS),
        );
    }
    days
}

/// Các website được gửi form; rỗng: mọi website.
pub(crate) fn check_origins(raw: &[String], problems: &mut Vec<FieldError>) -> Vec<String> {
    let mut origins = Vec::new();
    if raw.len() > ORIGINS_MAX {
        problems.push(too_many("allowed_origins", ORIGINS_MAX));
        return origins;
    }
    for (index, origin) in raw.iter().enumerate() {
        match normalize_origin(origin) {
            Some(origin) if !origins.contains(&origin) => origins.push(origin),
            Some(_) => {}
            None => problems.push(FieldError::new(
                format!("allowed_origins[{index}]"),
                "invalid",
                "must be an address such as `https://www.example.com`, without a path",
            )),
        }
    }
    origins
}

/// Địa chỉ nhận thư báo có bài mới.
pub(crate) fn check_notify(raw: &[String], problems: &mut Vec<FieldError>) -> Vec<String> {
    let mut emails = Vec::new();
    if raw.len() > EMAILS_MAX {
        problems.push(too_many("notify_emails", EMAILS_MAX));
        return emails;
    }
    for (index, email) in raw.iter().enumerate() {
        match modules_common::contact::normalized(email) {
            Some(email) if !emails.contains(&email) => emails.push(email),
            Some(_) => {}
            None => problems.push(FieldError::new(
                format!("notify_emails[{index}]"),
                "email",
                "must be an email address like `name@example.com`",
            )),
        }
    }
    emails
}

fn too_many(field: &str, max: usize) -> FieldError {
    FieldError::new(field, "length", "must have at most {max} entries").with_param("max", max)
}

/// `Origin` ở dạng trình duyệt gửi: `scheme://host[:cổng]`, chữ thường, không có cổng mặc định. `None`: không phải một
/// origin `http(s)` (kể cả `null` của trang trong khung cách ly).
pub(crate) fn normalize_origin(raw: &str) -> Option<String> {
    let raw = raw.trim().to_ascii_lowercase();
    let (scheme, rest) = raw.split_once("://")?;
    let default_port = match scheme {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host, Some(port.parse::<u16>().ok()?)),
        None => (rest, None),
    };
    // Tên miền có dấu: trình duyệt gửi `Origin` ở dạng `xn--…`, nên chỉ nhận dạng đó.
    let valid_host = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if !valid_host {
        return None;
    }
    Some(match port.filter(|port| *port != default_port) {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

/// `at` cộng `days` ngày; tràn (không gặp với hạn lưu tối đa 10 năm) thì giữ `at`: xoá sớm còn hơn giữ mãi.
pub(crate) fn plus_days(at: Timestamp, days: i32) -> Timestamp {
    at.checked_add(Duration::from_days(i64::from(days))).unwrap_or(at)
}

// ---- lỗi: `code` là hợp đồng và là khoá i18n (`locales/vi.json`, `ERRORS.md`) --------------------------------------

pub(crate) fn form_not_found() -> Error {
    Error::not_found("engage.form_not_found", "There is no such form.")
}

pub(crate) fn key_taken(error: Error, key: &str) -> Error {
    if !is_unique_violation(&error) {
        return error;
    }
    Error::conflict("engage.form_key_taken", "There is already a form with the key `{key}`.")
        .with_param("key", key)
}

pub(crate) fn form_closed() -> Error {
    Error::conflict("engage.form_closed", "This form is closed and takes no submissions.")
}

pub(crate) fn submission_not_found() -> Error {
    Error::not_found("engage.form_submission_not_found", "There is no such form submission.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_ve_mot_dang() {
        let same = |raw: &str| normalize_origin(raw);
        assert_eq!(same("HTTPS://Www.Example.com/"), Some("https://www.example.com".to_owned()));
        assert_eq!(same("https://example.com:443"), Some("https://example.com".to_owned()));
        assert_eq!(same("http://localhost:3000"), Some("http://localhost:3000".to_owned()));
        for bad in [
            "null",
            "example.com",
            "https://",
            "https://example.com/contact",
            "https://user@example.com",
            "https://*.example.com",
            "javascript://example.com",
            "https://example.com:x",
        ] {
            assert_eq!(same(bad), None, "{bad}");
        }
    }

    #[test]
    fn khoa_form() {
        for (raw, ok) in [
            ("contact", true),
            ("lien-he_2", true),
            ("a--b", false),
            ("-a", false),
            ("A", false),
            ("", false),
        ] {
            let mut problems = Vec::new();
            check_key(raw, &mut problems);
            assert_eq!(problems.is_empty(), ok, "{raw}");
        }
    }
}
