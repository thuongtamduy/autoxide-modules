//! Event của việc ẩn vì lý do pháp lý. Không mang căn cứ, cơ quan, số văn bản, ghi chú: event đi tới webhook và nhật ký, mà các chữ đó có thể
//! nhắc tới người khiếu nại hay yêu cầu không công khai; đọc chúng ở sổ, cần quyền riêng.
//!
//! - Năm event về LỆNH mang chủ đề của lệnh ([`order_subject`]), không phải của thứ bị ẩn: ai xem được sản phẩm thì mở được trang hoạt động của
//!   nó (`resource.rs`), mà ai ra lệnh, ai gỡ, ai xoá chứng cứ thì chỉ người đọc được sổ mới được biết.
//! - Nơi cần biết chính sản phẩm / danh mục vừa đổi chỗ hiện (bộ quét nội dung tìm bản ghi theo chủ đề) nghe hai event `…_visibility_changed`: không
//!   người làm, không nói vì sao.

use std::collections::BTreeMap;

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use super::entity::Restriction;

pub(crate) fn events() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<ProductRestricted>(
            "A product was hidden from buyers for legal reasons; its address answers 451.",
        )
        .about_unit(),
        EventInfo::of::<ProductRestrictionLifted>(
            "A legal restriction of a product was lifted; buyers see it again unless another one is left.",
        )
        .about_unit(),
        EventInfo::of::<CategoryRestricted>(
            "A category was hidden from buyers for legal reasons; its address answers 451.",
        )
        .about_unit(),
        EventInfo::of::<CategoryRestrictionLifted>(
            "A legal restriction of a category was lifted; buyers see it again unless another one is left.",
        )
        .about_unit(),
        EventInfo::of::<RestrictionEvidenceErased>(
            "The evidence kept with a legal restriction was erased before its retention period ended.",
        )
        .about_unit(),
        EventInfo::of::<ProductVisibilityChanged>(
            "Where buyers can see a product was changed; read the product for its present state.",
        )
        .about_unit(),
        EventInfo::of::<CategoryVisibilityChanged>(
            "Where buyers can see a category was changed; read the category for its present state.",
        )
        .about_unit(),
    ]
}

/// Chủ đề của event về lệnh `id`. Loại này KHÔNG khai với core (`resource.rs`), nên không có trang hoạt động.
pub(crate) fn order_subject(id: Uuid) -> Option<String> {
    Some(format!("catalog.restriction:{id}"))
}

/// A legal restriction of a product or category, as events tell it. The legal basis, the reference and the notes are not in
/// events: read the restriction for them.
#[derive(Debug, Serialize, Schema)]
#[schema(as = CatalogRestrictionSnapshot)]
pub(crate) struct RestrictionSnapshot {
    /// Unit of the organization tree where it applies, with the units below.
    pub org_id: Uuid,
    /// It hides the product or category on every website, not only on those of that unit.
    pub everywhere: bool,
    pub restriction_id: Uuid,
    /// Id of the product or category.
    pub target_id: Uuid,
    /// `authority`, `complaint` or `self_found`.
    pub source: String,
    pub urgent: bool,
    pub reason: String,
    /// The slug of its page in each language when it was hidden; empty when buyers had not seen it. Purge cached pages there,
    /// and the lists that showed it.
    pub slugs: BTreeMap<String, String>,
    pub received_at: Timestamp,
    /// When the law wants it hidden.
    pub due_at: Timestamp,
    /// Whether it is hidden on every website after this event.
    pub hidden: bool,
}

impl RestrictionSnapshot {
    pub(crate) fn of(row: &Restriction, slugs: BTreeMap<String, String>, hidden: bool) -> Self {
        RestrictionSnapshot {
            org_id: row.org_id,
            everywhere: row.whole,
            restriction_id: row.id,
            target_id: row.target_id,
            source: row.source.clone(),
            urgent: row.urgent,
            reason: row.reason.clone(),
            slugs,
            received_at: row.received_at,
            due_at: row.due_at,
            hidden,
        }
    }
}

/// Payload of `catalog.product_restricted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProductRestricted(pub RestrictionSnapshot);

impl Event for ProductRestricted {
    const NAME: &'static str = "catalog.product_restricted";
}

/// Payload of `catalog.product_restriction_lifted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProductRestrictionLifted(pub RestrictionSnapshot);

impl Event for ProductRestrictionLifted {
    const NAME: &'static str = "catalog.product_restriction_lifted";
}

/// Payload of `catalog.category_restricted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CategoryRestricted(pub RestrictionSnapshot);

impl Event for CategoryRestricted {
    const NAME: &'static str = "catalog.category_restricted";
}

/// Payload of `catalog.category_restriction_lifted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CategoryRestrictionLifted(pub RestrictionSnapshot);

impl Event for CategoryRestrictionLifted {
    const NAME: &'static str = "catalog.category_restriction_lifted";
}

/// Payload of `catalog.restriction_evidence_erased`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RestrictionEvidenceErased {
    /// Unit of the organization tree where the restriction applied.
    pub org_id: Uuid,
    pub restriction_id: Uuid,
    /// `product` or `category`.
    pub target_kind: String,
    pub target_id: Uuid,
}

impl Event for RestrictionEvidenceErased {
    const NAME: &'static str = "catalog.restriction_evidence_erased";
}

/// Payload of `catalog.product_visibility_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ProductVisibilityChanged {
    /// Unit of the organization tree the product belongs to.
    pub org_id: Uuid,
    pub product_id: Uuid,
}

impl Event for ProductVisibilityChanged {
    const NAME: &'static str = "catalog.product_visibility_changed";
}

/// Payload of `catalog.category_visibility_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CategoryVisibilityChanged {
    /// Unit of the organization tree the category belongs to.
    pub org_id: Uuid,
    pub category_id: Uuid,
}

impl Event for CategoryVisibilityChanged {
    const NAME: &'static str = "catalog.category_visibility_changed";
}
