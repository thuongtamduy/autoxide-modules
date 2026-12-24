//! Chuẩn hoá đường dẫn nguồn và kiểm đích của chuyển hướng: hàm thuần, không chạm database.
//!
//! Hai việc chính:
//! - **Nguồn không trùng:** `/tin-tuc/`, `/tin-tuc?page=2`, `//tin-tuc` và `/tin-t%E1%BB%A9c` (dạng trình duyệt gửi)
//!   cùng về một khoá, nên không tạo được hai chuyển hướng cho cùng một địa chỉ, và tra cứu (C12) dùng đúng hàm này.
//!   Chữ được chuẩn hoá Unicode NFC: "é" gõ liền (U+00E9) hay gõ rời (`e` + U+0301) là một địa chỉ.
//! - **Không open redirect / chèn header:** đích chỉ là đường dẫn trong site (`/…`, không `//host`, không `/\host`) hay
//!   URL `http(s)://host…`; mọi scheme khác (`javascript:`, `data:`…), ký tự điều khiển (`\r`, `\n`, tab — trình duyệt
//!   bỏ tab / xuống dòng trong URL nên `/\t/evil.example` thành `//evil.example`), khoảng trắng, `\` và ký tự vô hình bị
//!   từ chối. Dạng thực thể HTML (`&#47;`, `&sol;`…) cũng bị từ chối: trình duyệt giải thực thể trước khi đọc URL trong
//!   HTML, nên `/&#47;evil.example` đặt vào `href` thành `//evil.example`. Đích lưu chỉ gồm ký tự ASCII nhìn thấy được
//!   (ký tự ngoài ASCII và `"'<>\`{|}^` được mã hoá `%XX`), nên đặt thẳng vào header `Location` được; đưa vào HTML thì
//!   vẫn phải thoát HTML như mọi chuỗi (`&` → `&amp;`), đây chỉ là lớp chặn thêm.

// Định nghĩa ở `api` vì luật chung ở đó cũng cần; `api` không dùng gì của phần trong crate.
pub(crate) use crate::api::is_invisible;
use unicode_normalization::UnicodeNormalization as _;

/// Độ dài tối đa (byte) của đường dẫn đã chuẩn hoá: cột có index (xem migration `m0005`).
pub(crate) const PATH_MAX_BYTES: usize = 1024;
/// Độ dài tối đa (byte) của đích sau khi mã hoá.
pub(crate) const URL_MAX_BYTES: usize = 2048;

/// Ký tự ASCII không để nguyên trong dạng chuẩn: dạng chuẩn giữ chúng ở dạng `%XX` (chữ hoa). `/`, `?`, `#`, `%` mã
/// hoá thì là dữ liệu, không phải dấu phân cách, nên không được giải mã.
fn keep_encoded(byte: u8) -> bool {
    byte <= 0x20
        || byte == 0x7F
        || matches!(
            byte,
            b'"' | b'#'
                | b'%'
                | b'/'
                | b'<'
                | b'>'
                | b'?'
                | b'\\'
                | b'^'
                | b'`'
                | b'{'
                | b'|'
                | b'}'
        )
}

/// Ký tự ASCII hợp lệ trong URL nhưng mã hoá khi lưu đích, để đích khó phá thuộc tính HTML (vẫn phải thoát HTML).
fn encode_in_target(byte: u8) -> bool {
    matches!(byte, b'"' | b'\'' | b'<' | b'>' | b'^' | b'`' | b'{' | b'|' | b'}')
}

/// Ký tự không bao giờ nhận ở dạng thô trong nguồn hay đích.
fn forbidden_raw(c: char) -> bool {
    c.is_control() || c == '\\'
}

/// Ký tự không để thô trong dạng chuẩn (nếu tới từ `%XX` thì giữ mã hoá).
fn unsafe_char(c: char) -> bool {
    c.is_control() || c.is_whitespace() || is_invisible(c)
}

