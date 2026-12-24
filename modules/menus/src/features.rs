//! Ô nổi bật (`feature`) trong panel xổ xuống của một mục: tiêu đề, tóm tắt, link, ảnh. Chỉ là DỮ LIỆU cho giao diện.
//!
//! Lưu thành bốn cột `feature_*` của `menus_item` (m0003): mỗi mục tối đa một ô, nên không cần bảng riêng. Ảnh chỉ là
//! ID file của core (không foreign key, không gọi bảng của core); endpoint công khai đổi nó thành địa chỉ (`public.rs`).
//! Link kiểm bằng ĐÚNG bộ kiểm của mục menu (`link.rs`); chữ kiểm bằng hàm chung `rules::clean_text`, nên cũng từ chối
//! ký tự điều khiển / định dạng / vô hình của Unicode.

use autoxide_kernel::error::FieldError;
use uuid::Uuid;

use crate::entity::Item;
use crate::link;
use crate::rules::clean_text;

pub(crate) const TITLE_MAX_LENGTH: usize = 100;
pub(crate) const SUMMARY_MAX_LENGTH: usize = 300;

/// Ô nổi bật đã kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Feature {
    pub title: String,
    pub summary: Option<String>,
    pub url: Option<String>,
    /// ID file của core.
    pub image_file_id: Option<Uuid>,
}

impl Feature {
    /// Ô của một dòng; thiếu tiêu đề (dữ liệu hỏng hay chưa đặt) thì coi như không có.
    pub(crate) fn of(item: &Item) -> Option<Feature> {
        Some(Feature {
            title: item.feature_title.clone()?,
            summary: item.feature_summary.clone(),
            url: item.feature_url.clone(),
            image_file_id: item.feature_file_id,
        })
    }

    /// Kiểm lại khi đọc ra website: dữ liệu vào bằng đường khác thì chữ lạ / link xấu cũng không ra được. Ô hỏng
    /// (tiêu đề, tóm tắt hay link không qua kiểm) bị bỏ cả ô, không trả nửa chừng.
    pub(crate) fn publishable(self) -> Option<Feature> {
        let title = clean_text(&self.title, TITLE_MAX_LENGTH)?;
        let summary = match &self.summary {
            Some(text) => Some(clean_text(text, SUMMARY_MAX_LENGTH)?),
            None => None,
        };
        let url = match &self.url {
            Some(url) => Some(link::check(url).ok()?),
            None => None,
        };
        Some(Feature { title, summary, url, image_file_id: self.image_file_id })
    }
}

/// Ô người dùng gửi, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct FeatureInput {
    pub title: String,
    pub summary: Option<String>,
    pub url: Option<String>,
    pub image_file_id: Option<Uuid>,
}

/// Kiểm ô nổi bật; lỗi báo ở `feature.<trường>`. `summary` / `url` rỗng (sau khi cắt) là không có.
pub(crate) fn check_feature(
    input: &FeatureInput,
    problems: &mut Vec<FieldError>,
) -> Option<Feature> {
    let before = problems.len();
    let title = clean_text(&input.title, TITLE_MAX_LENGTH);
    if title.is_none() {
        problems.push(
            FieldError::new(
                "feature.title",
                "length",
                "must be 1 to {feature_title_max_length} characters without control or invisible characters, not only spaces",
            )
            .with_param("feature_title_max_length", TITLE_MAX_LENGTH),
        );
    }
    let summary = non_empty(input.summary.as_deref()).and_then(|text| {
        let cleaned = clean_text(text, SUMMARY_MAX_LENGTH);
        if cleaned.is_none() {
            problems.push(
                FieldError::new(
                    "feature.summary",
                    "length",
                    "must be at most {feature_summary_max_length} characters without control or invisible characters",
                )
                .with_param("feature_summary_max_length", SUMMARY_MAX_LENGTH),
            );
        }
        cleaned
    });
    let url = non_empty(input.url.as_deref()).and_then(|raw| match link::check(raw) {
        Ok(url) => Some(url),
        Err(reason) => {
            problems.push(if reason == "length" {
                FieldError::new("feature.url", "length", "must be 1 to {url_max_length} characters")
                    .with_param("url_max_length", link::URL_MAX_LENGTH)
            } else {
                FieldError::new(
                    "feature.url",
                    "link",
                    "must be an `http://`, `https://`, `mailto:` or `tel:` address, or a path on the site starting with a single `/`",
                )
            });
            None
        }
    });
    if problems.len() != before {
        return None;
    }
    Some(Feature { title: title?, summary, url, image_file_id: input.image_file_id })
}

fn non_empty(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(title: &str, summary: Option<&str>, url: Option<&str>) -> FeatureInput {
        FeatureInput {
            title: title.into(),
            summary: summary.map(Into::into),
            url: url.map(Into::into),
            image_file_id: None,
        }
    }

    #[test]
    fn nhan_o_hop_le_va_cat_khoang_trang() {
        let mut problems = Vec::new();
        let feature = check_feature(
            &input(" Bộ sưu tập mới ", Some(" Giảm 30% "), Some(" /bo-suu-tap ")),
            &mut problems,
        );
        assert!(problems.is_empty());
        let feature = feature.unwrap();
        assert_eq!(feature.title, "Bộ sưu tập mới");
        assert_eq!(feature.summary.as_deref(), Some("Giảm 30%"));
        assert_eq!(feature.url.as_deref(), Some("/bo-suu-tap"));
        // Tóm tắt / link rỗng là không có.
        let feature = check_feature(&input("A", Some("  "), Some("")), &mut problems).unwrap();
        assert_eq!((feature.summary, feature.url), (None, None));
    }

    #[test]
    fn bao_moi_loi_mot_lan() {
        let mut problems = Vec::new();
        let long = "x".repeat(SUMMARY_MAX_LENGTH + 1);
        assert!(
            check_feature(
                &input("\u{202E}x", Some(&long), Some("javascript:alert(1)")),
                &mut problems
            )
            .is_none()
        );
        let fields: Vec<_> = problems.iter().map(|p| (p.field.as_str(), p.code.as_str())).collect();
        assert_eq!(
            fields,
            [("feature.title", "length"), ("feature.summary", "length"), ("feature.url", "link")]
        );
    }

    #[test]
    fn publishable_bo_o_hong() {
        let feature = |title: &str, summary: Option<&str>, url: Option<&str>| Feature {
            title: title.into(),
            summary: summary.map(Into::into),
            url: url.map(Into::into),
            image_file_id: None,
        };
        assert!(feature("A", Some("b"), Some("/c")).publishable().is_some());
        assert!(feature("A\u{202E}", None, None).publishable().is_none());
        assert!(feature("A", Some("b\u{200B}"), None).publishable().is_none());
        assert!(feature("A", None, Some("javascript:alert(1)")).publishable().is_none());
    }
}
