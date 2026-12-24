//! Lọc thân HTML của bản tin do người soạn đưa vào.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};

use super::rules::is_blank;

/// Số thẻ tối đa: bộ dựng cây tốn thời gian và bộ nhớ theo số thẻ, không chỉ theo số byte.
pub(crate) const TAGS_MAX: usize = 5_000;
/// Ảnh, bảng, ô: rộng / cao tối đa (điểm ảnh hay phần trăm).
const SIZE_MAX: u32 = 2_000;
/// Tổng chiều cao khai trong cả thân: quá thì các thẻ sau mất `height` (ảnh hiện cỡ thật, ô cao vừa nội dung). Một thư dài thật khoảng một
/// nửa số này.
const HEIGHTS_MAX: u32 = 10_000;
/// Viền và khoảng đệm của bảng.
const SPACING_MAX: u32 = 50;
/// Số dòng trống (hay `<br>`) liền nhau được giữ.
const BLANKS_MAX: usize = 3;

/// Tổng số byte tối đa mà thẻ `a` dài nhất sinh ra khi được mở lại ở mọi thẻ khác.
const LINK_COPIES_MAX: usize = 4 * 1024 * 1024;

/// Thẻ định dạng (HTML Standard, "formatting" category), trừ `a`: `a` cần giữ địa chỉ. Kèm `html`, `body`: thẻ thứ hai trở đi gộp thuộc tính
/// vào thẻ đầu, mỗi lần dò lại mọi thuộc tính đã có, nên vài nghìn thẻ như vậy chiếm máy chủ hàng giây.
const BARE: [&str; 15] = [
    "b", "big", "body", "code", "em", "font", "html", "i", "nobr", "s", "small", "strike",
    "strong", "tt", "u",
];

/// Lọc thân HTML theo danh sách cho phép: chỉ thẻ trình bày; không script, form, khung nhúng, `style`, `class`, `id`, sự kiện —
/// nên thân không che, không đẩy được chân thư. Link chỉ `http(s)`, `mailto`, `tel`; ảnh chỉ `https`. Cây thẻ được dựng lại
/// và đóng đủ, nên thân không nuốt phần đứng sau nó. `None`: quá nhiều thẻ.
pub(crate) fn clean_html(raw: &str) -> Option<String> {
    let raw = bare_formatting(raw)?;
    const TAGS: [&str; 34] = [
        "a",
        "b",
        "blockquote",
        "br",
        "caption",
        "center",
        "code",
        "div",
        "em",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "hr",
        "i",
        "img",
        "li",
        "ol",
        "p",
        "pre",
        "s",
        "small",
        "span",
        "strong",
        "sub",
        "sup",
        "table",
        "tbody",
        "td",
        "th",
        "tr",
        "ul",
    ];
    let sizes = HashSet::from(["align", "valign", "width", "height"]);
    let cell =
        HashSet::from(["align", "valign", "width", "height", "bgcolor", "colspan", "rowspan"]);
    let table =
        HashSet::from(["align", "width", "bgcolor", "border", "cellpadding", "cellspacing"]);
    let attributes = HashMap::from([
        ("a", HashSet::from(["href", "title"])),
        ("img", HashSet::from(["src", "alt", "title", "width", "height"])),
        ("table", table),
        ("td", cell.clone()),
        ("th", cell),
        ("tr", HashSet::from(["align", "valign", "bgcolor"])),
        ("p", HashSet::from(["align"])),
        ("div", HashSet::from(["align"])),
        ("hr", sizes),
    ]);
    // `Atomic` vì bộ lọc nhận hàm `Fn` (không được sửa biến thường); chỉ một luồng dùng.
    let heights = AtomicU32::new(0);
    let mut filter = ammonia::Builder::empty();
    filter
        .tags(HashSet::from(TAGS))
        .clean_content_tags(HashSet::from(["script", "style", "title", "template", "noscript"]))
        .tag_attributes(attributes)
        .url_schemes(HashSet::from(["http", "https", "mailto", "tel"]))
        .url_relative(ammonia::UrlRelative::Deny)
        .attribute_filter(move |element, attribute, value| {
            // `None` bỏ thuộc tính: ảnh `http` bị hộp thư chặn, `mailto:` / `tel:` không phải ảnh; ô hay ảnh cao quá cỡ đẩy chân
            // thư ra khỏi tầm mắt người đọc.
            let fits = match attribute {
                "src" if element == "img" => {
                    value.trim_start().to_ascii_lowercase().starts_with("https://")
                }
                "height" => pixels(value).is_some_and(|size| {
                    size <= SIZE_MAX
                        && heights.fetch_add(size, Ordering::Relaxed).saturating_add(size)
                            <= HEIGHTS_MAX
                }),
                "width" => pixels(value).is_some_and(|size| size <= SIZE_MAX),
                "border" | "cellpadding" | "cellspacing" => {
                    pixels(value).is_some_and(|size| size <= SPACING_MAX)
                }
                _ => true,
            };
            fits.then(|| value.into())
        })
        .link_rel(Some("noopener noreferrer"));
    Some(squeeze_lines(&squeeze_breaks(&filter.clean(&raw).to_string())))
}

