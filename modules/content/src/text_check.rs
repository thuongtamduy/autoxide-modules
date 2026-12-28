//! Chữ hiển thị của bài, chuyên mục, tác giả: từ chối ký tự điều khiển và ký tự vô hình / đảo chiều (`U+202E`), thứ làm người đọc thấy một
//! chữ khác chữ đang lưu, giả tên người khác và lọt bộ lọc từ. Khác `placements::check_text` (SEO, banner) ở hai điểm: chữ nhiều dòng được
//! xuống dòng và có tab, và biểu tượng cảm xúc ghép từ nhiều ký tự thì được giữ nguyên.

use autoxide_kernel::error::FieldError;

use crate::redirects_check::is_invisible;

/// Ghép hai biểu tượng thành một (gia đình, nghề nghiệp).
const JOINER: char = '\u{200D}';
/// Vẽ ký tự trước nó thành biểu tượng màu (`❤` thành `❤️`).
const EMOJI_STYLE: char = '\u{FE0F}';

/// `lines`: chữ nhiều dòng.
pub(crate) fn reject_invisible(
    field: &str,
    text: &str,
    lines: bool,
    problems: &mut Vec<FieldError>,
) {
    let mut before = ' ';
    for c in text.chars() {
        let control = c.is_control() && !(lines && matches!(c, '\n' | '\r' | '\t'));
        let separator = matches!(c, '\u{2028}' | '\u{2029}');
        if control || separator || (is_invisible(c) && !in_emoji(before, c)) {
            let field = field.to_owned();
            problems.push(if lines {
                FieldError::new(
                    field,
                    "format",
                    "must not contain control characters or invisible characters",
                )
            } else {
                FieldError::new(
                    field,
                    "format",
                    "must not contain control characters, line breaks or invisible characters",
                )
            });
            return;
        }
        before = c;
    }
}

/// `c` là phần của một biểu tượng: đứng ngay sau một biểu tượng, không sau chữ, khoảng trắng hay dấu câu thường.
fn in_emoji(before: char, c: char) -> bool {
    match c {
        // `1️⃣`, `#️⃣` là số và dấu thường kèm ký tự này.
        EMOJI_STYLE => symbol(before) || matches!(before, '0'..='9' | '#' | '*'),
        JOINER => symbol(before) || before == EMOJI_STYLE,
        _ => false,
    }
}

fn symbol(c: char) -> bool {
    matches!(c, '\u{00A9}' | '\u{00AE}' | '\u{203C}' | '\u{2049}' | '\u{2100}'..='\u{2BFF}' | '\u{3030}' | '\u{303D}' | '\u{3297}' | '\u{3299}' | '\u{1F000}'..='\u{1FAFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(text: &str, lines: bool) -> Vec<String> {
        let mut problems = Vec::new();
        reject_invisible("title", text, lines, &mut problems);
        problems.iter().map(|problem| problem.code.to_string()).collect()
    }

    #[test]
    fn chan_chu_vo_hinh_va_dao_chieu() {
        for text in [
            "a\u{202E}b",
            "a\u{200B}b",
            "a\u{2066}b",
            "a\u{FEFF}b",
            "a\u{00AD}b",
            "a\0b",
            "a\u{1b}b",
            "a\u{2028}b",
            "a\u{200D}b",
            "a\u{FE0F}b",
            " \u{200D}",
            "❤\u{FE0F}\u{FE0F}",
            "👨\u{200D}\u{200D}👩",
        ] {
            assert_eq!(codes(text, false), ["format"], "{text:?}");
            assert_eq!(codes(text, true), ["format"], "{text:?}");
        }
        for text in ["a\nb", "a\r\nb", "a\tb"] {
            assert_eq!(codes(text, false), ["format"], "{text:?}");
            assert!(codes(text, true).is_empty(), "{text:?}");
        }
        for text in [
            "Phở bò Hà Nội – 50% “ngon”",
            "Pho\u{31B}\u{309}",
            "",
            "1\u{FE0F}\u{20E3} ❤\u{FE0F} 👨\u{200D}👩\u{200D}👧 ❤\u{FE0F}\u{200D}🔥 👍🏽",
        ] {
            assert!(codes(text, false).is_empty(), "{text:?}");
        }
    }

    /// Bài, chuyên mục, tác giả: tạo và sửa cùng bị kiểm, lỗi nêu đúng ô.
    #[tokio::test]
    async fn bai_chuyen_muc_tac_gia_tu_choi_chu_vo_hinh() {
        use crate::org_tests::{app, call, id, made};
        use autoxide_testkit::TestDatabase;
        use serde_json::{Value, json};
        TestDatabase::run(async |test| {
            let (app, _) = app(test).await;
            let text = |name: &str, more: &str| json!({"translations": [{"locale": "vi", "name": name, "slug": "s", "description": more}]});
            let term = |name: &str, more: &str| {
                let mut body = text(name, more);
                body["kind"] = json!("category");
                body
            };
            let post = |title: &str, excerpt: &str| json!({"kind": "post", "locale": "vi", "title": title, "slug": "s", "excerpt": excerpt});
            let author = |name: &str, bio: &str| json!({"name": name, "slug": "s", "bio": bio});
            let bad = "Quà\u{202E}gnặt";
            let lines = "Dòng một\nDòng hai ❤\u{FE0F}";
            let fields = async |method: &str, uri: &str, body: Value| -> Vec<String> {
                let (status, answer) = call(&app, method, uri, "boss", Some(body)).await;
                assert_eq!(status.as_u16(), 422, "{answer}");
                let rows = answer["errors"].as_array().unwrap();
                rows.iter().map(|row| format!("{}:{}", row["field"], row["code"]).replace('"', "")).collect()
            };
            let both = |one: &str, two: &str| [format!("{one}:format"), format!("{two}:format")];
            let (names, posts, authors) = (
                both("translations.name", "translations.description"),
                both("title", "excerpt"),
                both("name", "bio"),
            );
            assert_eq!(fields("POST", "/terms", term(bad, bad)).await, names);
            assert_eq!(fields("POST", "/entries", post(bad, bad)).await, posts);
            assert_eq!(fields("POST", "/authors", author(bad, bad)).await, authors);
            let made_term = id(&made(&app, "/terms", "boss", term("Tin", lines)).await);
            let made_post = id(&made(&app, "/entries", "boss", post("Bài", lines)).await);
            let made_author = id(&made(&app, "/authors", "boss", author("Bếp", lines)).await);
            assert_eq!(fields("PATCH", &format!("/terms/{made_term}"), text(bad, bad)).await, names);
            let change = json!({"title": bad, "excerpt": bad});
            assert_eq!(fields("PATCH", &format!("/entries/{made_post}"), change).await, posts);
            let change = json!({"name": bad, "bio": bad});
            assert_eq!(fields("PATCH", &format!("/authors/{made_author}"), change).await, authors);
        })
        .await
        .unwrap();
    }
}
