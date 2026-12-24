//! Chữ của bình luận: kiểm và chuẩn hoá lúc nhận, đếm link, so từ nghi ngờ, dựng HTML an toàn lúc trả ra.
//!
//! Bình luận là CHỮ THUẦN: lưu đúng chữ người viết (đã chuẩn hoá NFC), không bao giờ nhận HTML hay Markdown. HTML do máy
//! chủ dựng: mọi ký tự đặc biệt được thoát, chỉ thêm đúng hai thẻ `<br>` và `<a href rel>`, và `href` chỉ là `http(s)`.

use autoxide_kernel::error::FieldError;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

/// Độ dài tối đa của một bình luận (ký tự).
pub(crate) const BODY_MAX: usize = 3000;
/// Độ dài tối đa của tên hiển thị (ký tự); cột rộng 80 để NFC không bao giờ tràn.
pub(crate) const NAME_MAX: usize = 50;
/// Nhiều hơn chừng này link thì chờ duyệt.
pub(crate) const LINKS_MAX: usize = 2;
/// Số dấu tổ hợp liền nhau tối đa sau khi chuẩn hoá NFC: chữ thật không cần hơn, chuỗi dài là chữ "zalgo" tràn dòng.
const MARKS_MAX: usize = 4;

const LINK_REL: &str = "nofollow ugc noopener";

/// Kiểm và chuẩn hoá bình luận: NFC, xuống dòng thành `\n`, bỏ khoảng trắng thừa ở cuối dòng và hai đầu, gộp dòng trống.
pub(crate) fn clean_body(raw: &str, problems: &mut Vec<FieldError>) -> String {
    // Chặn trước khi chuẩn hoá: thân request tới 1 MiB, không tốn công cho chữ chắc chắn bị từ chối.
    if raw.chars().count() > BODY_MAX * 2 {
        problems.push(too_long("body", BODY_MAX));
        return String::new();
    }
    let unified: String = raw.replace("\r\n", "\n").replace('\r', "\n").nfc().collect();
    if has_forbidden(&unified, true) {
        problems.push(forbidden("body"));
    }
    let mut lines: Vec<&str> = Vec::new();
    for line in unified.split('\n').map(str::trim_end) {
        // Tối đa một dòng trống liền nhau.
        if !(line.is_empty() && lines.last().is_none_or(|last| last.is_empty())) {
            lines.push(line);
        }
    }
    let body = lines.join("\n").trim().to_owned();
    if !body.chars().any(|c| c.is_alphanumeric() || is_symbol(c) || is_text_symbol(c)) {
        problems.push(FieldError::new("body", "required", "must not be empty"));
    } else if body.chars().count() > BODY_MAX {
        problems.push(too_long("body", BODY_MAX));
    }
    body
}

/// Kiểm và chuẩn hoá tên hiển thị: một dòng, có ít nhất một chữ cái hay chữ số, không link.
pub(crate) fn clean_name(raw: &str, problems: &mut Vec<FieldError>) -> String {
    if raw.chars().count() > NAME_MAX * 2 {
        problems.push(too_long("display_name", NAME_MAX));
        return String::new();
    }
    let unified: String = raw.nfc().collect();
    if has_forbidden(&unified, false) || mixes_scripts(&unified) || unified.chars().any(is_styled) {
        problems.push(forbidden("display_name"));
    }
    let name = unified.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = name.to_lowercase();
    // Không dùng `link_count`: tên viết tắt có dấu chấm (`TS.Nam`) trông như tên miền.
    if lower.contains("://") || lower.split(' ').any(|word| word.starts_with("www.")) {
        problems.push(FieldError::new("display_name", "link", "must not contain a web address"));
    }
    if !name.chars().any(char::is_alphanumeric) {
        problems.push(FieldError::new(
            "display_name",
            "required",
            "must contain at least one letter or digit",
        ));
    } else if name.chars().count() > NAME_MAX {
        problems.push(too_long("display_name", NAME_MAX));
    }
    name
}

