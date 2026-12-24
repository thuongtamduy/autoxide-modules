//! Event của thuộc tính, cùng khuôn với `crate::events`.

use std::collections::BTreeMap;

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

/// An attribute of products, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct AttributeSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub code: String,
    /// `text`, `number`, `boolean`, `date`, `choice` or `choices`.
    pub kind: String,
    /// Name per language.
    pub names: BTreeMap<String, String>,
    /// Codes of its choices, in display order.
    pub choices: Vec<String>,
    pub filterable: bool,
    pub visible: bool,
    pub sort_order: i32,
}

/// The value of one attribute, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct AttributeValueSnapshot {
    pub attribute_id: Uuid,
    pub code: String,
    /// The value as the product API gives it; left out for the kind `text`, which can be long: read the product.
    pub value: Option<serde_json::Value>,
}

/// Values of attributes of one product or variant, as `catalog.attribute_values_changed` tells them.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct AttributeValuesSnapshot {
    /// Unit of the organization tree (website) of the product.
    pub org_id: Uuid,
    pub product_id: Uuid,
    /// The variant whose own values changed; absent: those of the product.
    pub variant_id: Option<Uuid>,
    /// Only the attributes that changed. One missing here has no value on this side of the change.
    pub values: Vec<AttributeValueSnapshot>,
}

/// Payload of `catalog.attribute_created`: `after` is the new attribute.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AttributeCreated(pub Change<AttributeSnapshot>);

impl Event for AttributeCreated {
    const NAME: &'static str = "catalog.attribute_created";
}

/// Payload of `catalog.attribute_updated`: the attribute `before` and `after` the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AttributeUpdated(pub Change<AttributeSnapshot>);

impl Event for AttributeUpdated {
    const NAME: &'static str = "catalog.attribute_updated";
}

/// Payload of `catalog.attribute_deleted`: `before` is the deleted attribute.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AttributeDeleted(pub Change<AttributeSnapshot>);

impl Event for AttributeDeleted {
    const NAME: &'static str = "catalog.attribute_deleted";
}

/// Payload of `catalog.attribute_values_changed`: the changed values `before` and `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AttributeValuesChanged(pub Change<AttributeValuesSnapshot>);

impl Event for AttributeValuesChanged {
    const NAME: &'static str = "catalog.attribute_values_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<AttributeCreated>("An attribute of products was created.").about_unit(),
        EventInfo::of::<AttributeUpdated>("An attribute of products was changed.").about_unit(),
        EventInfo::of::<AttributeDeleted>("An attribute of products was deleted.").about_unit(),
        EventInfo::of::<AttributeValuesChanged>(
            "Values of attributes of a product or variant were set, changed or removed.",
        )
        .about_unit(),
    ]
}
