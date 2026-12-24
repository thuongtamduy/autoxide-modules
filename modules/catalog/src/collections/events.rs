//! Event của bộ sưu tập, cùng khuôn với `crate::events`.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::events::NameSnapshot;

/// A collection of products, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct CollectionSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub names: Vec<NameSnapshot>,
    pub visible: bool,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub sort_order: i32,
    /// `true`: its products are found by conditions; `false`: they are chosen by hand.
    pub by_rules: bool,
    /// How many products were chosen by hand.
    pub product_count: usize,
}

/// Payload of `catalog.collection_created`: `after` is the new collection.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CollectionCreated(pub Change<CollectionSnapshot>);

impl Event for CollectionCreated {
    const NAME: &'static str = "catalog.collection_created";
}

/// Payload of `catalog.collection_updated`: the collection `before` and `after` the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CollectionUpdated(pub Change<CollectionSnapshot>);

impl Event for CollectionUpdated {
    const NAME: &'static str = "catalog.collection_updated";
}

/// Payload of `catalog.collection_deleted`: `before` is the deleted collection.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CollectionDeleted(pub Change<CollectionSnapshot>);

impl Event for CollectionDeleted {
    const NAME: &'static str = "catalog.collection_deleted";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<CollectionCreated>("A collection of products was created.").about_unit(),
        EventInfo::of::<CollectionUpdated>(
            "A collection of products was changed, or the products in it.",
        )
        .about_unit(),
        EventInfo::of::<CollectionDeleted>("A collection of products was deleted.").about_unit(),
    ]
}