fn push_encoded(out: &mut String, bytes: &[u8]) {
    for byte in bytes {
        out.push_str(&format!("%{byte:02X}"));
    }
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Giải `%XX` của `raw`: trả các byte, mỗi byte kèm cờ "đến từ `%XX`". `%` không theo sau bởi hai chữ số hex: `None`.
fn percent_decode(raw: &str) -> Option<Vec<(u8, bool)>> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let high = hex(*bytes.get(index + 1)?)?;
            let low = hex(*bytes.get(index + 2)?)?;
            out.push(((high << 4) | low, true));
            index += 3;
        } else {
            out.push((byte, false));
            index += 1;
        }
    }
    Some(out)
}

/// Dạng chuẩn của phần đường dẫn (chưa tách đoạn): giải `%XX` thành ký tự khi an toàn, chuẩn hoá NFC, mã hoá lại phần
/// còn lại bằng chữ hoa. Không có lỗi ngoài `%` hỏng (đã kiểm ở [`percent_decode`]).
fn canonical_text(decoded: &[(u8, bool)]) -> String {
    let mut out = String::with_capacity(decoded.len());
    // Chữ chờ chuẩn hoá. NFC phải thấy cả chữ gốc ASCII lẫn dấu rời đứng sau (`e` + U+0301), nên gom lại tới khi gặp
    // một byte phải giữ mã hoá; không chuẩn hoá trên chuỗi đã mã hoá (dấu rời sẽ ghép vào chữ cái của `%XX`).
    let mut text = String::new();
    let mut index = 0;
    while let Some(&(byte, encoded)) = decoded.get(index) {
        if byte.is_ascii() {
            if keep_encoded(byte) && (encoded || byte != b'/') {
                // `/` thô là dấu phân cách; `/` từ `%2F` và các ký tự khác trong nhóm: giữ `%XX`.
                push_text(&mut out, &mut text);
                push_encoded(&mut out, &[byte]);
            } else {
                text.push(char::from(byte));
            }
            index += 1;
            continue;
        }
        // Một dãy byte ngoài ASCII (thô hay `%XX`): giải UTF-8 cả dãy; dãy không phải UTF-8 hợp lệ thì giữ mã hoá.
        let end = decoded[index..]
            .iter()
            .position(|(byte, _)| byte.is_ascii())
            .map_or(decoded.len(), |offset| index + offset);
        let run: Vec<u8> = decoded[index..end].iter().map(|(byte, _)| *byte).collect();
        // Chỉ byte hỏng giữ mã hoá, phần UTF-8 hợp lệ quanh nó vẫn là chữ: nếu mã hoá cả dãy, chữ NFC vừa ghép (nuốt
        // chữ ASCII ngăn cách) sẽ bị mã hoá ở lần chuẩn hoá sau.
        for chunk in run.utf8_chunks() {
            text.push_str(chunk.valid());
            if !chunk.invalid().is_empty() {
                push_text(&mut out, &mut text);
                push_encoded(&mut out, chunk.invalid());
            }
        }
        index = end;
    }
    push_text(&mut out, &mut text);
    out
}

/// Ghi `text` (đã giải mã) vào dạng chuẩn rồi làm rỗng nó.
fn push_text(out: &mut String, text: &mut String) {
    for c in text.nfc() {
        // NFC đổi vài ký tự thành ASCII phải mã hoá (U+1FEF → `` ` ``). `/` ở đây luôn là dấu phân cách.
        let keep =
            c != '/' && u8::try_from(c).is_ok_and(|byte| byte.is_ascii() && keep_encoded(byte));
        if keep || unsafe_char(c) {
            let mut buffer = [0u8; 4];
            push_encoded(out, c.encode_utf8(&mut buffer).as_bytes());
        } else {
            out.push(c);
        }
    }
    text.clear();
}

