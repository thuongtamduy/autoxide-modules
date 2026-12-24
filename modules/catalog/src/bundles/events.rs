//! Event của combo, cùng khuôn với `crate::events`.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

/// A component of a bundle, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct ComponentSnapshot {
    /// The variant contained.
    pub variant_id: Uuid,
    /// How many of it one bundle has.
    pub quantity: i32,
}

/// What one variant of a bundle contains, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct BundleSnapshot {
    /// Unit of the organization tree (website) of the bundle.
    pub org_id: Uuid,
    /// The bundle.
    pub product_id: Uuid,
    /// The variant of the bundle.
    pub variant_id: Uuid,
    /// In display order.
    pub components: Vec<ComponentSnapshot>,
}

/// Payload of `catalog.bundle_components_changed`: what a variant of a bundle contains, `before` and `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BundleComponentsChanged(pub Change<BundleSnapshot>);

impl Event for BundleComponentsChanged {
    const NAME: &'static str = "catalog.bundle_components_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<BundleComponentsChanged>("The components of a bundle were changed.")
            .about_unit(),
    ]
}
