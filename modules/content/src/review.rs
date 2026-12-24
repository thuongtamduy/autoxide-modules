//! Gửi duyệt: tác giả (người hay agent chỉ có `content.write_own`) gửi bản nháp cho người có `content.publish` duyệt
//! và đăng. Yêu cầu nằm trên dòng `content_entry_ai` (`ai_label.rs`); đăng (`publish.rs`) là duyệt — lúc đó bản đã
//! đăng mang `ai_reviewed` và yêu cầu xong.
//!
//! - Gửi: ai sửa được mục là gửi được (kể cả `content.write_own` với mục của mình). Gửi lại khi đang chờ: không đổi gì.
//!   Mục đang đăng mà bản nháp không có gì mới: 409 `content.nothing_to_review`.
//! - Rút: ai sửa được mục là rút được; một NGƯỜI có `content.publish` cũng được (từ chối duyệt). Không chờ: 409
//!   `content.review_not_requested`. Chỉ một người đăng mới làm yêu cầu xong (agent đăng mục không `ai_generated`
//!   thì yêu cầu vẫn chờ).
//! - Event `content.entry_review_requested` / `content.entry_review_canceled` ghi cùng transaction: module thông báo của
//!   core hay webhook báo người duyệt.
//!
//! Khoá dòng mục trước (như mọi đường ghi của `ai_label.rs`): gửi / rút / đăng cùng mục chạy lần lượt.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel, AiState, EntryAi};
use crate::entity::{Entry, EntryListing};
use crate::permissions::{CONTENT_PUBLISH, CONTENT_READ};
use crate::publish::PUBLISHED;
use crate::service::{EntryService, not_found};

/// Một mục đang chờ duyệt, cho danh sách của người duyệt.
#[derive(Debug, Clone)]
pub(crate) struct ReviewItem {
    pub row: EntryAi,
    /// Mục (không có thân bài); `None` khi mục vừa bị xoá giữa hai câu đọc.
    pub entry: Option<EntryListing>,
}

