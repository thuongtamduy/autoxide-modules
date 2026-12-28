//! Kiểm bản dịch (tên / slug / mô tả) của term.

use std::collections::HashSet;

use autoxide_kernel::error::FieldError;

use crate::ai_label::AiLabel;
use crate::config::is_locale;
use crate::slug;
use crate::terms_model::{DESCRIPTION_MAX_LENGTH, NAME_MAX_LENGTH, TEXTS_MAX, TermText, TextInput};
use crate::text_check::reject_invisible;

/// Bản dịch đã kiểm.
#[derive(Clone)]
pub(crate) struct CheckedText {
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    /// Nhãn AI đang lưu của ngôn ngữ này (ngôn ngữ mới: `none`).
    pub label_before: AiLabel,
    /// Nhãn AI người gọi đặt; `None`: không gửi.
    pub label_asked: Option<AiLabel>,
}

/// Kiểm bản dịch của term mới: mỗi ngôn ngữ một lần, tên đúng độ dài, slug đúng dạng (không gửi thì làm từ tên).
pub(crate) fn check_texts(
    inputs: &[TextInput],
    problems: &mut Vec<FieldError>,
) -> Vec<CheckedText> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for input in inputs {
        let locale = input.locale.trim().to_owned();
        if !is_locale(&locale) {
            problems.push(FieldError::new(
                "translations.locale",
                "format",
                "must be a language code such as `vi` or `en-US`",
            ));
        } else if !seen.insert(locale.clone()) {
            problems.push(FieldError::new(
                "translations.locale",
                "duplicate",
                "lists the same language twice",
            ));
        }
        let name = check_name(&input.name, problems);
        let slug = match &input.slug {
            Some(given) => check_slug(given, problems),
            None => match slug::from_title(&name) {
                Some(made) => made,
                None => {
                    if !name.is_empty() {
                        problems.push(FieldError::new(
                            "translations.slug",
                            "required",
                            "is required when the name has no letter or digit",
                        ));
                    }
                    String::new()
                }
            },
        };
        let description = check_description(input.description.as_deref().unwrap_or(""), problems);
        let label_asked =
            AiLabel::check(input.ai_label.as_deref(), "translations.ai_label", problems);
        let label_before = AiLabel::None;
        out.push(CheckedText { locale, name, slug, description, label_before, label_asked });
    }
    out
}

/// Kiểm phần gửi lên khi sửa: ngôn ngữ mới cần tên (slug làm từ tên nếu thiếu); ngôn ngữ đã có thì trường vắng giữ nguyên.
/// Trả bản đã kiểm, cùng thứ tự với `inputs`.
pub(crate) fn check_partial(
    inputs: &[TextInput],
    existing: &[TermText],
    problems: &mut Vec<FieldError>,
) -> Vec<CheckedText> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for input in inputs {
        let locale = input.locale.trim().to_owned();
        if !is_locale(&locale) {
            problems.push(FieldError::new(
                "translations.locale",
                "format",
                "must be a language code such as `vi` or `en-US`",
            ));
        } else if !seen.insert(locale.clone()) {
            problems.push(FieldError::new(
                "translations.locale",
                "duplicate",
                "lists the same language twice",
            ));
        }
        let current = existing.iter().find(|text| text.locale == locale);
        let name = check_name(&input.name, problems);
        let slug = match (&input.slug, current) {
            (Some(given), _) => check_slug(given, problems),
            (None, Some(current)) => current.slug.clone(),
            (None, None) => slug::from_title(&name).unwrap_or_else(|| {
                if !name.is_empty() {
                    problems.push(FieldError::new(
                        "translations.slug",
                        "required",
                        "is required when the name has no letter or digit",
                    ));
                }
                String::new()
            }),
        };
        let description = match (&input.description, current) {
            (Some(given), _) => check_description(given, problems),
            (None, Some(current)) => current.description.clone(),
            (None, None) => String::new(),
        };
        let label_asked =
            AiLabel::check(input.ai_label.as_deref(), "translations.ai_label", problems);
        let label_before =
            current.map_or(AiLabel::None, |current| AiLabel::stored(&current.ai_label));
        out.push(CheckedText { locale, name, slug, description, label_before, label_asked });
    }
    out
}

fn check_name(name: &str, problems: &mut Vec<FieldError>) -> String {
    let name = name.trim();
    if !(1..=NAME_MAX_LENGTH).contains(&name.chars().count()) {
        problems.push(
            FieldError::new(
                "translations.name",
                "length",
                "must be 1 to {name_max_length} characters, not only spaces",
            )
            .with_param("name_max_length", NAME_MAX_LENGTH),
        );
    }
    reject_invisible("translations.name", name, false, problems);
    name.to_owned()
}

fn check_slug(slug: &str, problems: &mut Vec<FieldError>) -> String {
    if !slug::is_valid(slug) {
        problems.push(
            FieldError::new(
                "translations.slug",
                "format",
                "must be lower-case letters a-z and digits joined by single `-`, at most {slug_max_length} characters",
            )
            .with_param("slug_max_length", slug::MAX_LENGTH),
        );
    }
    slug.to_owned()
}

fn check_description(description: &str, problems: &mut Vec<FieldError>) -> String {
    let description = description.trim();
    if description.chars().count() > DESCRIPTION_MAX_LENGTH {
        problems.push(
            FieldError::new(
                "translations.description",
                "length",
                "must be at most {description_max_length} characters",
            )
            .with_param("description_max_length", DESCRIPTION_MAX_LENGTH),
        );
    }
    reject_invisible("translations.description", description, true, problems);
    description.to_owned()
}

/// Danh sách gửi lên (`field`) không quá [`TEXTS_MAX`] phần tử: chặn một request chèn hàng nghìn dòng trong một
/// transaction.
pub(crate) fn check_count(len: usize, field: &str, problems: &mut Vec<FieldError>) {
    if len > TEXTS_MAX {
        problems.push(
            FieldError::new(field, "length", "must have at most {texts_max} entries")
                .with_param("texts_max", TEXTS_MAX),
        );
    }
}