/// Chữ ghi chú của người báo vi phạm / người duyệt: bỏ khoảng trắng hai đầu; rỗng thành `None`.
pub(crate) fn clean_note(
    field: &'static str,
    raw: Option<&str>,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let raw = raw?;
    if raw.chars().count() > max * 2 {
        problems.push(too_long(field, max));
        return None;
    }
    let text: String = raw.replace("\r\n", "\n").replace('\r', "\n").nfc().collect();
    let text = text.trim();
    if has_forbidden(text, true) {
        problems.push(forbidden(field));
    } else if text.chars().count() > max {
        problems.push(too_long(field, max));
    }
    (!text.is_empty()).then(|| text.to_owned())
}

fn too_long(field: &'static str, max: usize) -> FieldError {
    FieldError::new(field, "length", "must be at most {max} characters").with_param("max", max)
}

fn forbidden(field: &'static str) -> FieldError {
    FieldError::new(
        field,
        "characters",
        "must not contain control characters, invisible characters or letters made to look like others",
    )
}

/// Có ký tự không được nhận không: điều khiển (gồm NUL, PostgreSQL không lưu được), vô hình / đảo chiều chữ, chuỗi dấu
/// tổ hợp quá dài. `lines`: chữ nhiều dòng (cho xuống dòng, tab và emoji ghép); tên thì không.
fn has_forbidden(text: &str, lines: bool) -> bool {
    let mut marks = 0;
    let mut previous = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if is_combining_mark(c) && c != EMOJI_STYLE {
            marks += 1;
            if marks > MARKS_MAX {
                return true;
            }
        } else {
            marks = 0;
        }
        let allowed_break = lines && matches!(c, '\n' | '\t');
        // Ký tự nối bằng 0 (ZWJ) chỉ giữa hai hình emoji (👨‍👩‍👧): ở giữa chữ nó chỉ dùng để giấu chữ.
        let after_emoji = previous.is_some_and(|p| is_symbol(p) || p == EMOJI_STYLE);
        let emoji_joiner =
            lines && c == '\u{200D}' && after_emoji && chars.peek().copied().is_some_and(is_symbol);
        // Bộ chọn kiểu emoji cũng vô hình: chỉ ngay sau hình, hay giữa phím số và khung phím (1️⃣) — đứng sau chữ số trần thì
        // nó chẻ được từ nghi ngờ có số.
        let emoji_style = lines
            && c == EMOJI_STYLE
            && previous.is_some_and(|p| {
                is_symbol(p)
                    || is_text_symbol(p)
                    || ((p.is_ascii_digit() || matches!(p, '#' | '*'))
                        && chars.peek() == Some(&KEYCAP))
            });
        let allowed = emoji_joiner || emoji_style;
        if (c.is_control() && !allowed_break) || (is_invisible(c) && !allowed) {
            return true;
        }
        previous = Some(c);
    }
    false
}

/// Bộ chọn "hiện như emoji", tự nó không hiện ra gì.
const EMOJI_STYLE: char = '\u{FE0F}';

/// Khung phím số của emoji `1️⃣`.
const KEYCAP: char = '\u{20E3}';

/// Ký tự nằm ngoài các khối emoji mà bàn phím điện thoại vẫn gõ kèm [`EMOJI_STYLE`] (`™️`, `‼️`).
fn is_text_symbol(c: char) -> bool {
    matches!(c, '©' | '®' | '‼' | '⁉' | '™' | 'ℹ' | '〰' | '〽' | '㊗' | '㊙')
}

/// Hình vẽ, emoji, màu da của emoji.
fn is_symbol(c: char) -> bool {
    matches!(c, '\u{2190}'..='\u{27BF}' | '\u{2900}'..='\u{2BFF}' | '\u{1F000}'..='\u{1FAFF}')
        && c != '\u{2800}'
}

