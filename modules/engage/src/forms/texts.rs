//! Chữ của form theo ngôn ngữ, và kiểm chữ thuần. Mã ngôn ngữ theo luật chung của kernel (`i18n::canonical_locale`).

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::error::FieldError;
use autoxide_kernel::i18n::canonical_locale;

/// Chữ theo ngôn ngữ: `{"vi": "Họ tên", "en": "Name"}`, khoá đã ở dạng chuẩn.
pub(crate) type Texts = BTreeMap<String, String>;

/// Số ngôn ngữ tối đa của một chữ.
const LOCALES_MAX: usize = 20;

/// Mã ngôn ngữ ở dạng chuẩn; sai thì thêm lỗi vào `field`.
pub(crate) fn check_locale(
    raw: &str,
    field: &str,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let locale = canonical_locale(raw.trim());
    if locale.is_none() {
        problems.push(FieldError::new(
            field,
            "invalid",
            "must be a language code such as `vi` or `en-US`",
        ));
    }
    locale
}

/// Một dòng chữ thuần: ký tự điều khiển, xuống dòng và ký tự đảo chiều chữ đều không nhận.
pub(crate) fn is_plain_line(text: &str) -> bool {
    !text.chars().any(|c| c.is_control() || is_hidden_control(c))
}

/// Đoạn chữ thuần: như trên nhưng nhận xuống dòng.
fn is_plain_text(text: &str) -> bool {
    !text.chars().any(|c| (c.is_control() && c != '\n') || is_hidden_control(c))
}

/// Ký tự không hiện ra mà đổi cách đọc: ngắt dòng / đoạn Unicode, đảo chiều chữ, BOM. Không gồm ký tự nối của emoji.
pub(crate) fn is_hidden_control(c: char) -> bool {
    matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Kiểm và chuẩn hoá một chữ nhiều ngôn ngữ: bỏ bản rỗng, mỗi bản tối đa `max` ký tự.
pub(crate) fn check_texts(
    raw: &Texts,
    field: &str,
    max: usize,
    many_lines: bool,
    problems: &mut Vec<FieldError>,
) -> Texts {
    if raw.len() > LOCALES_MAX {
        problems.push(
            FieldError::new(field, "length", "must have at most {max} languages")
                .with_param("max", LOCALES_MAX),
        );
        return Texts::new();
    }
    let mut clean = Texts::new();
    for (locale, text) in raw {
        let at = format!("{field}.{locale}");
        let Some(locale) = check_locale(locale, &at, problems) else { continue };
        let text = text.trim().replace("\r\n", "\n");
        if text.is_empty() {
            continue;
        }
        if text.chars().count() > max {
            problems.push(
                FieldError::new(at, "length", "must be at most {max} characters long")
                    .with_param("max", max),
            );
        } else if !(if many_lines { is_plain_text(&text) } else { is_plain_line(&text) }) {
            problems.push(FieldError::new(
                at,
                "invalid",
                "must not contain control characters, line breaks or invisible characters",
            ));
        } else if clean.insert(locale, text).is_some() {
            // `en-us` và `en-US` là một ngôn ngữ.
            problems.push(FieldError::new(at, "duplicate", "lists the same language twice"));
        }
    }
    clean
}

/// Chữ ở `locale`, thiếu thì ở ngôn ngữ gốc của form.
pub(crate) fn text<'a>(texts: &'a Texts, locale: &str, default: &str) -> Option<&'a str> {
    texts.get(locale).or_else(|| texts.get(default)).map(String::as_str)
}

/// Ngôn ngữ form hiện ra khi website hỏi `asked`: đúng mã, hoặc phần ngôn ngữ chính của nó (`en-US` → `en`), không có thì
/// ngôn ngữ gốc. MỘT luật cho cả lúc hiện form và lúc nhận bài, nên chữ đồng ý lưu lại đúng là chữ đã hiện.
pub(crate) fn shown_locale(known: &BTreeSet<&str>, asked: Option<&str>, default: &str) -> String {
    let asked = asked.and_then(|raw| canonical_locale(raw.trim()));
    asked
        .and_then(|locale| {
            let primary = locale.split('-').next().unwrap_or_default().to_owned();
            [locale, primary].into_iter().find(|locale| known.contains(locale.as_str()))
        })
        .unwrap_or_else(|| default.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chon_ngon_ngu_dung_ma_roi_ngon_ngu_chinh_roi_goc() {
        let known: BTreeSet<&str> = ["vi", "en"].into();
        assert_eq!(shown_locale(&known, Some("en-US"), "vi"), "en");
        assert_eq!(shown_locale(&known, Some("VI"), "en"), "vi");
        assert_eq!(shown_locale(&known, Some("fr"), "vi"), "vi");
        assert_eq!(shown_locale(&known, Some("???"), "vi"), "vi");
        assert_eq!(shown_locale(&known, None, "en"), "en");
    }

    #[test]
    fn chu_sai_bao_theo_tung_ngon_ngu() {
        let raw: Texts = [
            ("vi", " Họ tên "),
            ("en-us", "Name\u{202e}"),
            ("??", "x"),
            ("en", ""),
            ("fr", "abcdefghijk"),
        ]
        .map(|(locale, text)| (locale.to_owned(), text.to_owned()))
        .into();
        let mut problems = Vec::new();
        let clean = check_texts(&raw, "label", 10, false, &mut problems);
        assert_eq!(clean, Texts::from([("vi".to_owned(), "Họ tên".to_owned())]));
        let found: Vec<&str> = problems.iter().map(|problem| problem.field.as_str()).collect();
        assert_eq!(found, ["label.??", "label.en-us", "label.fr"]);
    }
}
