//! Chữ người dùng gõ: kiểm độ dài và ký tự, ô tìm, slug. Bỏ dấu và luật slug: `modules_common`.

use autoxide_kernel::error::{Error, FieldError};
use modules_common::slug::MAX_LENGTH as SLUG_MAX;
pub(crate) use modules_common::slug::{
    candidates as slug_candidates, from_title as slug_from, is_valid as is_slug,
};
pub(crate) use modules_common::text::fold_words as fold;

/// Độ dài tối đa của ô tìm `q`.
const QUERY_MAX: usize = 100;

/// Cột tìm kiếm từ nhiều đoạn chữ: mỗi đoạn một dòng, nên chữ tìm không khớp vắt qua hai đoạn.
pub(crate) fn folded<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let parts: Vec<String> = parts.into_iter().map(fold).filter(|part| !part.is_empty()).collect();
    parts.join("\n")
}

/// Ô tìm `q` đã chuẩn hoá; trống là không lọc, dài quá là 422.
pub(crate) fn query(raw: Option<&str>) -> Result<Option<String>, Error> {
    let raw = raw.unwrap_or_default();
    // Chữ thô quá dài bị từ chối trước khi bỏ dấu, để không tốn công với đầu vào khổng lồ.
    let folded = if raw.len() > QUERY_MAX * 16 { None } else { Some(fold(raw)) };
    match folded {
        Some(folded) if folded.chars().count() <= QUERY_MAX => {
            Ok((!folded.is_empty()).then_some(folded))
        }
        _ => Err(Error::validation(vec![
            FieldError::new("q", "length", "must be at most {q_max_length} characters")
                .with_param("q_max_length", QUERY_MAX),
        ])),
    }
}

/// Ký tự không nhìn thấy hay đảo chiều chữ: dùng để giả tên, giấu chữ.
fn is_hidden(character: char) -> bool {
    character.is_control()
        || matches!(character, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// Một dòng chữ (tên, nhãn): bỏ khoảng trắng hai đầu, `min`–`max` ký tự, không ký tự ẩn.
pub(crate) fn line(
    field: &'static str,
    text: &str,
    min: usize,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    let text = text.trim();
    let length = text.chars().count();
    if length < min || length > max {
        problems.push(
            FieldError::new(field, "length", "must be {min} to {max} characters, not only spaces")
                .with_param("min", min)
                .with_param("max", max),
        );
    } else if text.chars().any(is_hidden) {
        problems.push(hidden(field));
    }
    text.to_owned()
}

/// Chữ thuần nhiều dòng (mô tả): như [`line`], cho phép xuống dòng và tab, có thể trống.
pub(crate) fn paragraphs(
    field: &'static str,
    text: &str,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    let text = text.trim().replace("\r\n", "\n");
    if text.chars().count() > max {
        problems.push(
            FieldError::new(field, "length", "must be at most {max} characters")
                .with_param("max", max),
        );
    } else if text
        .chars()
        .any(|character| !matches!(character, '\n' | '\t') && is_hidden(character))
    {
        problems.push(hidden(field));
    }
    text
}

fn hidden(field: &'static str) -> FieldError {
    FieldError::new(field, "characters", "must not contain control or invisible characters")
}

/// Slug gửi lên, hay làm từ tên khi không gửi.
pub(crate) fn slug(
    field: &'static str,
    given: Option<&str>,
    name: &str,
    problems: &mut Vec<FieldError>,
) -> String {
    match given {
        Some(given) => {
            if !is_slug(given) {
                problems.push(
                    FieldError::new(
                        field,
                        "format",
                        "must be lower-case letters a-z and digits joined by single `-`, at most {slug_max_length} \
                         characters",
                    )
                    .with_param("slug_max_length", SLUG_MAX),
                );
            }
            given.to_owned()
        }
        None => slug_from(name).unwrap_or_else(|| {
            // Tên trống đã có lỗi của nó.
            if !name.is_empty() {
                problems.push(FieldError::new(
                    field,
                    "required",
                    "is required when the name has no letter or digit",
                ));
            }
            String::new()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cot_tim_bo_doan_trong() {
        assert_eq!(folded(["Áo", "", "Shirt"]), "ao\nshirt");
    }

    #[test]
    fn o_tim() {
        assert_eq!(query(None).unwrap(), None);
        assert_eq!(query(Some(" \u{301} ")).unwrap(), None);
        assert_eq!(query(Some(" Chảo ")).unwrap().as_deref(), Some("chao"));
        assert!(query(Some(&"a".repeat(101))).is_err());
        assert!(query(Some(&"a".repeat(1_000_000))).is_err());
    }

    #[test]
    fn chu_an_bi_tu_choi() {
        let check = |text: &str| {
            let mut problems = Vec::new();
            line("name", text, 1, 10, &mut problems);
            problems.len()
        };
        assert_eq!(check("Áo thun"), 0);
        for bad in ["", "   ", "a\u{202e}b", "a\nb", "a\u{200b}b", "12345678901"] {
            assert_eq!(check(bad), 1, "{bad:?}");
        }
        let mut problems = Vec::new();
        assert_eq!(paragraphs("description", " a\r\nb ", 10, &mut problems), "a\nb");
        paragraphs("description", "a\u{202e}", 10, &mut problems);
        assert_eq!(problems.len(), 1);
    }
}
