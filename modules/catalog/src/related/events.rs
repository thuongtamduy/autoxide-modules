//! Event của gợi ý mua kèm, cùng khuôn với `crate::events`.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

/// The products suggested next to a product, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct RelatedSnapshot {
    /// Unit of the organization tree (website) of the product.
    pub org_id: Uuid,
    pub product_id: Uuid,
    /// Ids of the products bought together with it, in display order.
    pub goes_with: Vec<Uuid>,
    /// Ids of the products that could replace it, in display order.
    pub similar: Vec<Uuid>,
}

/// Payload of `catalog.related_products_changed`: the suggestions `before` and `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RelatedProductsChanged(pub Change<RelatedSnapshot>);

impl Event for RelatedProductsChanged {
    const NAME: &'static str = "catalog.related_products_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<RelatedProductsChanged>(
            "The products suggested next to a product were changed.",
        )
        .about_unit(),
    ]
}