/// Ký tự định dạng của Unicode (nhóm `Cf`), ngắt dòng / đoạn lạ và ký tự trông như khoảng trống: không hiện ra nhưng
/// giấu chữ, đảo chiều chữ, hay làm tên "trống".
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1345F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// Chữ Latin / chữ số viết kiểu khác (toàn chiều `Ａ`, toán học `𝐀`, khoanh tròn `Ⓐ`): nhìn như chữ thường mà so không khớp.
fn is_styled(c: char) -> bool {
    matches!(
        c,
        '\u{2460}'..='\u{24FF}'
            | '\u{FF01}'..='\u{FF5E}'
            | '\u{1D400}'..='\u{1D7FF}'
            | '\u{1F100}'..='\u{1F1E5}'
    )
}

/// Có từ nào trộn chữ Latin với chữ Kirin / Hy Lạp không: cách giả tên quen thuộc (`аdmin` với `а` Kirin).
fn mixes_scripts(name: &str) -> bool {
    name.split_whitespace().any(|word| {
        let latin = word.chars().any(|c| {
            c.is_alphabetic()
                && matches!(c, 'A'..='Z' | 'a'..='z' | '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}')
        });
        let other = word.chars().any(
            |c| matches!(c, '\u{0370}'..='\u{03FF}' | '\u{0400}'..='\u{052F}' | '\u{1F00}'..='\u{1FFF}'),
        );
        latin && other
    })
}

/// Số địa chỉ web trong bài, kể cả viết thiếu `http://` (`www.…`, `example.com/…`): để đếm, không để thành link.
pub(crate) fn link_count(body: &str) -> usize {
    body.split_whitespace().map(addresses_in).sum()
}

/// Số địa chỉ trong một từ: tách ở dấu câu dính liền trước, để `http://a.example,www.b.example` đếm hai.
fn addresses_in(word: &str) -> usize {
    word.to_lowercase()
        .split([',', ';', '|', '(', ')', '[', ']', '<', '>', '"', '\''])
        .map(|part| {
            let schemes = part.matches("://").count();
            if schemes > 0 { schemes } else { usize::from(looks_like_domain(part)) }
        })
        .sum()
}

/// `www.example`, `shop.example.com/x`: nhãn cuối của tên miền là 2–24 chữ cái ASCII và nhãn trước nó không rỗng. Câu
/// thiếu dấu cách sau dấu chấm (`xong.Rồi`) có dấu tiếng Việt nên thường không khớp; khớp nhầm chỉ đếm dư một link.
fn looks_like_domain(part: &str) -> bool {
    let host = part.split(['/', '?', '#', ':']).next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default().trim_end_matches(['.', '!']);
    let Some((name, last)) = host.rsplit_once('.') else { return false };
    (2..=24).contains(&last.len())
        && last.bytes().all(|b| b.is_ascii_alphabetic())
        && name.chars().next_back().is_some_and(char::is_alphanumeric)
}

/// Dấu tổ hợp của chữ Latin (`U+0300`…, `U+20D0`…). Không gồm dấu của tiếng Thái, Hindi…: ở đó dấu là nguyên âm, bỏ đi là ra từ khác.
fn is_overlay(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}')
}

/// Dạng đem so của chữ: chữ thường, NFKC (chữ toàn chiều, chữ toán học về chữ thường), bỏ dấu tổ hợp không ghép được vào chữ nào
/// (gạch chồng `ca̵sino`), mỗi từ cách nhau một khoảng trắng. Giữ dấu tiếng Việt: bỏ dấu thì từ xấu trùng với từ thường.
pub(crate) fn words_key(text: &str) -> String {
    let plain: String = text.nfkc().filter(|c| !is_overlay(*c)).collect();
    let lower: String = plain.to_lowercase().nfc().collect();
    lower.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).fold(
        String::new(),
        |mut key, word| {
            if !key.is_empty() {
                key.push(' ');
            }
            key.push_str(word);
            key
        },
    )
}

