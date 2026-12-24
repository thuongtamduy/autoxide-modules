//! Địa chỉ email và số điện thoại người lạ gõ vào: lưu đúng dạng mà `privacy` của core dùng để tìm một người
//! ([`Subject::normalized`]), nên lệnh xuất / xoá theo email hay số điện thoại tìm thấy dòng của module.

use autoxide_kernel::privacy::Subject;

/// Dạng lưu và so khớp: bỏ khoảng trắng hai đầu, viết thường. `None`: không phải một địa chỉ email.
pub(crate) fn normalized(raw: &str) -> Option<String> {
    match Subject::Email(raw.to_owned()).normalized() {
        Ok(Subject::Email(email)) => Some(email),
        _ => None,
    }
}

/// Dạng quốc tế `+84912345678`. Form của website hỏi "số điện thoại" chứ không hỏi mã nước, nên các cách người Việt hay gõ đều coi là số
/// Việt Nam: `0912…`, `84912…` (quên dấu `+`), `912…` (di động bỏ số 0), `+84 0912…` (thừa số 0). `None`: không đọc được thành một số.
pub(crate) fn normalized_phone(raw: &str) -> Option<String> {
    let raw = raw.trim();
    // Dấu ngắt có thể đứng trước chữ số đầu: `(028) 1234 5678`.
    let compact: String =
        raw.chars().filter(|c| !matches!(c, ' ' | '-' | '(' | ')' | '.')).collect();
    let mobile = |digits: &str| digits.len() == 9 && digits.starts_with(['3', '5', '7', '8', '9']);
    let typed = if let Some(rest) = ["+840", "00840"].iter().find_map(|p| compact.strip_prefix(p)) {
        format!("+84{rest}")
    } else if let Some(rest) = compact.strip_prefix('0').filter(|rest| !rest.starts_with('0')) {
        format!("+84{rest}")
    } else if mobile(&compact) {
        format!("+84{compact}")
    } else if compact.strip_prefix("84").is_some_and(mobile) {
        format!("+{compact}")
    } else {
        raw.to_owned()
    };
    match Subject::Phone(typed).normalized() {
        Ok(Subject::Phone(phone)) => Some(phone),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuan_hoa_va_tu_choi_dia_chi_sai() {
        assert_eq!(normalized(" Ada@Example.COM "), Some("ada@example.com".to_owned()));
        for bad in
            ["", "a@b", "a b@example.com", "a@example.com\nBcc: x@example.com", "@example.com"]
        {
            assert_eq!(normalized(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn so_dien_thoai_ve_mot_dang() {
        for same in [
            "0912 345 678",
            "+84 912-345-678",
            "0084912345678",
            "0912.345.678",
            "84912345678",
            "912 345 678",
            "+84 0912 345 678",
            "+84 (0) 912 345 678",
        ] {
            assert_eq!(normalized_phone(same).as_deref(), Some("+84912345678"), "{same}");
        }
        assert_eq!(normalized_phone("(028) 1234 5678").as_deref(), Some("+842812345678"));
        assert_eq!(normalized_phone("+1 415 555 0123").as_deref(), Some("+14155550123"));
        for bad in ["", "123", "1900123", "212345678", "xin chào", "2026-12-22"] {
            assert_eq!(normalized_phone(bad), None, "{bad}");
        }
    }
}
