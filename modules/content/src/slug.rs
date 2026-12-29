//! Slug: phần cuối của địa chỉ (`duong-den-da-lat`). Luật ký tự và cách tự sinh ở `modules_common::slug`; ở đây là các địa chỉ
//! cấp đầu mà trang không được chiếm.

use autoxide_kernel::error::{Error, ErrorKind, FieldError};
pub(crate) use modules_common::slug::{MAX_LENGTH, candidates, from_title, is_valid};

use crate::neighbours::{self, Taken};

/// Luật địa chỉ ở cấp đầu đường dẫn (`/<slug>`): website ghép tiền tố ngôn ngữ (`/en/…`) vào địa chỉ và đặt bài viết, chuyên
/// mục, thẻ dưới tiền tố của chúng (`addresses.rs`), nên trang không được chiếm các chỗ đó. Tiền tố xét của mọi website trong
/// khách.
#[derive(Debug, Clone)]
pub(crate) struct TopLevel {
    /// Mã ngôn ngữ đang bật (không phân biệt hoa thường: `en-us` = `en-US`).
    pub locales: Vec<String>,
    /// Bài viết cũng ở cấp đầu (có website không đặt tiền tố bài viết).
    pub posts: bool,
    /// Tiền tố đang dùng (`/bai-viet`, `/tin/bai`).
    pub prefixes: Vec<String>,
    /// Tiền tố của module khác trên các website (`neighbours.rs`).
    pub taken: Vec<Taken>,
}

impl TopLevel {
    fn at_top(&self, kind: &str, has_parent: bool) -> bool {
        match kind {
            "page" => !has_parent,
            _ => self.posts,
        }
    }

    /// Các slug bị cấm cho mục loại `kind`, để slug tự sinh tránh chúng; rỗng khi mục không ở cấp đầu.
    pub(crate) fn reserved(&self, kind: &str, has_parent: bool) -> Vec<String> {
        if !self.at_top(kind, has_parent) {
            return Vec::new();
        }
        let taken = self.taken.iter().map(|one| &one.prefix);
        let prefixes = self.prefixes.iter().chain(taken);
        let prefixes = prefixes.map(|prefix| prefix.trim_start_matches('/').to_owned());
        self.locales.iter().cloned().chain(prefixes).collect()
    }

    /// Mục loại `kind` được mang slug `slug`: không thì 422 `content.slug_is_locale` hay `content.path_is_prefix`.
    pub(crate) fn check(&self, kind: &str, has_parent: bool, slug: &str) -> Result<(), Error> {
        if !self.at_top(kind, has_parent) {
            return Ok(());
        }
        if is_locale_code(slug, &self.locales) {
            return Err(Error::new(
                ErrorKind::Validation,
                "content.slug_is_locale",
                "The slug `{slug}` is a language code of this website, which puts language codes at the start of its \
                 addresses; choose another slug.",
            )
            .with_param("slug", slug)
            .with_field(FieldError::new(
                "slug",
                "locale_code",
                "must not be a language code of the website",
            )));
        }
        self.check_paths([format!("/{slug}").as_str()])
    }

    /// Không địa chỉ nào trong `paths` (của trang) là một tiền tố hay nằm dưới nó: 422 `content.path_is_prefix`, hay
    /// `content.path_in_module` với tiền tố của module khác.
    pub(crate) fn check_paths<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), Error> {
        paths.into_iter().try_for_each(|path| check_path(&self.prefixes, &self.taken, path))
    }
}

/// `path` (của trang) không là một tiền tố và không nằm dưới tiền tố nào: `prefixes` của chính module (422 `content.path_is_prefix`),
/// `taken` của module khác (422 `content.path_in_module`).
pub(crate) fn check_path(prefixes: &[String], taken: &[Taken], path: &str) -> Result<(), Error> {
    let inside = prefixes.iter().find(|prefix| {
        path.strip_prefix(prefix.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    });
    match inside {
        Some(prefix) => Err(path_is_prefix(path, prefix)),
        None => neighbours::check_path(taken, path),
    }
}

fn path_is_prefix(path: &str, prefix: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "content.path_is_prefix",
        "The address `{path}` belongs to `{prefix}`, where a website of this tenant puts its posts, categories or tags; \
         choose another slug.",
    )
    .with_param("path", path)
    .with_param("prefix", prefix)
    .with_field(FieldError::new("slug", "prefix", "must not be an address prefix of the website"))
}

pub(crate) fn is_locale_code(slug: &str, locales: &[String]) -> bool {
    locales.iter().any(|locale| locale.eq_ignore_ascii_case(slug))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_trung_ma_ngon_ngu_chi_cam_o_cap_dau() {
        let locales = vec!["vi".to_owned(), "en-US".to_owned()];
        let prefixes = vec!["/bai-viet".to_owned(), "/tin/muc".to_owned()];
        let mut top = TopLevel { locales, posts: false, prefixes, taken: Vec::new() };
        for slug in ["vi", "en-us"] {
            let error = top.check("page", false, slug).unwrap_err();
            assert_eq!(error.code(), "content.slug_is_locale");
            assert!(top.check("page", true, slug).is_ok(), "trang con");
            assert!(top.check("post", false, slug).is_ok(), "bài có tiền tố");
        }
        assert_eq!(
            top.check("page", false, "bai-viet").unwrap_err().code(),
            "content.path_is_prefix"
        );
        assert!(top.check("page", true, "bai-viet").is_ok(), "/a/bai-viet là địa chỉ khác");
        assert!(top.check("page", false, "tin").is_ok(), "mới là một phần của tiền tố");
        for taken in ["/tin/muc", "/tin/muc/a", "/bai-viet/a"] {
            let error = top.check_paths(["/a", taken]).unwrap_err();
            assert_eq!(error.code(), "content.path_is_prefix", "{taken}");
        }
        assert!(top.check_paths(["/tin", "/tin/muc-a", "/bai-viet-2"]).is_ok());
        assert!(top.reserved("page", false).contains(&"bai-viet".to_owned()));
        assert!(top.check("page", false, "en").is_ok());
        assert!(top.check("page", false, "vi-2").is_ok());
        top.posts = true;
        assert!(top.check("post", false, "vi").is_err());
    }
}