/// Dạng chuẩn của một đường dẫn trong site, dùng làm khoá nguồn và để tra cứu: bỏ query (`?…`) và mảnh (`#…`), gộp
/// `//`, bỏ `/` cuối (trừ `/`), giải `%XX` khi an toàn (`%E1%BB%A9` → `ứ`), ký tự không an toàn giữ ở dạng `%XX` chữ
/// hoa. Phân biệt hoa thường như URL. `None` khi không bắt đầu bằng `/`, có ký tự điều khiển hay `\`, có `%` hỏng,
/// hay có đoạn `.` / `..` (trình duyệt tự gộp, nên chúng không bao giờ là địa chỉ thật).
///
/// Không kiểm độ dài: người gọi so với [`PATH_MAX_BYTES`].
pub(crate) fn normalize_path(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let path = raw.split(['?', '#']).next().unwrap_or_default();
    if !path.starts_with('/') || path.chars().any(forbidden_raw) {
        return None;
    }
    let text = canonical_text(&percent_decode(path)?);
    let mut segments = Vec::new();
    for segment in text.split('/').filter(|segment| !segment.is_empty()) {
        if segment == "." || segment == ".." {
            return None;
        }
        segments.push(segment);
    }
    Some(format!("/{}", segments.join("/")))
}

/// Đích đã kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    /// Đích như trả cho trình duyệt: chỉ ASCII nhìn thấy được.
    pub url: String,
    /// Dạng chuẩn của đường dẫn khi đích nằm trong site (để đi theo chuỗi); `None` khi đích là site khác.
    pub path: Option<String>,
}

/// Vì sao một đích bị từ chối.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetProblem {
    /// Không phải `/…` hay `http(s)://host…`, hay có ký tự bị cấm.
    Invalid,
    /// Quá [`URL_MAX_BYTES`] byte sau khi mã hoá, hay đường dẫn quá [`PATH_MAX_BYTES`].
    TooLong,
}

/// Kiểm và chuẩn hoá đích của một chuyển hướng.
pub(crate) fn check_target(raw: &str) -> Result<Target, TargetProblem> {
    let raw = raw.trim();
    // Đích trong site: NFC cả `Location` trả cho trình duyệt (router của website có thể so từng byte). Chuẩn hoá TRƯỚC
    // mọi phép kiểm: NFC đổi vài ký tự thành ASCII (U+037E → `;`, tạo được thực thể HTML). URL ngoài giữ nguyên.
    let composed: String;
    let raw = if raw.starts_with('/') {
        composed = raw.nfc().collect();
        composed.as_str()
    } else {
        raw
    };
    if raw.is_empty()
        || raw.chars().any(|c| forbidden_raw(c) || c.is_whitespace() || is_invisible(c))
    {
        return Err(TargetProblem::Invalid);
    }
    // `%` hỏng: trình duyệt và máy chủ hiểu mỗi nơi một kiểu; từ chối cho rõ.
    percent_decode(raw).ok_or(TargetProblem::Invalid)?;
    if has_html_entity(raw) {
        return Err(TargetProblem::Invalid);
    }
    let target = if raw.starts_with('/') {
        // `//host` là URL không scheme: trình duyệt đi sang site khác. (`/\host` đã bị từ chối vì `\`.)
        if raw.starts_with("//") {
            return Err(TargetProblem::Invalid);
        }
        let url = encode_target(raw);
        let path = normalize_path(&url).ok_or(TargetProblem::Invalid)?;
        if path.len() > PATH_MAX_BYTES {
            return Err(TargetProblem::TooLong);
        }
        Target { url, path: Some(path) }
    } else {
        // Scheme là phần trước `:` đầu tiên, so nguyên văn (không phân biệt hoa thường) với `http` / `https`: mọi
        // scheme khác (`javascript:`, `data:`, `vbscript:`…) hay chữ lạ chen vào scheme đều không khớp.
        let (scheme, rest) = raw.split_once(':').ok_or(TargetProblem::Invalid)?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(TargetProblem::Invalid);
        }
        let after = rest.strip_prefix("//").ok_or(TargetProblem::Invalid)?;
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (authority, tail) = after.split_at(end);
        if !valid_authority(authority) {
            return Err(TargetProblem::Invalid);
        }
        let url = format!("{scheme}://{}{}", authority.to_ascii_lowercase(), encode_target(tail));
        Target { url, path: None }
    };
    if target.url.len() > URL_MAX_BYTES {
        return Err(TargetProblem::TooLong);
    }
    Ok(target)
}

