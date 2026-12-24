//! Event của hàng số, cùng khuôn với `crate::events`. Không mang tên file hay ID file của module `files`.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

/// A version of a file sold, as events tell it: neither its name nor its file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct DigitalVersionSnapshot {
    pub id: Uuid,
    /// The same for every version of one file.
    pub item_id: Uuid,
    pub version: i32,
    /// New buyers get it.
    pub offered: bool,
    /// Nobody can download it any more.
    pub recalled: bool,
}

/// What buyers of a variant download, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct DigitalSnapshot {
    /// Unit of the organization tree (website) of the product.
    pub org_id: Uuid,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub max_downloads: Option<i32>,
    pub valid_days: Option<i32>,
    /// `bought_version` or `newer_versions`.
    pub updates: String,
    /// Those offered and those this change touched, in the order they were added.
    pub versions: Vec<DigitalVersionSnapshot>,
}

/// Payload of `catalog.digital_goods_changed`: the files and download terms of a variant, `before` and `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DigitalGoodsChanged(pub Change<DigitalSnapshot>);

impl Event for DigitalGoodsChanged {
    const NAME: &'static str = "catalog.digital_goods_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<DigitalGoodsChanged>(
            "The files of a digital product, or the terms for downloading them, were changed.",
        )
        .about_unit(),
    ]
}
