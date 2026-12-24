//! Event của giấy tờ. Không mang số giấy, ghi chú, tên file: ai cần thì đọc bằng quyền của mình.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Date;
use serde::Serialize;
use uuid::Uuid;

/// A document, as events tell it: neither its number nor its notes.
#[derive(Debug, Clone, PartialEq, Serialize, Schema)]
pub(crate) struct DocumentSnapshot {
    /// Unit of the organization tree it belongs to.
    pub org_id: Uuid,
    /// Code of its kind.
    pub kind: String,
    pub issued_on: Option<Date>,
    pub expires_on: Option<Date>,
    /// It covers every product of the unit and of the units below.
    pub whole_unit: bool,
    /// A person confirmed it.
    pub confirmed: bool,
    /// It stopped counting on this day.
    pub withdrawn_on: Option<Date>,
    /// How many products it is linked to.
    pub product_count: usize,
}

/// Payload of `catalog.document_created`: `after` is the new document.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentCreated(pub Change<DocumentSnapshot>);

impl Event for DocumentCreated {
    const NAME: &'static str = "catalog.document_created";
}

/// Payload of `catalog.document_updated`: the document `before` and `after` it was changed, confirmed or withdrawn.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentUpdated(pub Change<DocumentSnapshot>);

impl Event for DocumentUpdated {
    const NAME: &'static str = "catalog.document_updated";
}

/// Payload of `catalog.document_deleted`: `before` is the deleted document, which nobody had confirmed.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentDeleted(pub Change<DocumentSnapshot>);

impl Event for DocumentDeleted {
    const NAME: &'static str = "catalog.document_deleted";
}

pub(crate) fn all() -> [EventInfo; 3] {
    [
        EventInfo::of::<DocumentCreated>("A document of products or of the business was added.")
            .about_unit(),
        EventInfo::of::<DocumentUpdated>("A document was changed, confirmed or withdrawn.")
            .about_unit(),
        EventInfo::of::<DocumentDeleted>("A document nobody had confirmed was deleted.")
            .about_unit(),
    ]
}