/// Viết lại thẻ định dạng TRƯỚC khi dựng cây: không còn thuộc tính nào, riêng `a` chỉ còn `href` và `title`. `None`: thân sẽ nở quá to.
///
/// Luật HTML mở lại ở mỗi đoạn văn mọi thẻ định dạng chưa đóng, chép cả thuộc tính, và chỉ gộp thẻ giống hệt nhau (tối đa ba).
/// `<b a=1><b a=2>…` không giống nhau nên vài nghìn thẻ nhân vài nghìn đoạn thành hàng chục triệu nút từ một thân vài chục KB; một thẻ
/// `a` mười nghìn thuộc tính cũng vậy. Ở đầu ra, sau `<b` luôn là `>` và sau `<a` luôn là dạng chuẩn do hàm này viết, nên dù HTML còn lại
/// viết hỏng kiểu gì thì bộ dựng cây cũng không đọc ra thẻ định dạng mang thuộc tính khác. Mọi `<` ở đầu ra đều đã được đếm.
fn bare_formatting(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    let (mut tags, mut longest) = (0_usize, 0_usize);
    while let Some((before, tag)) = rest.split_once('<') {
        tags += 1;
        out.push_str(before);
        out.push('<');
        let length = tag.bytes().take_while(u8::is_ascii_alphanumeric).count();
        // Toàn ASCII nên cắt đúng ranh giới chữ.
        let (name, after) = tag.split_at(length);
        let whole = after.is_empty() || after.starts_with(|c| is_space(c) || c == '/' || c == '>');
        let link = name.eq_ignore_ascii_case("a");
        if whole && (link || BARE.iter().any(|known| name.eq_ignore_ascii_case(known))) {
            let start = out.len();
            out.push_str(name);
            let (attributes, behind) = attributes_of(after);
            for wanted in ["href", "title"].into_iter().filter(|_| link) {
                let found = attributes.iter().find(|(name, _)| name.eq_ignore_ascii_case(wanted));
                if let Some((_, value)) = found {
                    // Thoát cả `<`: ngữ cảnh quanh thẻ này có thể khiến bộ dựng cây đọc giá trị như HTML, mà thẻ bên trong thì chưa ai
                    // viết lại. Trong giá trị thuộc tính, dạng thoát đọc ra y như cũ.
                    let value =
                        value.replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;");
                    out.push_str(&format!(" {wanted}=\"{value}\""));
                }
            }
            out.push('>');
            longest = longest.max(out.len() - start);
            rest = behind;
        } else {
            rest = tag;
        }
    }
    out.push_str(rest);
    // Thẻ rút gọn dài vài byte thì tích này không bao giờ tới trần: chỉ link rất dài mới bị chặn.
    (tags <= TAGS_MAX && longest.saturating_mul(tags) <= LINK_COPIES_MAX).then_some(out)
}