/// Mã hoá ký tự ngoài ASCII và nhóm [`encode_in_target`]; `%XX` sẵn có giữ nguyên.
fn encode_target(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let mut buffer = [0u8; 4];
        let bytes = c.encode_utf8(&mut buffer).as_bytes();
        match bytes {
            [byte] if !encode_in_target(*byte) => out.push(c),
            _ => push_encoded(&mut out, bytes),
        }
    }
    out
}

/// `text` có dạng thực thể HTML: `&#…` (số; trình duyệt giải cả khi thiếu `;`) hay `&tên;`. `&` thường trong query
/// (`?a=1&b=2`) không khớp vì sau tên là `=`, không phải `;`.
fn has_html_entity(text: &str) -> bool {
    text.match_indices('&').any(|(index, _)| {
        let rest = &text[index + 1..];
        if rest.starts_with('#') {
            return true;
        }
        let name_length = rest.chars().take_while(char::is_ascii_alphanumeric).count();
        name_length > 0 && rest[name_length..].starts_with(';')
    })
}

/// Phần `host[:port]` của URL: không rỗng, không `user@` (dễ giả: `https://site.example@evil.example`), host chỉ gồm
/// chữ ASCII, số, `-`, `.` (tên miền tiếng Việt gửi dạng `xn--…`) hay IPv6 trong `[…]`, cổng là số 1–65535.
fn valid_authority(authority: &str) -> bool {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return false;
        };
        if inside.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        match after {
            "" => return true,
            _ => ("ipv6", after.strip_prefix(':').unwrap_or("x")),
        }
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, port),
            None => (authority, ""),
        }
    };
    let host_ok = !host.is_empty()
        && !host.starts_with(['.', '-'])
        && !host.ends_with('-')
        && !host.contains("..")
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    let port_ok = port.is_empty()
        || (port.len() <= 5
            && port.chars().all(|c| c.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|port| (1..=65535).contains(&port)));
    host_ok && port_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nguon_cung_dia_chi_ve_mot_khoa() {
        for raw in [
            "/tin-tuc",
            "/tin-tuc/",
            "//tin-tuc//",
            "/tin-tuc?page=2",
            "/tin-tuc#dau",
            " /tin-tuc ",
            "/tin-tuc/?a=1#b",
        ] {
            assert_eq!(normalize_path(raw).as_deref(), Some("/tin-tuc"), "{raw}");
        }
        assert_eq!(normalize_path("/").as_deref(), Some("/"));
        assert_eq!(normalize_path("//").as_deref(), Some("/"));
        assert_eq!(normalize_path("/?q=1").as_deref(), Some("/"));
    }

    #[test]
    fn nguon_giai_ma_phan_tram_khi_an_toan() {
        // Trình duyệt gửi `ứ` dạng `%E1%BB%A9`: cùng khoá với dạng gõ tay.
        assert_eq!(normalize_path("/tin-t%E1%BB%A9c").as_deref(), Some("/tin-tức"));
        assert_eq!(normalize_path("/tin-t%e1%bb%a9c").as_deref(), Some("/tin-tức"));
        assert_eq!(normalize_path("/tin-tức").as_deref(), Some("/tin-tức"));
        assert_eq!(normalize_path("/a%2Db").as_deref(), Some("/a-b"));
        // `/`, `?`, `#`, `%`, khoảng trắng mã hoá là dữ liệu: giữ `%XX` chữ hoa.
        assert_eq!(normalize_path("/a%2fb").as_deref(), Some("/a%2Fb"));
        assert_eq!(normalize_path("/a%3Fb%23c%25d%20e").as_deref(), Some("/a%3Fb%23c%25d%20e"));
        // Ký tự điều khiển mã hoá: chỉ là khoá so khớp, giữ mã hoá (không bao giờ thành ký tự thô).
        assert_eq!(normalize_path("/a%0D%0Ab").as_deref(), Some("/a%0D%0Ab"));
        assert_eq!(normalize_path("/a%E2%80%AEb").as_deref(), Some("/a%E2%80%AEb"));
        // Không phải UTF-8 (Latin-1 cũ): giữ mã hoá.
        assert_eq!(normalize_path("/caf%E9").as_deref(), Some("/caf%E9"));
        // Ký tự thô nên mã hoá thì mã hoá; khoảng trắng thô cũng vậy.
        assert_eq!(normalize_path("/a<b>").as_deref(), Some("/a%3Cb%3E"));
        assert_eq!(normalize_path("/a b").as_deref(), Some("/a%20b"));
        assert_eq!(normalize_path("/a\u{202E}b").as_deref(), Some("/a%E2%80%AEb"));
        // Đoạn `.` / `..` mã hoá vẫn là đoạn chấm.
        assert_eq!(normalize_path("/a/%2E%2E/b"), None);
    }

    #[test]
    fn nguon_go_lien_va_go_roi_la_mot_khoa() {
        let composed = "/tin/caf\u{E9}";
        for raw in [
            "/tin/cafe\u{301}",
            "/tin/caf\u{E9}",
            "/tin/cafe%CC%81",
            "/tin/caf%C3%A9",
            "/tin/caf%65%CC%81",
        ] {
            assert_eq!(normalize_path(raw).as_deref(), Some(composed), "{raw}");
        }
        // Tiếng Việt: hai dấu rời, gõ theo thứ tự nào cũng ra một chữ.
        for raw in ["/vie\u{302}\u{323}t", "/vie\u{323}\u{302}t", "/vi\u{1EC7}t"] {
            assert_eq!(normalize_path(raw).as_deref(), Some("/vi\u{1EC7}t"), "{raw}");
        }
        // Dấu rời sau byte giữ mã hoá không ghép vào chữ cái của `%XX`.
        assert_eq!(normalize_path("/a%3C\u{301}").as_deref(), Some("/a%3C\u{301}"));
        // Ký tự mà NFC đổi thành ASCII phải mã hoá vẫn được mã hoá.
        assert_eq!(normalize_path("/a\u{1FEF}").as_deref(), Some("/a%60"));
        let target = check_target("/cafe\u{301}").unwrap();
        assert_eq!(target.url, "/caf%C3%A9");
        assert_eq!(target.path.as_deref(), Some("/caf\u{E9}"));
        assert!(check_target("/&sol\u{37E}evil.example").is_err());
    }

    /// Chuẩn hoá lần hai không đổi gì: khoá đã lưu luôn tra lại được.
    #[test]
    fn chuan_hoa_hai_lan_nhu_mot_lan() {
        for raw in
            ["/tin-t%e1%bb%a9c/", "/a%2fb//c", "/caf%E9", "/a%E2%80%AEb", "/a b<c>", "/%61%7E"]
                .into_iter()
                .chain([
                    "/e%CC%81",
                    "/a%3E%CC%B8",
                    "/\u{1FEF}\u{300}",
                    "/e%CD%8F%CC%81",
                    "/=%CC%B8",
                    "/%FFe%CC%81",
                    "/%E9o%CC%82",
                ])
        {
            let once = normalize_path(raw).unwrap();
            assert_eq!(normalize_path(&once).as_deref(), Some(once.as_str()), "{raw}");
        }
    }

    #[test]
    fn nguon_sai_dang_bi_tu_choi() {
        for raw in [
            "",
            "tin-tuc",
            "https://example.com/a",
            "/a\\b",
            "/a\nb",
            "/a\rb",
            "/a\tb",
            "/a\0b",
            "/a/./b",
            "/a/../b",
            "/..",
            "/a%",
            "/a%zz",
            "/a%4",
            "?/a",
        ] {
            assert_eq!(normalize_path(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn dich_trong_site_va_url_ngoai() {
        let target = check_target("/tin-tuc/moi?trang=2#dau").unwrap();
        assert_eq!(target.url, "/tin-tuc/moi?trang=2#dau");
        assert_eq!(target.path.as_deref(), Some("/tin-tuc/moi"));
        let target = check_target("/tin-tức").unwrap();
        assert_eq!(target.url, "/tin-t%E1%BB%A9c");
        assert_eq!(target.path.as_deref(), Some("/tin-tức"));
        let target = check_target("HTTPS://Example.COM/Trang?q=\"x\"").unwrap();
        assert_eq!(target.url, "https://example.com/Trang?q=%22x%22");
        assert_eq!(target.path, None);
        assert_eq!(check_target("http://example.com").unwrap().url, "http://example.com");
        assert_eq!(
            check_target("http://example.com:8080/a").unwrap().url,
            "http://example.com:8080/a"
        );
        assert_eq!(
            check_target("https://[2001:db8::1]:443/a").unwrap().url,
            "https://[2001:db8::1]:443/a"
        );
        assert_eq!(
            check_target("https://xn--vit-nam-c2a.example/").unwrap().url,
            "https://xn--vit-nam-c2a.example/"
        );
        assert_eq!(check_target("/o'reilly").unwrap().url, "/o%27reilly");
        // `&` thường vẫn được (query nhiều tham số, đường dẫn có `&`).
        assert_eq!(check_target("/tim?a=1&b=2").unwrap().url, "/tim?a=1&b=2");
        assert_eq!(check_target("/a&b").unwrap().url, "/a&b");
        assert_eq!(
            check_target("https://example.com/?x=1&amp=2").unwrap().url,
            "https://example.com/?x=1&amp=2"
        );
    }

    /// Mọi dạng open redirect / chèn link / chèn header đã biết.
    #[test]
    fn dich_nguy_hiem_bi_tu_choi() {
        for raw in [
            "",
            "   ",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            " javascript:alert(1)",
            "java\tscript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox",
            "file:///etc/passwd",
            "ftp://example.com/",
            "mailto:a@example.com",
            "//evil.example",
            "//evil.example/a",
            "///evil.example",
            "/\\evil.example",
            "\\\\evil.example",
            "\\/evil.example",
            "/\t/evil.example",
            "/\n/evil.example",
            "/a\r\nSet-Cookie: x=1",
            "/a\nLocation: https://evil.example",
            "https://example.com/a\r\nSet-Cookie:x",
            "/a%zz",
            "/a/../b",
            "https:evil.example",
            "https:/evil.example",
            "https:///evil.example",
            "https://",
            "https://site.example@evil.example/",
            "https://user:pass@evil.example/",
            "https://evil.example\\@site.example/",
            "https://evil .example/",
            "https://evil.example:99999/",
            "https://evil.example:abc/",
            "https://exa_mple.com/",
            "https://việt.example/",
            "https://[::1/",
            "/a b",
            "/a\u{00A0}b",
            "/a\u{2028}b",
            "/a\u{202E}b",
            "/a\u{200B}b",
            "evil.example",
            "?/a",
            // Thực thể HTML: trong `href` trình duyệt giải thành `//evil.example`, `/\…`, tab, xuống dòng.
            "/&sol;evil.example",
            "/&#47;evil.example",
            "/&#47evil.example",
            "/&#x2f;&#x2F;evil.example",
            "/&bsol;evil.example",
            "/&Tab;/evil.example",
            "/&NewLine;/evil.example",
            "https://example.com/?a=&#47;",
            "https://[:]/",
            "https://[1]/",
            "/a\u{034F}b",
            "/a\u{E0041}b",
        ] {
            assert!(check_target(raw).is_err(), "{raw:?}");
        }
    }

    #[test]
    fn dich_qua_dai() {
        let long = format!("/{}", "a".repeat(PATH_MAX_BYTES));
        assert_eq!(check_target(&long), Err(TargetProblem::TooLong));
        let url = format!("https://example.com/?q={}", "a".repeat(URL_MAX_BYTES));
        assert_eq!(check_target(&url), Err(TargetProblem::TooLong));
        // Ký tự ngoài ASCII tính sau khi mã hoá (mỗi `ứ` thành 9 byte).
        let encoded = format!("https://example.com/{}", "ứ".repeat(230));
        assert_eq!(check_target(&encoded), Err(TargetProblem::TooLong));
    }
}
