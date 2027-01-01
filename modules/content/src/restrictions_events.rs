//! Event của việc ẩn vì lý do pháp lý (`restrictions.rs`). Không mang căn cứ, số văn bản, ghi chú: event đi tới webhook và nhật
//! ký, mà các chữ đó có thể nhắc tới người khiếu nại hay yêu cầu không công khai; đọc chúng ở sổ, cần quyền riêng.
//!
//! - Ba event về LỆNH mang chủ đề của lệnh ([`order_subject`]), không phải của bài: ai xem được bài thì mở được trang hoạt động của nó
//!   (`resource.rs`), mà ai ra lệnh, ai gỡ, ai xoá bản gốc thì chỉ người đọc được sổ mới được biết.
//! - Nơi cần biết chính bài vừa đổi chỗ hiện (bộ quét nội dung tìm bản ghi theo chủ đề) nghe [`EntryVisibilityChanged`]: không người làm,
//!   không nói vì sao.

use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::restrictions::Restriction;

pub(crate) const ENTRY_RESTRICTED: EventInfo = EventInfo::of::<EntryRestricted>(
    "A post or page was hidden from readers for legal reasons; its address answers 451.",
)
.about_unit();
pub(crate) const ENTRY_RESTRICTION_LIFTED: EventInfo = EventInfo::of::<EntryRestrictionLifted>(
    "A legal restriction of a post or page was lifted; readers see it again unless another one is left.",
)
.about_unit();

pub(crate) const RESTRICTION_CONTENT_ERASED: EventInfo =
    EventInfo::of::<RestrictionContentErased>(
        "The original content kept with a legal restriction was erased before its retention period ended.",
    )
    .about_unit();

pub(crate) const ENTRY_VISIBILITY_CHANGED: EventInfo = EventInfo::of::<EntryVisibilityChanged>(
    "Whether readers can see a post or page may have changed; read it for its present state.",
)
.about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![
        ENTRY_RESTRICTED,
        ENTRY_RESTRICTION_LIFTED,
        RESTRICTION_CONTENT_ERASED,
        ENTRY_VISIBILITY_CHANGED,
    ]
}

/// Chủ đề của event về lệnh `id`. Loại này KHÔNG khai với core (`resource.rs`), nên không có trang hoạt động.
pub(crate) fn order_subject(id: Uuid) -> Option<String> {
    Some(format!("content.restriction:{id}"))
}

/// A legal restriction of an entry, as events tell it. The legal basis, the reference and the notes are not in events:
/// read the restriction for them.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RestrictionSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub restriction_id: Uuid,
    pub entry_id: Uuid,
    /// `post` or `page`.
    pub kind: String,
    pub locale: String,
    /// `authority`, `complaint` or `self_found`.
    pub source: String,
    pub urgent: bool,
    pub reason: String,
    /// The address readers used when it was hidden; `null` when it was not published. Purge cached pages there, and
    /// lists that showed the entry. A post's is `/<slug>`, under the website's own prefix for posts.
    pub published_path: Option<String>,
    pub received_at: Timestamp,
    /// When the law wants it hidden.
    pub due_at: Timestamp,
    /// Whether the entry is hidden after this event.
    pub entry_restricted: bool,
}

impl RestrictionSnapshot {
    pub(crate) fn of(restriction: &Restriction, entry_restricted: bool) -> Self {
        RestrictionSnapshot {
            org_id: restriction.org_id,
            restriction_id: restriction.id,
            entry_id: restriction.entry_id,
            kind: restriction.kind.clone(),
            locale: restriction.locale.clone(),
            source: restriction.source.clone(),
            urgent: restriction.urgent,
            reason: restriction.reason.clone(),
            published_path: restriction.published_path.clone(),
            received_at: restriction.received_at,
            due_at: restriction.due_at,
            entry_restricted,
        }
    }
}

/// Payload of `content.entry_restricted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryRestricted(pub RestrictionSnapshot);

impl Event for EntryRestricted {
    const NAME: &'static str = "content.entry_restricted";
}

/// Payload of `content.entry_restriction_lifted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryRestrictionLifted(pub RestrictionSnapshot);

impl Event for EntryRestrictionLifted {
    const NAME: &'static str = "content.entry_restriction_lifted";
}

/// Payload of `content.restriction_content_erased`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RestrictionContentErased {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub restriction_id: Uuid,
    pub entry_id: Uuid,
}

impl Event for RestrictionContentErased {
    const NAME: &'static str = "content.restriction_content_erased";
}

/// Payload of `content.entry_visibility_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryVisibilityChanged {
    /// Unit of the organization tree (website) the entry belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub entry_id: Uuid,
}

impl Event for EntryVisibilityChanged {
    const NAME: &'static str = "content.entry_visibility_changed";
}