/// Khoảng trắng theo luật HTML.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// Thuộc tính của một thẻ (`tag`: phần sau tên thẻ), và phần đứng sau dấu `>` đóng thẻ. Cắt theo đúng luật tách thẻ của HTML Standard
/// (13.2.5.32 trở đi). Thẻ không đóng thì không còn gì phía sau, như trình duyệt.
fn attributes_of(tag: &str) -> (Vec<(&str, &str)>, &str) {
    let mut found = Vec::new();
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c| is_space(c) || c == '/');
        if let Some(behind) = rest.strip_prefix('>') {
            return (found, behind);
        }
        // Dấu `=` đứng đầu là một phần của tên.
        let Some(first) = rest.chars().next() else { return (found, "") };
        let end = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| is_space(*c) || matches!(c, '/' | '>' | '='))
            .map_or(rest.len(), |(at, _)| at.max(first.len_utf8()));
        let (name, after) = rest.split_at(end);
        let Some(value) = after.trim_start_matches(is_space).strip_prefix('=') else {
            found.push((name, ""));
            rest = after;
            continue;
        };
        let value = value.trim_start_matches(is_space);
        let quoted = ['"', '\''].into_iter().find_map(|quote| {
            // Ngoặc không đóng: nuốt tới hết.
            value.strip_prefix(quote).map(|value| value.split_once(quote).unwrap_or((value, "")))
        });
        let (value, behind) = quoted.unwrap_or_else(|| {
            let end = value.find(|c| is_space(c) || c == '>').unwrap_or(value.len());
            value.split_at(end)
        });
        found.push((name, value));
        rest = behind;
    }
}

/// Số ở đầu giá trị kích thước (`600`, `600px`, `100%`), như trình duyệt đọc.
fn pixels(value: &str) -> Option<u32> {
    let value = value.trim();
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    value.get(..digits)?.parse().ok()
}

/// Giữ tối đa [`BLANKS_MAX`] dòng trống liền nhau: hàng vạn dòng trống đẩy chân thư ra khỏi tầm mắt người đọc.
pub(crate) fn squeeze_lines(text: &str) -> String {
    let mut blanks = 0_usize;
    let kept: Vec<&str> = text
        .split('\n')
        .filter(|line| {
            blanks = if is_blank(line) { blanks + 1 } else { 0 };
            blanks <= BLANKS_MAX
        })
        .collect();
    kept.join("\n")
}

/// Đoạn HTML đã lọc này có hiện ra gì không: chữ, ảnh hay đường kẻ. Thẻ rỗng (`<b></b>`) thì không.
fn shows_something(html: &str) -> bool {
    let mut rest = html;
    while let Some((text, tag)) = rest.split_once('<') {
        if !is_blank(&text.replace("&nbsp;", " "))
            || tag.starts_with("img")
            || tag.starts_with("hr")
        {
            return true;
        }
        // `>` nằm trong thuộc tính mà cắt nhầm ở đó thì phần dư bị coi là chữ: giữ thừa một dòng, không mất chữ.
        rest = tag.split_once('>').map_or("", |(_, after)| after);
    }
    !is_blank(&rest.replace("&nbsp;", " "))
}

