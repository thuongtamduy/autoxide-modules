//! Cách mục menu được vẽ ra: biểu tượng (`icon`), nổi bật (`highlight`), nhãn nhỏ (`badge`) có hạn bật / tắt. Chỉ là
//! DỮ LIỆU cho giao diện — module không vẽ gì. Giá trị lấy từ danh sách cố định (kiểm bằng danh sách cho phép) để
//! giao diện ánh xạ sang biểu tượng / màu của nó mà không phải đoán chuỗi lạ.
//!
//! Hạn của badge là thời gian UTC, tính ở endpoint công khai tại lúc đọc ([`Badge::is_active`]); dữ liệu quản trị
//! luôn trả nguyên cả badge và hạn để người sửa thấy.

use autoxide_kernel::error::FieldError;
use autoxide_kernel::time::Timestamp;

use crate::entity::Item;
use crate::features::{Feature, FeatureInput, check_feature};

pub(crate) const ICONS: &[&str] = &[
    "bag", "bolt", "book", "calendar", "cart", "category", "chat", "fire", "gift", "grid", "heart",
    "help", "home", "info", "mail", "map_pin", "news", "percent", "phone", "search", "shop",
    "sparkles", "star", "store", "tag", "truck", "user",
];
pub(crate) const HIGHLIGHTS: &[&str] = &["accent", "brand", "sale", "muted"];
pub(crate) const BADGE_TONES: &[&str] = &["sale", "brand", "new", "neutral"];
pub(crate) const BADGE_TEXT_MAX_LENGTH: usize = 40;

/// Nhãn nhỏ của một mục.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Badge {
    pub text: String,
    pub tone: String,
    /// Từ lúc này mới hiện (gồm); `None`: hiện ngay.
    pub from: Option<Timestamp>,
    /// Tới lúc này thì ẩn (không gồm); `None`: không hết hạn.
    pub until: Option<Timestamp>,
}

impl Badge {
    /// Đang trong thời hạn tại `now`: `from <= now < until`.
    pub(crate) fn is_active(&self, now: Timestamp) -> bool {
        self.from.is_none_or(|from| from <= now) && self.until.is_none_or(|until| now < until)
    }

    /// Lúc kế tiếp sau `now` mà badge bật hay tắt; `None`: không đổi nữa.
    pub(crate) fn next_change(&self, now: Timestamp) -> Option<Timestamp> {
        [self.from, self.until].into_iter().flatten().filter(|at| *at > now).min()
    }

    /// Badge của một dòng; thiếu chữ hay tông (dữ liệu hỏng) thì coi như không có.
    pub(crate) fn of(item: &Item) -> Option<Badge> {
        Some(Badge {
            text: item.badge_text.clone()?,
            tone: item.badge_tone.clone()?,
            from: item.badge_from,
            until: item.badge_until,
        })
    }
}

/// Một thay đổi của một trường tuỳ chọn: giữ, xoá, hay đặt giá trị mới.
#[derive(Debug, Clone, Default)]
pub(crate) enum Patch<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

impl<T> Patch<T> {
    /// Giá trị khi TẠO mục: giữ và xoá đều là không có.
    pub(crate) fn into_new(self) -> Option<T> {
        match self {
            Patch::Set(value) => Some(value),
            Patch::Keep | Patch::Clear => None,
        }
    }
}

/// Badge người dùng gửi, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct BadgeInput {
    pub text: String,
    pub tone: String,
    pub from: Option<Timestamp>,
    pub until: Option<Timestamp>,
}

/// Phần "cách vẽ" của dữ liệu vào, chưa kiểm. Lúc sửa: `icon` / `highlight` chuỗi rỗng là xoá; `clear_badge` xoá badge.
#[derive(Debug, Clone, Default)]
pub(crate) struct LookInput {
    pub icon: Option<String>,
    pub highlight: Option<String>,
    pub badge: Option<BadgeInput>,
    pub clear_badge: bool,
    pub feature: Option<FeatureInput>,
    pub clear_feature: bool,
}

/// Phần "cách vẽ" đã kiểm.
#[derive(Debug, Clone, Default)]
pub(crate) struct Look {
    pub icon: Patch<String>,
    pub highlight: Patch<String>,
    pub badge: Patch<Badge>,
    pub feature: Patch<Feature>,
}

