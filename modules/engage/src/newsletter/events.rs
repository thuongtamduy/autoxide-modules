//! Event của phần bản tin, ghi cùng transaction với thay đổi. Chỉ mang ID: event đi vào nhật ký `audit` và webhook, nên không
//! có email, tên, hay chữ đồng ý.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

use super::entity::List;

/// A newsletter list, as events tell it.
#[derive(Debug, Clone, Serialize, Schema)]
pub(crate) struct ListSnapshot {
    pub org_id: Uuid,
    pub key: String,
    pub locale: String,
    pub public: bool,
    /// Grows each time the consent text of the list changes.
    pub consent_version: i32,
}

impl From<&List> for ListSnapshot {
    fn from(list: &List) -> Self {
        ListSnapshot {
            org_id: list.org_id,
            key: list.key.clone(),
            locale: list.locale.clone(),
            public: list.public,
            consent_version: list.consent_version,
        }
    }
}

/// Payload of `engage.newsletter_list_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ListCreated(pub Change<ListSnapshot>);

impl Event for ListCreated {
    const NAME: &'static str = "engage.newsletter_list_created";
}

/// Payload of `engage.newsletter_list_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ListUpdated(pub Change<ListSnapshot>);

impl Event for ListUpdated {
    const NAME: &'static str = "engage.newsletter_list_updated";
}

/// Payload of `engage.newsletter_list_deleted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ListDeleted(pub Change<ListSnapshot>);

impl Event for ListDeleted {
    const NAME: &'static str = "engage.newsletter_list_deleted";
}

/// Payload of `engage.newsletter_subscribed`: a person confirmed a subscription.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Subscribed {
    pub org_id: Uuid,
    pub list_id: Uuid,
    pub subscriber_id: Uuid,
}

impl Event for Subscribed {
    const NAME: &'static str = "engage.newsletter_subscribed";
}

/// Payload of `engage.newsletter_unsubscribed`: a person left a list.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Unsubscribed {
    pub org_id: Uuid,
    pub list_id: Uuid,
    pub subscriber_id: Uuid,
    /// How: `one_click`, `preferences`, `email`, `phone`, `other`, or `voided` (the consent stopped counting: a legal
    /// representative was recorded or changed, or the account was locked out).
    pub channel: String,
}

impl Event for Unsubscribed {
    const NAME: &'static str = "engage.newsletter_unsubscribed";
}

/// Payload of `engage.newsletter_imported`: staff added subscribers who had agreed elsewhere.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Imported {
    pub org_id: Uuid,
    pub list_id: Uuid,
    pub added: usize,
}

impl Event for Imported {
    const NAME: &'static str = "engage.newsletter_imported";
}

/// Payload of `engage.newsletter_blocked`: an address entered the do-not-send list.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AddressBlocked {
    pub org_id: Uuid,
    pub blocked_id: Uuid,
    /// `manual`, `refused_all`, `hard_bounce` or `complaint`.
    pub reason: String,
}

impl Event for AddressBlocked {
    const NAME: &'static str = "engage.newsletter_blocked";
}

/// Payload of `engage.newsletter_unblocked`: an address left the do-not-send list.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AddressUnblocked {
    pub org_id: Uuid,
    pub blocked_id: Uuid,
}

impl Event for AddressUnblocked {
    const NAME: &'static str = "engage.newsletter_unblocked";
}

/// Payload of `engage.newsletter_erased`: what was kept about a subscriber was deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct Erased {
    pub org_id: Uuid,
    pub subscriber_id: Uuid,
}

impl Event for Erased {
    const NAME: &'static str = "engage.newsletter_erased";
}

/// Payload of `engage.newsletter_campaign_changed`: a campaign was written, or moved to another state.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CampaignChanged {
    pub org_id: Uuid,
    pub campaign_id: Uuid,
    pub list_id: Uuid,
    /// The state after the change: `draft`, `scheduled`, `sending`, `paused`, `done`, `canceled` or `failed`.
    pub status: String,
}

impl Event for CampaignChanged {
    const NAME: &'static str = "engage.newsletter_campaign_changed";
}

/// Payload of `engage.newsletter_campaign_deleted`: a campaign that was never sent was deleted.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct CampaignDeleted {
    pub org_id: Uuid,
    pub campaign_id: Uuid,
    pub list_id: Uuid,
}

impl Event for CampaignDeleted {
    const NAME: &'static str = "engage.newsletter_campaign_deleted";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<ListCreated>("A newsletter list was created.").about_unit(),
        EventInfo::of::<ListUpdated>("A newsletter list was changed.").about_unit(),
        EventInfo::of::<ListDeleted>("A newsletter list was deleted.").about_unit(),
        EventInfo::of::<Subscribed>("A person confirmed a newsletter subscription.").about_unit(),
        EventInfo::of::<Unsubscribed>("A person left a newsletter list.").about_unit(),
        EventInfo::of::<Imported>("Subscribers were imported into a newsletter list.").about_unit(),
        EventInfo::of::<AddressBlocked>("An address was added to the do-not-send list.")
            .about_unit(),
        EventInfo::of::<AddressUnblocked>("An address was removed from the do-not-send list.")
            .about_unit(),
        EventInfo::of::<Erased>("The data of a newsletter subscriber was deleted.").about_unit(),
        EventInfo::of::<CampaignChanged>("A newsletter campaign was written or changed state.")
            .about_unit(),
        EventInfo::of::<CampaignDeleted>("A newsletter campaign was deleted.").about_unit(),
    ]
}

pub(crate) fn list_subject(id: Uuid) -> Option<String> {
    Some(format!("engage.newsletter_list:{id}"))
}

pub(crate) fn campaign_subject(id: Uuid) -> Option<String> {
    Some(format!("engage.newsletter_campaign:{id}"))
}

pub(crate) fn subscriber_subject(id: Uuid) -> Option<String> {
    Some(format!("engage.newsletter_subscriber:{id}"))
}

pub(crate) fn blocked_subject(id: Uuid) -> Option<String> {
    Some(format!("engage.newsletter_blocked:{id}"))
}
