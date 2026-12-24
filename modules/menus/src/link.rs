//! Kiểm địa chỉ người dùng nhập cho mục menu. Địa chỉ này được website in thành `<a href>` cho MỌI khách, nên chỉ
//! nhận bốn dạng, kiểm bằng danh sách cho phép (không phải danh sách cấm):
//!
//! - `http://host…` hay `https://host…` (scheme không phân biệt hoa thường), `host` chỉ chữ / số / `.` / `-` / `:`
//!   (cổng) / `[…]` (IPv6), không có `user@` ở trước;
//! - đường dẫn trên website: bắt đầu bằng đúng MỘT `/` (`//evil.com` là địa chỉ tương đối theo giao thức, nhảy sang
//!   website khác, nên bị chặn);
//! - `mailto:` đúng MỘT hộp thư `phần-đầu@tên-miền`, không `?subject=…` / `&cc=…` (tham số làm client thư soạn sẵn
//!   người nhận khác hay nội dung), không `%` (mã hoá `%0d%0a` để chèn dòng), không nhiều hộp thư;
//! - `tel:` số điện thoại: `+` tuỳ chọn ở đầu rồi 3–20 chữ số, có thể ngăn bằng `-` hoặc `.` (không khoảng trắng,
//!   không `;ext=` / `,` / `*` / `#` là ký tự quay số đặc biệt).
//!
//! Mọi scheme khác (`javascript:`, `data:`, `vbscript:`, `file:`…) bị chặn vì không khớp các dạng trên.
//! Ký tự điều khiển, khoảng trắng, `\`, `<`, `>`, `"`, `'`, `` ` `` bị chặn ở mọi chỗ: trình duyệt bỏ tab / xuống dòng
//! khi đọc scheme (`java\tscript:`) và coi `\` như `/`, và client in `href` vào HTML dễ hỏng nếu có `"`.

pub(crate) const URL_MAX_LENGTH: usize = 2048;

/// Địa chỉ đã cắt khoảng trắng hai đầu, hoặc `Err` kèm lý do (mã của `FieldError`): `length` hay `link`.
pub(crate) fn check(raw: &str) -> Result<String, &'static str> {
    let url = raw.trim();
    let length = url.chars().count();
    if length == 0 || length > URL_MAX_LENGTH {
        return Err("length");
    }
    if url.chars().any(is_forbidden) {
        return Err("link");
    }
    if let Some(rest) = strip_scheme(url) {
        return if is_authority_ok(rest) { Ok(url.to_owned()) } else { Err("link") };
    }
    if let Some(rest) = strip_prefix_ignore_case(url, "mailto:") {
        return if is_mailbox_ok(rest) { Ok(url.to_owned()) } else { Err("link") };
    }
    if let Some(rest) = strip_prefix_ignore_case(url, "tel:") {
        return if is_phone_ok(rest) { Ok(url.to_owned()) } else { Err("link") };
    }
    // Đường dẫn trên website: `/x`, không phải `//x`.
    if url.starts_with('/') && !url.starts_with("//") {
        return Ok(url.to_owned());
    }
    Err("link")
}

fn is_forbidden(c: char) -> bool {
    c.is_control()
        || crate::rules::is_forbidden_text_char(c)
        || c.is_whitespace()
        || matches!(c, '\\' | '<' | '>' | '"' | '`' | '\'')
}

/// Phần sau `http://` / `https://` (không phân biệt hoa thường), `None` nếu không bắt đầu bằng hai scheme đó.
fn strip_scheme(url: &str) -> Option<&str> {
    for scheme in ["https://", "http://"] {
        // `get(..n)` thay vì `[..n]`: cắt giữa một ký tự nhiều byte sẽ panic, `get` trả `None`.
        if url.get(..scheme.len()).is_some_and(|head| head.eq_ignore_ascii_case(scheme)) {
            return url.get(scheme.len()..);
        }
    }
    None
}

/// Phần sau `prefix` (không phân biệt hoa thường).
fn strip_prefix_ignore_case<'a>(url: &'a str, prefix: &str) -> Option<&'a str> {
    // `get(..n)` thay vì `[..n]`: cắt giữa một ký tự nhiều byte sẽ panic, `get` trả `None`.
    if url.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)) {
        url.get(prefix.len()..)
    } else {
        None
    }
}

/// Một hộp thư `local@domain`, chỉ ASCII an toàn. Cố ý hẹp hơn RFC 5322 (không chuỗi trích dẫn, không `%`, không
/// IP literal): đủ cho địa chỉ liên hệ thật, và không đường nào chèn được người nhận hay dòng tiêu đề.
fn is_mailbox_ok(rest: &str) -> bool {
    if rest.len() > 254 {
        return false;
    }
    let Some((local, domain)) = rest.split_once('@') else {
        return false;
    };
    let local_ok = (1..=64).contains(&local.len())
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..");
    let labels: Vec<&str> = domain.split('.').collect();
    let domain_ok = labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && labels
            .last()
            .is_some_and(|tld| tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic()));
    local_ok && domain_ok
}