impl EntryService {
    /// Gửi bản nháp của mục `id` cho người duyệt.
    pub(crate) async fn request_review(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<AiState, Error> {
        let transaction = tenant.db().begin_write().await?;
        let entry = lock_entry(&transaction, id).await?;
        ai_label::require_write(&transaction, principal, &entry).await?;
        if entry.status == PUBLISHED && !entry.has_unpublished_changes {
            return Err(nothing_to_review(id));
        }
        let row = ai_label::find(&transaction, id).await?;
        if row.as_ref().is_some_and(|row| row.review_pending) {
            transaction.rollback().await?;
            return Ok(AiState::of(&entry, row.as_ref()));
        }
        let now = Timestamp::now();
        let by = Some(principal.user_id());
        match &row {
            Some(_) => {
                transaction
                    .update::<EntryAi>()
                    .set(EntryAi::REVIEW_PENDING, true)
                    .set(EntryAi::REVIEW_REQUESTED_AT, Some(now))
                    .set(EntryAi::REVIEW_REQUESTED_BY, by)
                    .set(EntryAi::UPDATED_AT, now)
                    .filter(EntryAi::ENTRY_ID.eq(id))
                    .exec()
                    .await?;
            }
            None => {
                // Mục tạo trước m0012: chưa có dòng nhãn.
                transaction
                    .insert(EntryAi {
                        entry_id: id,
                        tenant_id: entry.tenant_id,
                        org_id: entry.org_id,
                        label: AiLabel::None.as_str().to_owned(),
                        creator_kind: "unknown".to_owned(),
                        creator_key_id: None,
                        review_pending: true,
                        review_requested_at: Some(now),
                        review_requested_by: by,
                        updated_at: now,
                    })
                    .exec()
                    .await?;
            }
        }
        let after = ai_label::find(&transaction, id).await?;
        let label = after.as_ref().map_or(AiLabel::None, EntryAi::label);
        let event = EntryReviewRequested(Change::updated(
            snapshot(&entry, label, false),
            snapshot(&entry, label, true),
        ));
        self.outbox()
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                crate::events::subject(id),
                &event,
            )
            .await?;
        crate::notice::review_requested(&transaction, tenant, now).await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %id, "content review requested");
        Ok(AiState::of(&entry, after.as_ref()))
    }

    /// Rút (hay từ chối) yêu cầu duyệt đang chờ của mục `id`.
    pub(crate) async fn cancel_review(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<AiState, Error> {
        let transaction = tenant.db().begin_write().await?;
        let entry = lock_entry(&transaction, id).await?;
        // Từ chối duyệt: một người có `content.publish`. Còn lại (kể cả agent có `content.publish`): chỉ rút yêu cầu
        // của mục mình sửa được.
        let publisher = if ai_label::is_person(principal) {
            let target = crate::scope::target(entry.org_id);
            match principal.require_write_at(&transaction, &CONTENT_PUBLISH, target).await {
                Ok(()) => true,
                // Không có `content.publish` ở đây: xét như người viết. Lỗi khác (cần xác nhận lại, nút đang khoá) phải
                // tới người gọi, không thì họ chỉ thấy "thiếu quyền" mà không biết làm gì.
                Err(error) if crate::scope::is_scope_error(&error) => false,
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        if !publisher {
            ai_label::require_write(&transaction, principal, &entry).await?;
        }
        let row = ai_label::find(&transaction, id).await?;
        let Some(row) = row.filter(|row| row.review_pending) else {
            return Err(review_not_requested(id));
        };
        transaction
            .update::<EntryAi>()
            .set(EntryAi::REVIEW_PENDING, false)
            .set(EntryAi::REVIEW_REQUESTED_AT, None)
            .set(EntryAi::REVIEW_REQUESTED_BY, None)
            .set(EntryAi::UPDATED_AT, Timestamp::now())
            .filter(EntryAi::ENTRY_ID.eq(id))
            .exec()
            .await?;
        let label = row.label();
        let event = EntryReviewCanceled(Change::updated(
            snapshot(&entry, label, true),
            snapshot(&entry, label, false),
        ));
        self.outbox()
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                crate::events::subject(id),
                &event,
            )
            .await?;
        let after = ai_label::find(&transaction, id).await?;
        transaction.commit().await?;
        Ok(AiState::of(&entry, after.as_ref()))
    }

    /// Các mục đang chờ duyệt, theo id mục (keyset, index `content_entry_ai_review_idx`), kèm tiêu đề / loại của mục
    /// (một câu nữa cho cả trang).
    pub(crate) async fn list_reviews(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ReviewItem>, Error> {
        // Phạm vi `content.read` (nút của mục, chép vào dòng nhãn): index `(tenant_id, org_id, review_pending,
        // entry_id)`.
        let no_owner: Option<autoxide_kernel::db::Col<EntryAi, Uuid>> = None;
        let scope = principal.scope(&CONTENT_READ, EntryAi::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        let rows = read
            .find::<EntryAi>()
            .filter(scope)
            .filter(EntryAi::REVIEW_PENDING.eq(true))
            .page_keyed(EntryAi::ENTRY_ID, |row| row.entry_id, page)
            .await?;
        let ids: Vec<Uuid> = rows.data.iter().map(|row| row.entry_id).collect();
        let mut entries: HashMap<Uuid, EntryListing> = if ids.is_empty() {
            HashMap::new()
        } else {
            read.find::<EntryListing>()
                .filter(EntryListing::ID.is_in(ids))
                .all()
                .await?
                .into_iter()
                .map(|entry| (entry.id, entry))
                .collect()
        };
        Ok(rows.map(|row| {
            let entry = entries.remove(&row.entry_id);
            ReviewItem { row, entry }
        }))
    }
}

async fn lock_entry(transaction: &TenantTx, id: Uuid) -> Result<Entry, Error> {
    transaction
        .find::<Entry>()
        .filter(Entry::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| not_found(id))
}

fn nothing_to_review(id: Uuid) -> Error {
    Error::conflict(
        "content.nothing_to_review",
        "Entry `{id}` is published and its draft has no unpublished changes: there is nothing to review.",
    )
    .with_param("id", id)
}

fn review_not_requested(id: Uuid) -> Error {
    Error::conflict("content.review_not_requested", "Entry `{id}` is not waiting for a review.")
        .with_param("id", id)
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) const ENTRY_REVIEW_REQUESTED: EventInfo = EventInfo::of::<EntryReviewRequested>(
    "The draft of a post or page was sent for review: a person with `content.publish` should review and publish it.",
).about_unit();
pub(crate) const ENTRY_REVIEW_CANCELED: EventInfo = EventInfo::of::<EntryReviewCanceled>(
    "A review request of a post or page was withdrawn or declined.",
)
.about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![ai_label::ENTRY_AI_LABEL_CHANGED, ENTRY_REVIEW_REQUESTED, ENTRY_REVIEW_CANCELED]
}

/// A post or page and its review state, as review events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReviewSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub kind: String,
    pub locale: String,
    pub title: String,
    /// `draft`, `published` or `archived`.
    pub status: String,
    /// AI label of the draft: `none`, `ai_assisted` or `ai_generated`.
    pub ai_label: String,
    /// Whether it waits for a review.
    pub review_pending: bool,
}

fn snapshot(entry: &Entry, label: AiLabel, pending: bool) -> ReviewSnapshot {
    ReviewSnapshot {
        org_id: entry.org_id,
        kind: entry.kind.clone(),
        locale: entry.locale.clone(),
        title: entry.title.clone(),
        status: entry.status.clone(),
        ai_label: label.as_str().to_owned(),
        review_pending: pending,
    }
}

/// Payload of `content.entry_review_requested`: the entry `before` and `after` it was sent for review.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryReviewRequested(pub Change<ReviewSnapshot>);

impl Event for EntryReviewRequested {
    const NAME: &'static str = "content.entry_review_requested";
}

/// Payload of `content.entry_review_canceled`: the entry `before` and `after` its review request was withdrawn.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryReviewCanceled(pub Change<ReviewSnapshot>);

impl Event for EntryReviewCanceled {
    const NAME: &'static str = "content.entry_review_canceled";
}