/// `text` có chứa một từ / cụm từ của `suspects` (đã qua [`words_key`]) như từ trọn vẹn không.
pub(crate) fn contains_any(text: &str, suspects: &[String]) -> bool {
    let key = format!(" {} ", words_key(text));
    suspects.iter().any(|suspect| key.contains(&format!(" {suspect} ")))
}

/// HTML an toàn của một bình luận: mọi chữ đã thoát, xuống dòng thành `<br>`, địa chỉ `http(s)://…` thành link.
pub(crate) fn to_html(body: &str) -> String {
    let mut html = String::with_capacity(body.len() + body.len() / 4);
    let mut rest = body;
    while let Some((before, link, after)) = next_link(rest) {
        push_text(&mut html, before);
        let link = escape(link);
        html.push_str(&format!("<a href=\"{link}\" rel=\"{LINK_REL}\">{link}</a>"));
        rest = after;
    }
    push_text(&mut html, rest);
    html
}

fn push_text(html: &mut String, text: &str) {
    html.push_str(&escape(text).replace('\n', "<br>\n"));
}

/// Thoát chữ để đặt vào HTML, cả trong giá trị thuộc tính có ngoặc kép.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Link đầu tiên của `text`: (chữ trước nó, link, chữ sau nó). Mọi lát cắt ở ranh giới ký tự ASCII nên không cắt đôi một
/// chữ có dấu.
fn next_link(text: &str) -> Option<(&str, &str, &str)> {
    let mut from = 0;
    while let Some(offset) = text[from..].find("://") {
        let mark = from + offset;
        from = mark + 3;
        let Some(start) = scheme_start(&text[..mark]) else { continue };
        // `\` cũng dừng link: trình duyệt coi nó như `/`, người đọc thì không.
        let end = text[from..]
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`' | '\\'))
            .map_or(text.len(), |end| from + end);
        let link = trim_punctuation(&text[start..end]);
        if link.len() > from - start && safe_host(&link[from - start..]) {
            return Some((&text[..start], link, &text[start + link.len()..]));
        }
    }
    None
}

/// Đầu của `http` / `https` (không phân biệt hoa thường) đứng cuối `before` và ở đầu một từ.
fn scheme_start(before: &str) -> Option<usize> {
    ["https", "http"].into_iter().find_map(|scheme| {
        let start = before.len().checked_sub(scheme.len())?;
        let found = before.get(start..)?.eq_ignore_ascii_case(scheme);
        let starts_word =
            !before.get(..start)?.chars().next_back().is_some_and(char::is_alphanumeric);
        (found && starts_word).then_some(start)
    })
}

/// Bỏ dấu câu cuối link; `)` thuộc link khi link có `(` (trang Wikipedia). Một lượt từ cuối về: người gửi chuỗi `))))…` dài
/// không làm việc dựng HTML chậm đi.
fn trim_punctuation(link: &str) -> &str {
    let keeps_bracket = link.contains('(');
    link.trim_end_matches(|c: char| {
        matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ']' | '}') || (c == ')' && !keeps_bracket)
    })
}

/// Phần sau `://` có tên máy là ASCII thường (không `người-dùng@`, không chữ giống chữ khác): thứ khác vẫn hiện như chữ,
/// chỉ không bấm được, để link không dẫn tới nơi khác với chữ người đọc thấy.
fn safe_host(rest: &str) -> bool {
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.split(':').next().unwrap_or_default();
    host.contains('.')
        && !host.starts_with('.')
        && authority.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(raw: &str) -> Result<String, Vec<FieldError>> {
        let mut problems = Vec::new();
        let body = clean_body(raw, &mut problems);
        if problems.is_empty() { Ok(body) } else { Err(problems) }
    }

    fn name(raw: &str) -> Result<String, Vec<FieldError>> {
        let mut problems = Vec::new();
        let name = clean_name(raw, &mut problems);
        if problems.is_empty() { Ok(name) } else { Err(problems) }
    }

    #[test]
    fn html_chi_co_br_va_link() {
        assert_eq!(
            to_html("<script>alert(1)</script>\n<img src=x onerror=\"y\"> & 'z'"),
            "&lt;script&gt;alert(1)&lt;/script&gt;<br>\n&lt;img src=x onerror=&quot;y&quot;&gt; &amp; &#39;z&#39;"
        );
        assert_eq!(
            to_html("Xem https://example.com/a?b=1&c=2, nhé"),
            "Xem <a href=\"https://example.com/a?b=1&amp;c=2\" rel=\"nofollow ugc noopener\">https://example.com/a?b=1&amp;c=2</a>, nhé"
        );
        assert_eq!(
            to_html("(HTTP://example.com/x_(y))"),
            "(<a href=\"HTTP://example.com/x_(y))\" rel=\"nofollow ugc noopener\">HTTP://example.com/x_(y))</a>"
        );
    }

    /// Mọi đầu vào: ngoài `<br>` và `<a href="http…" rel="…">…</a>` không còn dấu `<`, `>`, `"` nào.
    #[test]
    fn khong_the_nao_lot_the_hay_thuoc_tinh() {
        for raw in [
            "https://example.com/\"onmouseover=\"alert(1)",
            "https://example.com/'><script>alert(1)</script>",
            "https://example.com/`x`",
            "javascript:alert(1)//http://example.com",
            "javascript://example.com/%0aalert(1)",
            "data:text/html;base64,AAAA vbscript:x",
            "https://user:pass@evil.example/",
            "https://example.com@evil.example/",
            "https://example.com\\@evil.example/",
            "https:///x http://. http://",
            "&lt;b&gt; &#60;b&#62;",
            "https://exаmple.com/ (chữ а Kirin)",
            "<a href=https://example.com>x</a>",
            "xhttp://example.com https://https://example.com",
            "đhttps://example.com",
        ] {
            let html = to_html(raw);
            let mut rest = html.replace("<br>\n", "\n");
            while let Some(start) = rest.find("<a href=\"") {
                let tail = rest[start + 9..].to_owned();
                let (href, tail) = tail.split_once('"').unwrap();
                let scheme = href.to_ascii_lowercase();
                assert!(scheme.starts_with("http://") || scheme.starts_with("https://"), "{raw}");
                assert!(!href.contains('@') && !href.contains(['<', '>', '\'']), "{raw}: {href}");
                let tail = tail.strip_prefix(" rel=\"nofollow ugc noopener\">").unwrap();
                let (shown, tail) = tail.split_once("</a>").unwrap();
                assert_eq!(shown, href, "chữ hiện ra phải là đúng nơi link dẫn tới");
                rest = format!("{}{tail}", &rest[..start]);
            }
            assert!(!rest.contains(['<', '>', '"', '\'']), "{raw} → {html}");
        }
        for raw in ["https://example.com@evil.example/", "javascript://example.com/%0aalert(1)"] {
            assert!(!to_html(raw).contains("<a "), "{raw}");
        }
    }

    #[test]
    fn chan_ky_tu_vo_hinh_va_dieu_khien() {
        for bad in [
            "a\u{202E}b",
            "a\u{200B}b",
            "a\u{0000}b",
            "a\u{00AD}b",
            "a\u{2028}b",
            "\u{E0041}x",
            "a\u{200D}b",
            "a\u{1b}[0m",
        ] {
            assert!(body(bad).is_err(), "{bad:?}");
            assert!(name(bad).is_err(), "{bad:?}");
        }
        let zalgo = format!("a{}", "\u{0335}".repeat(10));
        assert!(body(&zalgo).is_err());
        // Dấu tổ hợp của mọi hệ chữ, không riêng Latin.
        assert!(body(&format!("ก{}", "\u{0E47}".repeat(20))).is_err());
        assert_eq!(body("ที่นี่").unwrap(), "ที่นี่");
        // Bộ chọn kiểu emoji: chỉ sau hình hay trong phím số; một mình nó, giữa chữ, hay trong tên thì không.
        assert_eq!(body("1\u{FE0F}\u{20E3} được").unwrap(), "1\u{FE0F}\u{20E3} được");
        for common in ["™\u{FE0F}", "Hay quá‼\u{FE0F}", "©\u{FE0F} 2026"] {
            assert!(body(common).is_ok(), "{common:?}");
        }
        for hidden in ["\u{FE0F}", "ca\u{FE0F}sino", "8\u{FE0F}8bet", "❤\u{FE0F}\u{FE0F}"] {
            assert!(body(hidden).is_err(), "{hidden:?}");
        }
        assert!(name("La\u{FE0F}n").is_err());
        // Tiếng Việt dạng tổ hợp (NFD) và emoji ghép vẫn nhận.
        assert_eq!(body("tie\u{0302}\u{0301}ng Vie\u{0323}\u{0302}t").unwrap(), "tiếng Việt");
        assert_eq!(
            body("👨\u{200D}👩\u{200D}👧 ❤\u{FE0F}").unwrap(),
            "👨\u{200D}👩\u{200D}👧 ❤\u{FE0F}"
        );
        assert_eq!(body("👍").unwrap(), "👍");
    }

    #[test]
    fn chuan_hoa_va_do_dai() {
        assert_eq!(body("  a  \r\n\r\n\r\n\r\nb\r ").unwrap(), "a\n\nb");
        assert!(body(" \n ").is_err());
        assert!(body("...").is_err());
        assert!(body(&"ă".repeat(BODY_MAX)).is_ok());
        assert_eq!(body(&"ă".repeat(BODY_MAX + 1)).unwrap_err()[0].code, "length");
        assert_eq!(body(&"ă".repeat(BODY_MAX * 3)).unwrap_err()[0].code, "length");
    }

    #[test]
    fn ten_hien_thi() {
        assert_eq!(name("  Lan   Anh ").unwrap(), "Lan Anh");
        assert!(name("---").is_err());
        assert!(name("Lan\nAnh").is_err());
        assert!(name("\u{0430}dmin").is_err(), "chữ а Kirin trong từ Latin");
        assert!(name("Иван").is_ok());
        for fake in ["Ａdmin", "𝐀dmin", "Ⓐdmin", "http://x.example", "Xem www.casino.example"]
        {
            assert!(name(fake).is_err(), "{fake}");
        }
        assert!(name("TS. Nguyễn.Anh").is_ok(), "viết tắt có dấu chấm không phải link");
        assert!(name(&"a".repeat(NAME_MAX + 1)).is_err());
    }

    #[test]
    fn dem_link_va_tu_nghi_ngo() {
        assert_eq!(link_count("a https://example.com b www.example.org c example.net/x"), 3);
        assert_eq!(link_count("http://a.example,http://b.example,http://c.example"), 3);
        assert_eq!(link_count("http://a.example,www.b.example,c.example"), 3);
        assert_eq!(link_count("Giá 3.500 đ, xong rồi. Cảm ơn!"), 0);
        let words = [words_key("Cá  Độ"), words_key("casino")];
        assert!(contains_any("Trang CÁ ĐỘ uy tín", &words));
        assert!(contains_any("vào casino!", &words));
        assert!(!contains_any("casinos, con cá độc", &words));
        assert!(contains_any("ｃａｓｉｎｏ và ca\u{0335}sino", &words[1..]));
        assert!(contains_any("ca\u{0335}sino", &words) && !contains_any("ca do", &words));
        assert!(!contains_any("กัน", &[words_key("กิน")]), "dấu tiếng Thái là nguyên âm");
    }
}
