//! Viết XML cho sitemap và feed: một bộ thoát chữ nhỏ tự viết (vài chục dòng, không thêm thư viện).
//!
//! Mọi chữ đưa vào XML (tiêu đề, tóm tắt, tên tác giả, URL, tên website) đều đi qua [`push_escaped`]: thoát
//! `& < > " '` thành thực thể nên dùng được cả trong nội dung phần tử lẫn trong giá trị thuộc tính (`"…"`), và BỎ ký tự
//! không hợp lệ trong XML 1.0 (U+0000…U+001F trừ tab / xuống dòng / về đầu dòng, U+FFFE, U+FFFF) — một ký tự như vậy
//! làm trình đọc XML từ chối cả tệp. Tab / xuống dòng / về đầu dòng viết thành tham chiếu số (`&#10;`…) để trình đọc
//! không chuẩn hoá mất chúng trong thuộc tính. Không bao giờ dùng `<![CDATA[…]]>` (chữ có `]]>` sẽ phá khối).

/// Ký tự được phép trong tài liệu XML 1.0 (mục 2.2 của chuẩn). `char` của Rust không bao giờ là nửa cặp thay thế
/// (U+D800…U+DFFF), nên không phải xét khoảng đó.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{FFFD}' | '\u{10000}'..)
        && !matches!(c, '\u{FFFE}' | '\u{FFFF}')
}

/// Thêm `text` đã thoát vào `out`.
pub(crate) fn push_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c if is_xml_char(c) => out.push(c),
            // Ký tự không hợp lệ trong XML 1.0: bỏ (không có cách thoát nào hợp lệ, kể cả `&#0;`).
            _ => {}
        }
    }
}

/// `<name>text</name>` với `text` đã thoát.
pub(crate) fn push_element(out: &mut String, name: &str, text: &str) {
    out.push('<');
    out.push_str(name);
    out.push('>');
    push_escaped(out, text);
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// ` name="value"` với `value` đã thoát (thêm vào sau tên thẻ đang mở).
pub(crate) fn push_attribute(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    push_escaped(out, value);
    out.push('"');
}

/// Mở đầu của mọi tài liệu XML ở đây.
pub(crate) const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";

#[cfg(test)]
mod tests {
    use super::*;

    fn escaped(text: &str) -> String {
        let mut out = String::new();
        push_escaped(&mut out, text);
        out
    }

    #[test]
    fn thoat_ky_tu_dac_biet_va_bo_ky_tu_khong_hop_le() {
        assert_eq!(
            escaped(r#"a & b < c > d " e ' f"#),
            "a &amp; b &lt; c &gt; d &quot; e &apos; f"
        );
        // Đã thoát sẵn vẫn thoát lại: chữ `&amp;` người dùng gõ hiện đúng là `&amp;`.
        assert_eq!(escaped("&amp;"), "&amp;amp;");
        assert_eq!(
            escaped("]]><script>alert(1)</script>"),
            "]]&gt;&lt;script&gt;alert(1)&lt;/script&gt;"
        );
        assert_eq!(escaped("a\u{0}b\u{1}c\u{1F}d\u{FFFE}e\u{FFFF}f"), "abcdef");
        assert_eq!(escaped("x\ty\nz\r"), "x&#9;y&#10;z&#13;");
        // Chữ Việt, emoji, ký tự ngoài mặt phẳng cơ bản giữ nguyên.
        assert_eq!(escaped("Đà Lạt 🌄 \u{10FFFF}"), "Đà Lạt 🌄 \u{10FFFF}");
        assert!(is_xml_char('\u{FFFD}') && is_xml_char('\u{E000}') && is_xml_char('\u{D7FF}'));
        assert!(!is_xml_char('\u{B}') && !is_xml_char('\u{C}'));
    }

    #[test]
    fn phan_tu_va_thuoc_tinh() {
        let mut out = String::new();
        push_element(&mut out, "title", "<b>");
        assert_eq!(out, "<title>&lt;b&gt;</title>");
        let mut out = String::from("<link");
        push_attribute(&mut out, "href", "https://example.com/?a=1&b=\"2\"");
        assert_eq!(out, "<link href=\"https://example.com/?a=1&amp;b=&quot;2&quot;\"");
    }
}
