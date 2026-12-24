//! Event của banner (`banners.rs`): tạo, sửa, xoá, sắp lại. Ghi cùng transaction với lệnh ghi (`Outbox::record`).

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::banners::Banner;
use crate::placements::Placement;

pub(crate) const BANNER_CREATED: EventInfo =
    EventInfo::of::<BannerCreated>("A banner was added to a display placement.").about_unit();
pub(crate) const BANNER_UPDATED: EventInfo =
    EventInfo::of::<BannerUpdated>("A banner was changed.").about_unit();
pub(crate) const BANNER_DELETED: EventInfo =
    EventInfo::of::<BannerDeleted>("A banner was deleted.").about_unit();
pub(crate) const BANNERS_REORDERED: EventInfo = EventInfo::of::<BannersReordered>(
    "The banners of a display placement were put in a new order.",
)
.about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![BANNER_CREATED, BANNER_UPDATED, BANNER_DELETED, BANNERS_REORDERED]
}

/// A banner, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    /// Key of the placement.
    pub placement: String,
    pub locale: String,
    pub title: String,
    pub subtitle: String,
    pub link_url: String,
    pub image_file_id: Option<Uuid>,
    /// Image for small screens; `null`: the main one.
    pub mobile_image_file_id: Option<Uuid>,
    pub position: i32,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub enabled: bool,
    /// AI label: `none`, `ai_assisted` or `ai_generated`.
    pub ai_label: String,
}

/// Payload of `content.banner_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerCreated(pub Change<BannerSnapshot>);
impl Event for BannerCreated {
    const NAME: &'static str = "content.banner_created";
}

/// Payload of `content.banner_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerUpdated(pub Change<BannerSnapshot>);
impl Event for BannerUpdated {
    const NAME: &'static str = "content.banner_updated";
}

/// Payload of `content.banner_deleted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannerDeleted(pub Change<BannerSnapshot>);
impl Event for BannerDeleted {
    const NAME: &'static str = "content.banner_deleted";
}

/// Payload of `content.banners_reordered`: the banners of one language of a placement, in their order `before` and
/// `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct BannersReordered {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    /// Key of the placement.
    pub key: String,
    pub locale: String,
    pub before: Vec<Uuid>,
    pub after: Vec<Uuid>,
}
impl Event for BannersReordered {
    const NAME: &'static str = "content.banners_reordered";
}

pub(crate) fn subject(id: Uuid) -> Option<String> {
    Some(format!("content.banner:{id}"))
}

pub(crate) fn snapshot(placement: &Placement, banner: &Banner) -> BannerSnapshot {
    BannerSnapshot {
        org_id: placement.org_id,
        placement: placement.key.clone(),
        locale: banner.locale.clone(),
        title: banner.title.clone(),
        subtitle: banner.subtitle.clone(),
        link_url: banner.link_url.clone(),
        image_file_id: banner.image_file_id,
        mobile_image_file_id: banner.mobile_image_file_id,
        position: banner.position,
        starts_at: banner.starts_at,
        ends_at: banner.ends_at,
        enabled: banner.enabled,
        ai_label: banner.ai_label.clone(),
    }
}
