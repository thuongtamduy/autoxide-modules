//! Event module phát, dạng chung `{"before": …, "after": …}`. Module `audit` ghi lại, `webhooks` gửi đi. Event ghi
//! CÙNG transaction với thay đổi nó kể.

use autoxide_kernel::event::{Change, Delivered, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;

pub(crate) const ENTRY_CREATED: EventInfo =
    EventInfo::of::<EntryCreated>("A post or page was created.").about_unit();
pub(crate) const ENTRY_UPDATED: EventInfo =
    EventInfo::of::<EntryUpdated>("A post or page was changed.").about_unit();
pub(crate) const ENTRY_DELETED: EventInfo =
    EventInfo::of::<EntryDeleted>("A post or page was deleted.").about_unit();

pub(crate) const REVISION_DELETED: EventInfo = EventInfo::of::<RevisionDeleted>(
    "A saved version (revision) of a post or page was deleted by hand. Old versions removed to keep the newest, or \
     together with their entry, send no event of their own.",
).about_unit();

/// A post or page, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntrySnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: uuid::Uuid,
    pub kind: String,
    pub locale: String,
    pub title: String,
    pub slug: String,
    /// Parent page; `null` at the top (always `null` for posts).
    pub parent_id: Option<uuid::Uuid>,
    /// Address of the draft: slugs of the parent pages, then its own (`/about/team`).
    pub path: String,
    pub excerpt: String,
    /// Words in the body. The body itself is not in events (it can be large); read the entry for it.
    pub word_count: i32,
    /// Fingerprint of the body (16 hex digits): changes when the body changes.
    pub body_fingerprint: String,
    /// `draft`, `published` or `archived`.
    pub status: String,
    /// Whether the draft has changes readers do not see yet (only while published).
    pub has_unpublished_changes: bool,
    /// Translation group: the entries with the same content in other languages share it.
    pub translation_group_id: uuid::Uuid,
}

/// Payload of `content.entry_created`: `after` is the new entry.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryCreated(pub Change<EntrySnapshot>);

impl Event for EntryCreated {
    const NAME: &'static str = "content.entry_created";
}

/// Payload of `content.entry_updated`: the entry `before` and `after` the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryUpdated(pub Change<EntrySnapshot>);

impl Event for EntryUpdated {
    const NAME: &'static str = "content.entry_updated";
}

/// Payload of `content.entry_deleted`: `before` is the deleted entry.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryDeleted(pub Change<EntrySnapshot>);

impl Event for EntryDeleted {
    const NAME: &'static str = "content.entry_deleted";
}

/// A saved version of a post or page, as events tell it. Without its title, slug or text: a version is often deleted
/// because that content must not be kept, and events are.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RevisionSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: uuid::Uuid,
    pub id: uuid::Uuid,
    pub entry_id: uuid::Uuid,
    /// Why it was saved: `created`, `published`, `unpublished`, `archived`, `restored`, `manual` or `auto`.
    pub reason: String,
    pub created_at: Timestamp,
}

/// Payload of `content.revision_deleted`: `before` is the deleted version.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RevisionDeleted(pub Change<RevisionSnapshot>);

impl Event for RevisionDeleted {
    const NAME: &'static str = "content.revision_deleted";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![ENTRY_CREATED, ENTRY_UPDATED, ENTRY_DELETED, REVISION_DELETED]
}

/// Subject của event về mục `id`: `<loại>:<id>`.
pub(crate) fn subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("content.entry:{id}"))
}

/// Id trong subject `<prefix><id>` của event `event`; subject dạng khác: `None`.
pub(crate) fn subject_id(event: &Delivered, prefix: &str) -> Option<uuid::Uuid> {
    uuid::Uuid::try_parse(event.subject.as_deref()?.strip_prefix(prefix)?).ok()
}

/// Phần audit giữ về một mục.
pub(crate) fn snapshot(entry: &crate::entity::Entry) -> EntrySnapshot {
    EntrySnapshot {
        org_id: entry.org_id,
        kind: entry.kind.clone(),
        locale: entry.locale.clone(),
        title: entry.title.clone(),
        slug: entry.slug.clone(),
        parent_id: entry.parent_id,
        path: entry.path.clone(),
        excerpt: entry.excerpt.clone(),
        word_count: entry.word_count,
        body_fingerprint: crate::body::fingerprint(&entry.body),
        status: entry.status.clone(),
        has_unpublished_changes: entry.has_unpublished_changes,
        translation_group_id: entry.translation_group_id,
    }
}
