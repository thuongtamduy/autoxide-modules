//! Kiểm dữ liệu vào của mục (tiêu đề, slug, tóm tắt, thân bài) khi tạo và khi sửa: báo mọi lỗi một lần. Luật ghi ở
//! `service.rs`.

use autoxide_kernel::error::{Error, FieldError};

use crate::body::{self, CheckedBody};
use crate::config;
use crate::service::{EXCERPT_MAX_LENGTH, EntryChanges, NewEntry, TITLE_MAX_LENGTH};
use crate::slug;
use crate::text_check::reject_invisible;

/// Dữ liệu mục mới đã kiểm.
pub(crate) struct CheckedNew {
    pub(crate) locale: String,
    pub(crate) title: String,
    pub(crate) slug: String,
    pub(crate) excerpt: String,
    pub(crate) body: CheckedBody,
}

/// Thay đổi đã kiểm.
#[derive(Clone)]
pub(crate) struct CheckedChanges {
    pub(crate) title: Option<String>,
    pub(crate) slug: Option<String>,
    pub(crate) excerpt: Option<String>,
    pub(crate) body: Option<CheckedBody>,
}

impl CheckedChanges {
    /// Không trường nào đổi.
    pub(crate) fn is_empty(&self) -> bool {
        self.title.is_none() && self.slug.is_none() && self.excerpt.is_none() && self.body.is_none()
    }
}

/// Kiểm cả dữ liệu vào, báo mọi lỗi một lần.
pub(crate) fn check_new(input: &NewEntry, locales: &config::Locales) -> Result<CheckedNew, Error> {
    let mut problems = Vec::new();
    let locale = input.locale.as_deref().map_or(locales.default_locale(), str::trim).to_owned();
    if !config::is_locale(&locale) {
        problems.push(FieldError::new(
            "locale",
            "format",
            "must be a language code such as `vi` or `en-US`",
        ));
    }
    let title = check_title(&input.title, &mut problems);
    let slug = match &input.slug {
        Some(given) => check_slug(given, &mut problems),
        // Slug làm từ tiêu đề: tiêu đề không có chữ hay số nào thì phải gửi slug.
        None => match slug::from_title(&title) {
            Some(made) => made,
            None => {
                if !title.is_empty() {
                    problems.push(FieldError::new(
                        "slug",
                        "required",
                        "is required when the title has no letter or digit",
                    ));
                }
                String::new()
            }
        },
    };
    let excerpt = input.excerpt.as_deref().map(|excerpt| check_excerpt(excerpt, &mut problems));
    let body = match &input.body {
        Some(given) => body::check(given, &mut problems),
        None => Some(CheckedBody::empty()),
    };
    match body {
        Some(body) if problems.is_empty() => {
            Ok(CheckedNew { locale, title, slug, excerpt: excerpt.unwrap_or_default(), body })
        }
        // `body` là `None` thì `body::check` đã ghi lỗi vào `problems`.
        _ => Err(Error::validation(problems)),
    }
}

pub(crate) fn check_changes(changes: &EntryChanges) -> Result<CheckedChanges, Error> {
    let mut problems = Vec::new();
    let title = changes.title.as_deref().map(|title| check_title(title, &mut problems));
    let slug = changes.slug.as_deref().map(|slug| check_slug(slug, &mut problems));
    let excerpt = changes.excerpt.as_deref().map(|excerpt| check_excerpt(excerpt, &mut problems));
    // `body::check` trả `None` khi có lỗi (đã ghi vào `problems`), nên `and_then` không làm mất lỗi nào.
    let body = changes.body.as_ref().and_then(|given| body::check(given, &mut problems));
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    Ok(CheckedChanges { title, slug, excerpt, body })
}

fn check_title(title: &str, problems: &mut Vec<FieldError>) -> String {
    let title = title.trim();
    if !(1..=TITLE_MAX_LENGTH).contains(&title.chars().count()) {
        problems.push(
            FieldError::new(
                "title",
                "length",
                "must be 1 to {title_max_length} characters, not only spaces",
            )
            .with_param("title_max_length", TITLE_MAX_LENGTH),
        );
    }
    reject_invisible("title", title, false, problems);
    title.to_owned()
}

fn check_slug(slug: &str, problems: &mut Vec<FieldError>) -> String {
    if !slug::is_valid(slug) {
        problems.push(
            FieldError::new(
                "slug",
                "format",
                "must be lower-case letters a-z and digits joined by single `-`, at most {slug_max_length} characters",
            )
            .with_param("slug_max_length", slug::MAX_LENGTH),
        );
    }
    slug.to_owned()
}

fn check_excerpt(excerpt: &str, problems: &mut Vec<FieldError>) -> String {
    let excerpt = excerpt.trim();
    if excerpt.chars().count() > EXCERPT_MAX_LENGTH {
        problems.push(
            FieldError::new("excerpt", "length", "must be at most {excerpt_max_length} characters")
                .with_param("excerpt_max_length", EXCERPT_MAX_LENGTH),
        );
    }
    reject_invisible("excerpt", excerpt, true, problems);
    excerpt.to_owned()
}