impl Look {
    pub(crate) fn is_unchanged(&self) -> bool {
        matches!(
            (&self.icon, &self.highlight, &self.badge, &self.feature),
            (Patch::Keep, Patch::Keep, Patch::Keep, Patch::Keep)
        )
    }
}

/// Kiểm một trường chọn trong danh sách cố định; rỗng (sau khi cắt) là xoá.
fn check_choice(
    field: &'static str,
    value: Option<&str>,
    allowed: &[&str],
    problems: &mut Vec<FieldError>,
) -> Patch<String> {
    let Some(value) = value else {
        return Patch::Keep;
    };
    let value = value.trim();
    if value.is_empty() {
        return Patch::Clear;
    }
    if !allowed.contains(&value) {
        problems.push(
            FieldError::new(field, "choice", "must be one of: {allowed}, or empty to clear it")
                .with_param("allowed", allowed.join(", ")),
        );
        return Patch::Keep;
    }
    Patch::Set(value.to_owned())
}

pub(crate) fn check_look(input: &LookInput, problems: &mut Vec<FieldError>) -> Look {
    let icon = check_choice("icon", input.icon.as_deref(), ICONS, problems);
    let highlight = check_choice("highlight", input.highlight.as_deref(), HIGHLIGHTS, problems);
    let badge = match (&input.badge, input.clear_badge) {
        (Some(_), true) => {
            problems.push(FieldError::new(
                "badge",
                "exclusive",
                "cannot be given together with `remove_badge`",
            ));
            Patch::Keep
        }
        (None, true) => Patch::Clear,
        (None, false) => Patch::Keep,
        (Some(badge), false) => check_badge(badge, problems).map_or(Patch::Keep, Patch::Set),
    };
    let feature = match (&input.feature, input.clear_feature) {
        (Some(_), true) => {
            problems.push(FieldError::new(
                "feature",
                "exclusive",
                "cannot be given together with `remove_feature`",
            ));
            Patch::Keep
        }
        (None, true) => Patch::Clear,
        (None, false) => Patch::Keep,
        (Some(feature), false) => check_feature(feature, problems).map_or(Patch::Keep, Patch::Set),
    };
    Look { icon, highlight, badge, feature }
}

fn check_badge(input: &BadgeInput, problems: &mut Vec<FieldError>) -> Option<Badge> {
    let before = problems.len();
    let text = input.text.trim();
    if crate::rules::clean_text(text, BADGE_TEXT_MAX_LENGTH).is_none() {
        problems.push(
            FieldError::new(
                "badge.text",
                "length",
                "must be 1 to {badge_text_max_length} characters without control or invisible characters, not only spaces",
            )
            .with_param("badge_text_max_length", BADGE_TEXT_MAX_LENGTH),
        );
    }
    let tone = input.tone.trim();
    if !BADGE_TONES.contains(&tone) {
        problems.push(
            FieldError::new("badge.tone", "choice", "must be one of: {allowed}")
                .with_param("allowed", BADGE_TONES.join(", ")),
        );
    }
    if let (Some(from), Some(until)) = (input.from, input.until)
        && until <= from
    {
        problems.push(FieldError::new("badge.until", "range", "must be later than `badge.from`"));
    }
    (problems.len() == before).then(|| Badge {
        text: text.to_owned(),
        tone: tone.to_owned(),
        from: input.from,
        until: input.until,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i8) -> Timestamp {
        Timestamp::from_utc(2026, 1, 1, 0, 0, second).unwrap()
    }

    #[test]
    fn badge_chi_hien_trong_han() {
        let badge = |from, until| Badge { text: "-50%".into(), tone: "sale".into(), from, until };
        assert!(badge(None, None).is_active(at(10)));
        assert!(!badge(Some(at(20)), None).is_active(at(10)));
        // Biên: `from` gồm, `until` không gồm.
        assert!(badge(Some(at(10)), None).is_active(at(10)));
        assert!(badge(None, Some(at(20))).is_active(at(19)));
        assert!(!badge(None, Some(at(20))).is_active(at(20)));
        assert!(!badge(Some(at(5)), Some(at(10))).is_active(at(30)));
        // Mốc đổi kế tiếp: bật, rồi tắt, rồi hết.
        let both = badge(Some(at(10)), Some(at(20)));
        assert_eq!(both.next_change(at(5)), Some(at(10)));
        assert_eq!(both.next_change(at(10)), Some(at(20)));
        assert_eq!(both.next_change(at(20)), None);
        assert_eq!(badge(None, None).next_change(at(5)), None);
    }
}