/// Như [`squeeze_lines`], cho `<br>` của HTML đã lọc.
fn squeeze_breaks(html: &str) -> String {
    const BREAK: &str = "<br>";
    let mut out = String::with_capacity(html.len());
    let mut run = 0_usize;
    for (n, part) in html.split(BREAK).enumerate() {
        if n > 0 {
            run += 1;
            if run <= BLANKS_MAX {
                out.push_str(BREAK);
            }
        }
        if shows_something(part) {
            run = 0;
        }
        out.push_str(part);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(raw: &str) -> String {
        clean_html(raw).unwrap()
    }

    #[test]
    fn loc_html_chi_giu_the_trinh_bay() {
        let kept = clean(
            "<h1>Chào</h1><p align=\"center\">Xem <a href=\"https://example.com/a?b=1&c=2\" onclick=\"x()\">bài</a></p>\
             <img src=\"https://example.com/a.png\" alt=\"Ảnh\" onerror=\"x()\"><table width=\"600\"><tbody><tr><td>1</td></tr></tbody></table>",
        );
        assert!(kept.contains("<h1>Chào</h1>") && kept.contains("<p align=\"center\">"), "{kept}");
        assert!(kept.contains("href=\"https://example.com/a?b=1&amp;c=2\""), "{kept}");
        assert!(kept.contains("src=\"https://example.com/a.png\"") && kept.contains("<td>1</td>"));
        assert!(!kept.contains("onclick") && !kept.contains("onerror"), "{kept}");

        for (raw, gone) in [
            ("<script>alert(1)</script>", "alert"),
            ("<style>.x{display:none}</style>", "display"),
            ("<p style=\"display:none\" class=\"x\" id=\"y\">a</p>", "="),
            ("<a href=\"javascript:alert(1)\">a</a>", "javascript"),
            ("<a href=\" jav&#x09;ascript:alert(1)\">a</a>", "ascript"),
            ("<a href=\"/noi-bo\">a</a>", "href"),
            ("<img src=\"http://example.com/a.png\">", "src"),
            ("<img src=\"data:image/svg+xml,x\">", "src"),
            ("<iframe src=\"https://example.com\"></iframe>", "iframe"),
            ("<form action=\"https://example.com\"><input name=\"p\"></form>", "<"),
            ("<!-- <p> -->", "<"),
            ("<svg><style><img src=x onerror=alert(1)></style></svg>", "onerror"),
            ("<math><mtext><table><mglyph><style><img src onerror=alert(1)>", "onerror"),
        ] {
            let cleaned = clean(raw);
            assert!(!cleaned.contains(gone), "{raw} → {cleaned}");
        }
    }

    /// Thân viết hỏng không nuốt được chân thư đứng sau nó.
    #[test]
    fn the_mo_va_ghi_chu_deu_dong() {
        for raw in [
            "<div><b>",
            "a <!--",
            "<a href=\"https://example.com/",
            "<table><tr><td>",
            "<p title='",
        ] {
            let page = format!("<div>{}</div><p>CHÂN THƯ</p>", clean(raw));
            let again =
                ammonia::Builder::empty().tags(HashSet::from(["p"])).clean(&page).to_string();
            assert!(again.contains("<p>CHÂN THƯ</p>"), "{raw} → {page}");
        }
    }

    /// Thân nhỏ không được làm bộ dựng cây sinh ra hàng trăm triệu nút: chạy xong nhanh và ra kết quả nhỏ.
    #[test]
    fn the_dinh_dang_chong_nhau_khong_lam_no_bo_nho() {
        let open: String = (0..1_500).map(|n| format!("<b a={n}><i\tb='>{n}'>")).collect();
        let raw = format!("<p>{open}{}", "<p>x".repeat(1_500));
        let cleaned = clean(&raw);
        assert!(cleaned.len() < 200_000, "{}", cleaned.len());
        assert!(clean_html(&"<p>x".repeat(TAGS_MAX + 1)).is_none());
        // Lồng rất sâu cũng xong.
        assert!(clean(&"<div>".repeat(TAGS_MAX)).len() < 100_000);
    }

    /// Thẻ `a` không đóng được mở lại ở mỗi đoạn, kèm mọi thuộc tính của nó.
    #[test]
    fn the_a_nhieu_thuoc_tinh_khong_lam_no_bo_nho() {
        let names: String = (0..12_000).map(|n| format!(" {n:x}")).collect();
        let paragraphs = "<p>x".repeat(4_000);
        let cleaned = clean(&format!("<p><a{names} href=\"https://example.com\">{paragraphs}"));
        assert!(cleaned.len() < 500_000, "{}", cleaned.len());
        let long = "x".repeat(60_000);
        assert!(clean_html(&format!("<p><a title=\"{long}\">{paragraphs}")).is_none());
        // Ngoặc viết lệch để che độ dài thật cũng vậy: `title` thật nằm sau.
        let hidden = format!("<p><a =\" title=\">{long}\">{paragraphs}");
        assert!(clean_html(&hidden).is_none_or(|cleaned| cleaned.len() < 500_000));
        // Link dài bình thường trong thư nhiều thẻ thì được.
        let link = format!("<p><a href=\"https://example.com/?{}\">x</a></p>", "x".repeat(300));
        assert!(clean(&link.repeat(200)).contains("example.com"));
    }

    /// Thẻ giấu trong giá trị của `a`, khi bộ dựng cây không đọc `a` đó là thẻ (nằm trong ghi chú hay trong thuộc tính khác): vẫn bị viết
    /// lại và đếm. Viết lại lần nữa mà không đổi gì nghĩa là không còn thẻ nào sót.
    #[test]
    fn the_giau_trong_gia_tri_khong_lot() {
        for (open, close) in [
            ("<!--<a title='-->", "'>"),
            ("<p z=\"<a title='>", "'>"),
            ("<!--<a href=\"-->", "\">"),
            ("<p z='<a title=\">", "\">"),
        ] {
            for hidden in ["<a k1 k2 k3>", "<b 1><b 2><i x=1>"] {
                let raw = format!("{open}<p>{hidden}<p>x<p>x{close}Tin");
                let bare = bare_formatting(&raw).unwrap();
                assert_eq!(bare_formatting(&bare).unwrap(), bare, "{raw}");
                assert!(!bare.contains("k1") || bare.contains("&lt;a k1"), "{raw} → {bare}");
            }
        }
        // Cỡ thật của kiểu tấn công này.
        let names: String = (0..10_000).map(|n| format!(" {n:x}")).collect();
        let bolds: String = (0..3_000).map(|n| format!("<b {n:x}>")).collect();
        for hidden in [format!("<a{names}>"), bolds] {
            let paragraphs = "<p>x".repeat(8_000);
            for open in ["<!--<a title='-->", "<p z=\"<a title='>"] {
                let cleaned = clean_html(&format!("{open}<p>{hidden}{paragraphs}'>"));
                assert!(cleaned.is_none_or(|cleaned| cleaned.len() < 500_000));
            }
        }
    }

    /// Ghép ngẫu nhiên (dãy cố định) các mảnh HTML hỏng: viết lại lần nữa không đổi gì, tức không thẻ định dạng nào sót thuộc tính.
    #[test]
    fn manh_html_hong_ghep_kieu_gi_cung_khong_sot() {
        const PIECES: [&str; 24] = [
            "<a",
            "<b",
            "<B",
            "</b",
            "<p",
            "<!--",
            "-->",
            "<",
            ">",
            "\"",
            "'",
            "=",
            " ",
            "/",
            "\n",
            "x",
            "é",
            " href=",
            " title=",
            "&quot;",
            "&lt;",
            "<script>",
            "</script>",
            "<font ",
        ];
        let mut seed = 1_u64;
        for _ in 0..30_000 {
            let mut raw = String::new();
            for _ in 0..14 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let at = usize::try_from(seed >> 33).unwrap() % PIECES.len();
                raw.push_str(PIECES[at]);
            }
            let bare = bare_formatting(&raw).unwrap();
            assert_eq!(bare_formatting(&bare).unwrap(), bare, "{raw}");
        }
    }

    #[test]
    fn thuoc_tinh_cua_the_dinh_dang_bi_bo_ma_khong_mat_chu() {
        for (raw, bare) in [
            ("a<b title=\"x>y\" z>b</b>c", "a<b>b</b>c"),
            ("<STRONG\nx=1>b</STRONG>", "<STRONG>b</STRONG>"),
            ("<b/><<i x>é", "<b><<i>é"),
            ("<br x><big-x y><bé z>", "<br x><big-x y><bé z>"),
            ("<b it's>Tin</b>", "<b>Tin</b>"),
            ("<b a=\"x>Tin <u b=1>", "<b>"),
            ("Tin <b x", "Tin <b>"),
            (
                "<A x HREF = 'a\"b>c' title=t/ href=2 y>d",
                "<A href=\"a&quot;b&gt;c\" title=\"t/\">d",
            ),
            ("<a =\" c=\"x>y\">z", "<a>z"),
            ("<a/href=x>y<a>", "<a href=\"x\">y<a>"),
        ] {
            assert_eq!(bare_formatting(raw).unwrap(), bare, "{raw}");
        }
        assert_eq!(clean("<b title=\"x>y\">Tin</b>"), "<b>Tin</b>");
    }

    /// `<html>`, `<body>` lặp lại gộp thuộc tính vào thẻ đầu: hàng nghìn thẻ nhân hàng nghìn thuộc tính.
    #[test]
    fn the_html_body_khong_mang_thuoc_tinh() {
        assert_eq!(bare_formatting("<html a b=1><BODY\nbgcolor=x>Tin").unwrap(), "<html><BODY>Tin");
        let names: String = (0..12_000).map(|n| format!(" {n:x}")).collect();
        let bare = bare_formatting(&format!("<html{names}>{}", "<html a>".repeat(4_000))).unwrap();
        assert_eq!(bare, "<html>".repeat(4_001));
    }

    /// Khoảng trống dựng bằng thẻ rỗng, ký tự vô hình, hay nhiều ô cao cộng lại.
    #[test]
    fn khoang_trong_tra_hinh() {
        let breaks = |html: &str| clean(html).matches("<br>").count();
        assert_eq!(breaks(&format!("a{}b", "<br><b></b>".repeat(1_600))), BLANKS_MAX);
        assert_eq!(breaks(&format!("a{}b", "<br>\u{200B}<i>&nbsp;</i>".repeat(900))), BLANKS_MAX);
        let shown = "<br><img src=\"https://example.com/a.png\"><br><hr><br><b>x</b>";
        assert_eq!(breaks(&shown.repeat(3)), 9);
        let cells =
            clean(&format!("<table>{}</table>", "<tr><td height=2000>x</td></tr>".repeat(1_200)));
        assert_eq!(cells.matches("height=\"2000\"").count(), 5);
        assert_eq!(
            squeeze_lines(&format!("a{}b", "\n\u{200B}\u{2800}".repeat(9_000))).lines().count(),
            5
        );
    }

    /// Không đẩy được chân thư ra xa bằng khoảng trống khổng lồ.
    #[test]
    fn khong_co_khoang_trong_khong_lo() {
        let image =
            clean("<img src=\"https://example.com/a.png\" width=\"600\" height=\"100000\">");
        assert!(image.contains("width=\"600\"") && !image.contains("height"), "{image}");
        let table = clean("<table cellpadding=\"9000\" border=\"1\" width=\"100%\"></table>");
        assert!(table.contains("width=\"100%\"") && table.contains("border=\"1\""), "{table}");
        assert!(!table.contains("cellpadding"), "{table}");
        assert_eq!(
            clean(&format!("a{}b<br>c", "<br> &nbsp;".repeat(900))).matches("<br>").count(),
            4
        );
        assert_eq!(squeeze_lines(&format!("a{}b\n\nc", "\n \t".repeat(900))).lines().count(), 7);
    }
}