/// Số điện thoại: `+` tuỳ chọn, rồi 3–20 chữ số, ngăn nhóm bằng một `-` hay `.`; bắt đầu và kết thúc bằng chữ số.
fn is_phone_ok(rest: &str) -> bool {
    let number = rest.strip_prefix('+').unwrap_or(rest);
    let digits = number.bytes().filter(u8::is_ascii_digit).count();
    let mut previous_digit = false;
    let shape_ok = number.bytes().all(|b| {
        let digit = b.is_ascii_digit();
        let ok = digit || (matches!(b, b'-' | b'.') && previous_digit);
        previous_digit = digit;
        ok
    });
    (3..=20).contains(&digits) && shape_ok && previous_digit
}

/// `rest` bắt đầu bằng phần `host[:port]` (tới `/`, `?` hay `#`): không rỗng, đủ ký tự cho phép, không `user@`.
fn is_authority_ok(rest: &str) -> bool {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let Some(first) = authority.chars().next() else {
        return false;
    };
    (first.is_ascii_alphanumeric() || first == '[')
        && authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nhan_dia_chi_hop_le() {
        for ok in [
            "https://example.com",
            "http://example.com/a/b?x=1#top",
            "HTTPS://Example.com:8443/path",
            "https://[::1]/",
            "https://sub.example.com/khuyen-mai?ten=Đà%20Lạt",
            "/",
            "/gioi-thieu",
            "/a?b=c#d",
            "  https://example.com/x  ",
            "mailto:lien-he@example.com",
            "MAILTO:Sales.Team+vn@mail.example.com",
            "tel:+842812345678",
            "TEL:028-1234-5678",
            "tel:0901.234.567",
        ] {
            assert_eq!(check(ok).as_deref(), Ok(ok.trim()), "{ok}");
        }
    }

    #[test]
    fn chan_dia_chi_nguy_hiem_hay_sai() {
        for bad in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            " javascript:alert(1)",
            "java\tscript:alert(1)",
            "java\nscript:alert(1)",
            "vbscript:msgbox(1)",
            "data:text/html;base64,PHNjcmlwdD4=",
            "file:///etc/passwd",
            "ftp://example.com",
            "//evil.example.com",
            "/\\evil.example.com",
            "https:evil.example.com",
            "https:/evil.example.com",
            "https://",
            "https:///path",
            "https://user@example.com",
            "https://example.com\\@evil.example.com",
            "https://exa mple.com",
            "https://example.com/\"onmouseover=\"x",
            "https://example.com/<script>",
            "https://example.com/'onmouseover='x",
            "https://ex\u{e4}mple.com",
            "example.com",
            "gioi-thieu",
            "?a=1",
            "#top",
            "mailto:",
            "mailto:a@example.com?subject=x",
            "mailto:a@example.com&cc=b@example.com",
            "mailto:a@example.com,b@example.com",
            "mailto:a%0d%0abcc:evil@example.com@example.com",
            "mailto:a@example.com\r\nBcc:b@example.com",
            "/gpj.elbat\u{202E}",
            "https://example.com/a\u{200B}b",
            "mailto:a@b",
            "mailto:@example.com",
            "mailto:a b@example.com",
            "mailto:.a@example.com",
            "mailto:a..b@example.com",
            "mailto:a@-example.com",
            "mailto:a@example.com.",
            "mailto:a@@example.com",
            "mailto:\"a@x\"@example.com",
            "mailto:a@[127.0.0.1]",
            "mailto:a@exa\u{e4}mple.com",
            "mailto://a@example.com",
            "tel:",
            "tel:+",
            "tel:12",
            "tel:+84 28 1234 5678",
            "tel:028-1234-5678;ext=1",
            "tel:028,1234",
            "tel:*123#",
            "tel:028--1234",
            "tel:-0281234",
            "tel:0281234-",
            "tel:++84281234",
            "tel:+84(28)1234567",
            "tel:123456789012345678901",
            "tel:abc1234",
            "tel:\t0281234567",
            "tel:028\u{ff11}234567",
            "",
            "   ",
        ] {
            assert!(check(bad).is_err(), "{bad:?} phải bị chặn");
        }
        let long = format!("https://example.com/{}", "a".repeat(URL_MAX_LENGTH));
        assert_eq!(check(&long), Err("length"));
    }
}
