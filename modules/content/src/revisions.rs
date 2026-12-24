//! Phiên bản (revision) của mục: bản chép các trường của bản nháp (tiêu đề, slug, tóm tắt, thân bài, SEO, nhãn AI) ở
//! một lúc. Không chép vị trí trong cây trang, chuyên mục / thẻ, tác giả, trạng thái: chúng không có bản nháp, đổi là
//! có hiệu lực ngay.
//!
//! Lưu một bản, CÙNG transaction với thay đổi, khi: tạo mục, đăng, gỡ, lưu trữ, khôi phục một bản, người dùng hỏi
//! (`POST …/revisions`), và khi sửa nếu bản gần nhất đã cũ hơn [`AUTO_SAVE_AFTER`] — các lần sửa liên tiếp gộp lại,
//! không mỗi lần sửa một bản.
//!
//! Khôi phục chép một bản VÀO BẢN NHÁP (qua đúng đường sửa mục của `service.rs`: kiểm lại, `If-Match`, slug, địa chỉ
//! cây con, event), không tự đăng. Chữ, SEO và nhãn AI ghi trong MỘT transaction: hỏng ở đâu cũng không đổi gì.
//!
//! Dọn: số bản của một mục chạm mỗi bội số của [`PRUNE_EVERY`] (trên [`KEEP_MIN`]) thì xếp một job của chính khách đó
//! (một job chờ mỗi mục) giữ
//! [`KEEP`] bản mới nhất (cài đặt theo khách `content.revisions_keep`) cộng bản đăng gần nhất. Job của một khách nên
//! đọc được cài đặt của khách và không cần quét xuyên khách.

use std::ops::Deref;
use std::sync::Arc;

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel};
use crate::entity::{Entry, EntryListing};
use crate::events::{self, RevisionDeleted, RevisionSnapshot};
use crate::permissions::{CONTENT_DELETE, CONTENT_READ, CONTENT_WRITE};
use crate::scope;
use crate::seo::{self, PreparedSeo, Seo, SeoInput, SeoService};
use crate::service::{EntryChanges, EntryService, not_found};

/// Sửa cách bản gần nhất ít nhất chừng này thì lưu thêm một bản (gộp các lần sửa liên tiếp).
pub(crate) const AUTO_SAVE_AFTER: Duration = Duration::from_mins(10);

/// Số bản ít nhất / nhiều nhất được phép giữ mỗi mục; mặc định.
pub(crate) const KEEP_MIN: u32 = 10;
const KEEP_MAX: u32 = 1000;
pub(crate) const KEEP_DEFAULT: u32 = 50;

/// Xếp job dọn mỗi khi số bản của một mục chạm bội số của số này.
const PRUNE_EVERY: i64 = 10;

/// Số bản xoá mỗi transaction của job dọn: transaction ngắn, không khoá lâu.
const DELETE_BATCH: usize = 200;

pub(crate) const KEEP: Setting = Setting::new(
    "APP_CONTENT_REVISIONS_KEEP",
    "How many saved versions (revisions) of each post or page to keep, 10 to 1000; older ones are deleted, except the \
     version last published. A tenant can set its own in the tenant setting `content.revisions_keep`.",
)
.with_default("50");

pub(crate) const TENANT_KEEP: TenantSetting = TenantSetting::new(
    "content.revisions_keep",
    "How many saved versions (revisions) of each post or page this website keeps, 10 to 1000; older ones are deleted, \
     except the version last published. When unset, the server's value is used.",
)
.checked(check_keep);

pub(crate) fn tenant_settings() -> [TenantSetting; 1] {
    [TENANT_KEEP]
}

/// Đọc `APP_CONTENT_REVISIONS_KEEP` (ở `Module::configure`).
pub(crate) fn read_keep(reader: &mut ConfigReader<'_>) -> Result<u32, Invalid> {
    reader.get_with(&KEEP, |raw| parse_in_range(raw.trim(), KEEP_MIN, KEEP_MAX))
}

fn keep_value(raw: &str) -> Result<u32, FieldError> {
    parse_in_range(raw.trim(), KEEP_MIN, KEEP_MAX)
        .map_err(|_| FieldError::new("value", "invalid", "must be a whole number from 10 to 1000"))
}

fn check_keep(raw: &str) -> Result<(), FieldError> {
    keep_value(raw).map(drop)
}

/// Một bản đã lưu của một mục.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_revision", scope = tenant)]
pub(crate) struct Revision {
    /// UUIDv7: thứ tự id là thứ tự lưu.
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Mục của bản này (cùng module; chỉ giữ ID).
    pub entry_id: Uuid,
    /// Vì sao có bản này ([`Reason`]).
    pub reason: String,
    pub title: String,
    pub slug: String,
    pub excerpt: String,
    /// Thân bài như đã lưu ở mục (JSON đã kiểm, dạng chữ).
    pub body: String,
    pub word_count: i32,
    pub reading_time_minutes: i32,
    /// Bản được khôi phục từ đó (chỉ với `restored`).
    pub restored_from: Option<Uuid>,
    /// Người lưu. Chỉ giữ ID; thành `NULL` khi tài khoản bị xoá.
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    /// SEO nháp lúc lưu (JSON của [`Seo`]); mục chưa đặt SEO thì là SEO mặc định (rỗng). `NULL`: bản lưu trước khi
    /// phiên bản giữ SEO, không biết SEO lúc đó — khôi phục bản đó không đụng tới SEO.
    pub seo: Option<String>,
    /// Nhãn AI của bản nháp lúc lưu ([`AiLabel::as_str`]). `NULL`: bản lưu trước khi phiên bản giữ nhãn (m0020), không
    /// biết nhãn lúc đó — khôi phục bản đó giữ nhãn hiện tại.
    pub ai_label: Option<String>,
}

impl Revision {
    /// SEO nháp trong bản. JSON hỏng (sửa tay database) là lỗi: bên đọc và bên khôi phục tự quyết.
    pub(crate) fn seo(&self) -> Result<Option<Seo>, serde_json::Error> {
        self.seo.as_deref().map(serde_json::from_str).transpose()
    }
}

/// Cùng bảng, mọi cột trừ `body`: danh sách không kéo thân bài (tới 512 KiB mỗi bản) lên. Chỉ đọc.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_revision", scope = tenant)]
pub(crate) struct RevisionListing {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub entry_id: Uuid,
    pub reason: String,
    pub title: String,
    pub slug: String,
    pub excerpt: String,
    pub word_count: i32,
    pub reading_time_minutes: i32,
    pub restored_from: Option<Uuid>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub ai_label: Option<String>,
}

/// Vì sao có một bản.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    Created,
    Published,
    Unpublished,
    Archived,
    Restored,
    Manual,
    Auto,
}

impl Reason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Reason::Created => "created",
            Reason::Published => "published",
            Reason::Unpublished => "unpublished",
            Reason::Archived => "archived",
            Reason::Restored => "restored",
            Reason::Manual => "manual",
            Reason::Auto => "auto",
        }
    }
}

/// Lần sửa này lưu bản theo cách nào (`EntryService::update_saving`).
// `Save<'a>` mượn dữ liệu khôi phục (`&'a Restoring`): bên khôi phục còn cần nó sau transaction (`SeoService::settle`).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Save<'a> {
    /// Sửa thường: bản gần nhất đã cũ từ [`AUTO_SAVE_AFTER`] thì lưu trạng thái TRƯỚC lần sửa (nếu nó chưa có bản).
    Auto,
    /// Khôi phục một bản: lưu trạng thái trước khi khôi phục (nếu chưa có bản), đặt SEO nháp và nhãn AI của bản, rồi lưu
    /// một bản `restored`.
    Restored(&'a Restoring),
}

/// Phần của bản đang khôi phục mà lệnh sửa chữ không mang.
#[derive(Debug)]
pub(crate) struct Restoring {
    /// Id bản nguồn.
    pub from: Uuid,
    /// `None`: bản lưu trước khi phiên bản giữ SEO, để nguyên SEO hiện tại.
    pub seo: Option<PreparedSeo>,
    /// `None`: bản lưu trước khi phiên bản giữ nhãn, để nguyên nhãn hiện tại.
    pub ai_label: Option<AiLabel>,
}

/// Lưu bản của `entry` (trạng thái nó mang) trong `transaction`, lúc `at`, người lưu `by`. Số bản của mục chạm mỗi
/// bội số của [`PRUNE_EVERY`] (trên [`KEEP_MIN`]) thì xếp job dọn, cùng transaction (lưu bị huỷ thì job cũng không có).
pub(crate) async fn record(
    transaction: &TenantTx,
    tenant: &TenantContext,
    entry: &Entry,
    reason: Reason,
    by: Option<Uuid>,
    at: Timestamp,
) -> Result<Revision, Error> {
    record_from(transaction, tenant, entry, reason, None, by, at).await
}

async fn record_from(
    transaction: &TenantTx,
    tenant: &TenantContext,
    entry: &Entry,
    reason: Reason,
    restored_from: Option<Uuid>,
    by: Option<Uuid>,
    at: Timestamp,
) -> Result<Revision, Error> {
    // SEO nháp và nhãn AI đọc cùng transaction (dòng mục đã khoá nên không lệch với lệnh sửa SEO / đổi nhãn đang chạy).
    let seo = seo_json(&seo::draft_in(transaction, entry.id).await?)?;
    let label = ai_label::draft_label(transaction, entry.id).await?;
    let row = Revision {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        entry_id: entry.id,
        reason: reason.as_str().to_owned(),
        title: entry.title.clone(),
        slug: entry.slug.clone(),
        excerpt: entry.excerpt.clone(),
        body: entry.body.clone(),
        word_count: entry.word_count,
        reading_time_minutes: entry.reading_time_minutes,
        restored_from,
        created_by: by,
        created_at: at,
        seo: Some(seo),
        ai_label: Some(label.as_str().to_owned()),
    };
    transaction.insert(row.clone()).exec().await?;
    // Đếm theo index `(tenant_id, entry_id, id)`. Mọi đường lưu đã khoá dòng mục (hay vừa tạo nó), nên số đếm tăng
    // từng một và chạm đủ mọi bội số: mục có thể vượt mức giữ tối đa [`PRUNE_EVERY`] bản trước khi được dọn, đổi lại
    // không xếp job chạy rỗng mỗi lần lưu (service không biết mức giữ của khách; job đọc nó).
    let count = transaction
        .find::<RevisionListing>()
        .filter(RevisionListing::ENTRY_ID.eq(entry.id))
        .count()
        .await?;
    if count > i64::from(KEEP_MIN) && count % PRUNE_EVERY == 0 {
        // Một job chờ mỗi mục: lưu liên tiếp không chồng job; job đang chạy xong thì lần lưu sau xếp job mới.
        queue()
            .enqueue(
                transaction,
                tenant,
                &PruneRevisions { entry_id: entry.id },
                EnqueueOptions::default()
                    .unique_while_pending(format!("prune_revisions:{}", entry.id)),
            )
            .await?;
    }
    Ok(row)
}

/// Bản gần nhất `latest` đã giữ đúng nội dung của `entry` chưa (vd ngay sau khi đăng, hay mục chưa sửa gì): khỏi lưu
/// trùng. Chỉ đọc thân bài của bản đó khi các trường ngắn đã khớp.
async fn already_saved(
    transaction: &TenantTx,
    latest: Option<&RevisionListing>,
    entry: &Entry,
) -> Result<bool, Error> {
    let Some(latest) = latest else { return Ok(false) };
    if (latest.title.as_str(), latest.slug.as_str(), latest.excerpt.as_str())
        != (entry.title.as_str(), entry.slug.as_str(), entry.excerpt.as_str())
    {
        return Ok(false);
    }
    // Nhãn cũng phải khớp (bản cũ không có nhãn thì không khớp, như SEO).
    let label = ai_label::draft_label(transaction, entry.id).await?;
    if latest.ai_label.as_deref() != Some(label.as_str()) {
        return Ok(false);
    }
    let full = transaction.find::<Revision>().filter(Revision::ID.eq(latest.id)).one().await?;
    let Some(full) = full else { return Ok(false) };
    // SEO cũng phải khớp (bản cũ không có SEO thì không khớp: lưu một bản mới có SEO).
    let seo = seo_json(&seo::draft_in(transaction, entry.id).await?)?;
    Ok(full.body == entry.body && full.seo.as_deref() == Some(seo.as_str()))
}

fn seo_json(seo: &Seo) -> Result<String, Error> {
    serde_json::to_string(seo).map_err(Error::internal)
}

/// Mục `entry_id` đang bị xoá (trong `transaction`): xoá mọi bản của nó.
pub(crate) async fn delete_for_entry(transaction: &TenantTx, entry_id: Uuid) -> Result<u64, Error> {
    transaction.delete::<Revision>().filter(Revision::ENTRY_ID.eq(entry_id)).exec().await
}

/// Tài khoản bị xoá: bỏ dấu người lưu trên các bản họ lưu (nội dung thuộc website, ở lại). Chạy hai lần an toàn.
// Trên PostgreSQL câu này và lô xoá của job dọn có thể khoá cùng dòng theo thứ tự khác nhau (hiếm): database huỷ một
// bên, event / job tự chạy lại, không mất gì.
pub(crate) async fn forget_user(transaction: &TenantTx, user_id: Uuid) -> Result<u64, Error> {
    transaction
        .update::<Revision>()
        .set(Revision::CREATED_BY, None)
        .filter(Revision::CREATED_BY.eq(Some(user_id)))
        .exec()
        .await
}

// `impl EntryService` ở file riêng: service vẫn là một, handler gọi `service.delete_revision(…)` như mọi hàm khác.
impl EntryService {
    /// Một lần sửa (`before` → `after`, dòng mục đã khoá nên các lần sửa cùng mục chạy lần lượt; SEO nháp và nhãn AI
    /// còn như TRƯỚC lần sửa): lưu bản theo `save`; khi khôi phục thì đặt cả SEO nháp và nhãn AI của bản.
    ///
    /// Lưu trạng thái TRƯỚC khi sửa chứ không phải sau: trạng thái sau là bản nháp hiện tại (luôn xem được), còn trạng
    /// thái trước sắp bị ghi đè — một lần sửa hỏng (xoá sạch thân bài) vẫn khôi phục được về lúc ngay trước nó. Các
    /// lần sửa liên tiếp trong [`AUTO_SAVE_AFTER`] gộp lại: chỉ lần đầu của mỗi đợt lưu.
    pub(crate) async fn after_update(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: &Entry,
        after: &Entry,
        save: Save<'_>,
    ) -> Result<(), Error> {
        let by = Some(principal.user_id());
        let at = after.updated_at;
        let latest = transaction
            .find::<RevisionListing>()
            .filter(RevisionListing::ENTRY_ID.eq(after.id))
            .order_desc(RevisionListing::ID)
            .one()
            .await?;
        let stale = latest.as_ref().is_none_or(|latest| latest.created_at + AUTO_SAVE_AFTER <= at);
        // Khôi phục ghi đè cả bản nháp như một lần sửa lớn: luôn giữ trạng thái trước nó, để khôi phục nhầm cũng hoàn
        // tác được.
        if (stale || matches!(save, Save::Restored(_)))
            && !already_saved(transaction, latest.as_ref(), before).await?
        {
            record(transaction, tenant, before, Reason::Auto, by, at).await?;
        }
        let Save::Restored(source) = save else { return Ok(()) };
        // Khôi phục cần `content.write`: `content.write_own` (lệnh sửa chữ nhận) không đủ.
        scope::write(principal, transaction, &CONTENT_WRITE, after.org_id, || not_found(after.id))
            .await?;
        // Phiên bản của mục và `has_unpublished_changes` đã đổi ở câu `UPDATE` của phần chữ.
        if let Some(seo) = &source.seo {
            seo::write_draft(self.outbox(), transaction, tenant, principal, after, seo, at).await?;
        }
        ai_label::restore(self.outbox(), transaction, tenant, principal, after, source.ai_label)
            .await?;
        // Bản `restored` là trạng thái sau khi khôi phục: SEO và nhãn đọc lại từ những gì vừa ghi.
        let from = Some(source.from);
        record_from(transaction, tenant, after, Reason::Restored, from, by, at).await?;
        Ok(())
    }

    /// Các bản của mục `entry_id`, mới nhất trước (trừ khi request nói khác), không có thân bài.
    pub(crate) async fn list_revisions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<RevisionListing>, Error> {
        ensure_entry(tenant, principal, entry_id).await?;
        let read = tenant.db().read();
        read.find::<RevisionListing>()
            .filter(RevisionListing::ENTRY_ID.eq(entry_id))
            .page(RevisionListing::ID, page)
            .await
    }

    /// Bản `id` của mục `entry_id`, có thân bài.
    pub(crate) async fn get_revision(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        id: Uuid,
    ) -> Result<Revision, Error> {
        ensure_entry(tenant, principal, entry_id).await?;
        find_revision(&tenant.db().read(), entry_id, id).await
    }

    /// Lưu ngay một bản của trạng thái hiện tại của mục `entry_id` (người dùng hỏi). Không đổi mục.
    pub(crate) async fn save_revision(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
    ) -> Result<Revision, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng: bản lưu đúng trạng thái lúc lưu, không lẫn với lần sửa đang chạy.
        let entry = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(entry_id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(entry_id))?;
        scope::write(principal, &transaction, &CONTENT_WRITE, entry.org_id, || not_found(entry_id))
            .await?;
        let revision = record(
            &transaction,
            tenant,
            &entry,
            Reason::Manual,
            Some(principal.user_id()),
            Timestamp::now(),
        )
        .await?;
        transaction.commit().await?;
        Ok(revision)
    }

    /// Xoá hẳn bản `id` của mục `entry_id` (vd nội dung đã gỡ khỏi bài không được nằm lại trong lịch sử). Bản đang
    /// được giữ khi dọn (bản đăng gần nhất) cũng xoá được: người dùng hỏi rõ. Event `content.revision_deleted` ghi cùng
    /// transaction, không kèm chữ của bản.
    pub(crate) async fn delete_revision(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng mục rồi mới kiểm quyền: mục có thể đang được chuyển sang nút khác (`transfer.rs`).
        let entry = transaction
            .find::<EntryListing>()
            .filter(EntryListing::ID.eq(entry_id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(entry_id))?;
        scope::write(principal, &transaction, &CONTENT_DELETE, entry.org_id, || {
            not_found(entry_id)
        })
        .await?;
        // Khoá dòng: hai lệnh xoá cùng lúc thì lệnh sau thấy không còn bản (404), nên chỉ có một event.
        let revision = transaction
            .find::<RevisionListing>()
            .filter(RevisionListing::ID.eq(id))
            .filter(RevisionListing::ENTRY_ID.eq(entry_id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| revision_not_found(id))?;
        transaction.delete::<Revision>().filter(Revision::ID.eq(id)).exec().await?;
        let event = RevisionDeleted(Change::deleted(RevisionSnapshot {
            org_id: entry.org_id,
            id,
            entry_id,
            reason: revision.reason,
            created_at: revision.created_at,
        }));
        let subject = events::subject(entry_id);
        self.outbox()
            .record(&transaction, tenant, modules_common::caller::actor(principal), subject, &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(
            entry_id = %entry_id, revision_id = %id, user_id = %principal.user_id(),
            "content revision deleted"
        );
        Ok(())
    }
}

/// Khôi phục phiên bản: cả chữ, SEO nháp và nhãn AI, trong MỘT transaction ghi ([`EntryService::update_saving`]).
/// `SeoService` lo phần ngoài transaction: kiểm và gắn ảnh trước (module `files` ghi bằng transaction của nó), gỡ ảnh
/// không dùng sau. Hỏng ở bất kỳ bước nào (ảnh đã bị xoá, slug trùng, SEO vừa bị người khác đổi…) thì mục còn nguyên.
pub(crate) struct Revisions {
    entries: Arc<EntryService>,
    seo: Arc<SeoService>,
}

impl Revisions {
    pub(crate) fn new(entries: Arc<EntryService>, seo: Arc<SeoService>) -> Self {
        Revisions { entries, seo }
    }

    /// Chép bản `id` vào BẢN NHÁP của mục `entry_id` (không tự đăng), như một lần sửa: kiểm lại các trường, `expected`
    /// (`If-Match`) khác phiên bản thì 412, slug trùng 409, địa chỉ trang con đi theo; SEO nháp và nhãn AI về như của
    /// bản (bản cũ không có thì giữ cái hiện tại; luật nhãn ở [`ai_label::restore`]); lưu thêm một bản `restored`.
    pub(crate) async fn restore(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        // Mục ngoài phạm vi: 404 trước khi nói gì về bản lưu; quyền ghi kiểm lại trong transaction.
        ensure_entry_latest(tenant, principal, &CONTENT_WRITE, entry_id).await?;
        // Nội dung bản lưu không bao giờ sửa: đọc trước transaction được; bản mới nhất để không báo nhầm "không có" ngay
        // sau khi lưu.
        let revision = find_revision(&tenant.db().read_latest(), entry_id, id).await?;
        let body: Value = serde_json::from_str(&revision.body).map_err(Error::internal)?;
        let seo = match revision.seo().map_err(Error::internal)? {
            Some(seo) => {
                let input = SeoInput::from(seo);
                Some(self.seo.prepare(tenant, principal, entry_id, input, expected).await?)
            }
            None => None,
        };
        let changes = EntryChanges {
            title: Some(revision.title),
            slug: Some(revision.slug),
            excerpt: Some(revision.excerpt),
            body: Some(body),
        };
        let ai_label = revision.ai_label.as_deref().map(AiLabel::stored);
        let source = Restoring { from: id, seo, ai_label };
        let save = Save::Restored(&source);
        let restored =
            self.entries.update_saving(tenant, principal, entry_id, changes, expected, save).await;
        if let Some(seo) = &source.seo
            && let Err(error) =
                self.seo.settle(tenant, principal, entry_id, seo, restored.is_ok()).await
        {
            // Đã khôi phục xong thì không báo hỏng: người gọi sẽ tưởng mục còn như cũ.
            tracing::warn!(entry_id = %entry_id, error = %error, "content revision: attaching restored images again failed");
        }
        restored
    }
}

impl Deref for Revisions {
    type Target = EntryService;

    fn deref(&self) -> &EntryService {
        &self.entries
    }
}

/// Mục `entry_id` có ở khách này không: không thì `content.entry_not_found` (trước `revision_not_found`, để người gọi
/// biết sai ở id nào).
/// Mục ngoài phạm vi `content.read` của người gọi cũng vậy (C16).
async fn ensure_entry(
    tenant: &TenantContext,
    principal: &Principal,
    entry_id: Uuid,
) -> Result<(), Error> {
    let read = tenant.db().read();
    let entry = read
        .find::<EntryListing>()
        .filter(EntryListing::ID.eq(entry_id))
        .one()
        .await?
        .ok_or_else(|| not_found(entry_id))?;
    scope::read(principal, &read, &CONTENT_READ, entry.org_id, || not_found(entry_id)).await
}

/// Như [`ensure_entry`], đọc bản mới nhất (kết quả dẫn tới ghi: khôi phục, xoá bản), với `permission` của việc đó
/// (ngoài phạm vi: 404). Trả nút của mục.
async fn ensure_entry_latest(
    tenant: &TenantContext,
    principal: &Principal,
    permission: &ScopedPermission,
    entry_id: Uuid,
) -> Result<(), Error> {
    let read = tenant.db().read_latest();
    let entry = read
        .find::<EntryListing>()
        .filter(EntryListing::ID.eq(entry_id))
        .one()
        .await?
        .ok_or_else(|| not_found(entry_id))?;
    scope::early(principal, &read, permission, entry.org_id, || not_found(entry_id)).await
}

async fn find_revision(
    handle: &impl autoxide_kernel::db::Handle<Access = autoxide_kernel::db::InTenant>,
    entry_id: Uuid,
    id: Uuid,
) -> Result<Revision, Error> {
    handle
        .find::<Revision>()
        .filter(Revision::ID.eq(id))
        .filter(Revision::ENTRY_ID.eq(entry_id))
        .one()
        .await?
        .ok_or_else(|| revision_not_found(id))
}

pub(crate) fn revision_not_found(id: Uuid) -> Error {
    Error::not_found("content.revision_not_found", "This entry has no revision `{id}`.")
        .with_param("id", id)
}

// ---- job dọn ---------------------------------------------------------------------------------------------------

/// Hàng đợi job của module. `JobQueue` chỉ là tên module + tên bảng (`content_jobs`), nên dựng tại chỗ cho cùng kết
/// quả với `StartContext::kernel::<JobQueue>()` — khỏi đổi hàm dựng của `EntryService` (nhiều chỗ khác đang dùng).
fn queue() -> JobQueue {
    JobQueue::new("content")
}

/// Job dọn các bản cũ của một mục (của khách xếp job).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PruneRevisions {
    pub entry_id: Uuid,
}

impl Job for PruneRevisions {
    const KIND: &'static str = "content.prune_revisions";
}

/// Chạy job dọn: giữ số bản theo cài đặt của khách (không đặt: `APP_CONTENT_REVISIONS_KEEP`).
pub(crate) struct PruneJob {
    keep: u32,
    settings: Option<Arc<dyn TenantSettings>>,
}

impl PruneJob {
    pub(crate) fn new(keep: u32, settings: Option<Arc<dyn TenantSettings>>) -> Self {
        PruneJob { keep, settings }
    }

    pub(crate) fn registration(
        keep: u32,
        settings: Option<Arc<dyn TenantSettings>>,
    ) -> JobRegistration {
        JobRegistration::new(PruneRevisions::KIND, Arc::new(PruneJob::new(keep, settings)))
    }

    /// Số bản giữ ở khách `tenant`: cài đặt của khách (sai dạng thì core ghi log và coi như chưa đặt), không có thì
    /// cấu hình chung.
    pub(crate) async fn keep_for(&self, tenant: &TenantContext) -> Result<u32, Error> {
        let Some(settings) = &self.settings else { return Ok(self.keep) };
        Ok(parsed_setting(settings.as_ref(), tenant, &TENANT_KEEP, keep_value)
            .await?
            .unwrap_or(self.keep))
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for PruneJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Job này luôn được xếp cho một khách (`record`); không có khách là dữ liệu lạ: bỏ qua, không thử lại mãi.
        let Some(tenant) = &job.tenant else {
            tracing::warn!(job_id = %job.id, "content revision prune job without a tenant: skipped");
            return Ok(());
        };
        let input: PruneRevisions =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let keep = self.keep_for(tenant).await?;
        let removed = prune_entry(tenant, input.entry_id, keep).await?;
        if removed > 0 {
            tracing::info!(entry_id = %input.entry_id, removed, "old content revisions removed");
        }
        Ok(())
    }
}

/// Giữ `keep` bản mới nhất của mục `entry_id` cộng bản `published` mới nhất (bản người đọc đang / vừa thấy), xoá phần
/// còn lại theo lô. Chạy lại vô hại (lần sau không còn gì để xoá). Trả số bản đã xoá.
pub(crate) async fn prune_entry(
    tenant: &TenantContext,
    entry_id: Uuid,
    keep: u32,
) -> Result<u64, Error> {
    let db = tenant.db();
    // Bản mới nhất: danh sách quyết việc xoá. Chỉ đọc id và lý do (không thân bài), theo index của mục.
    let rows: Vec<(Uuid, String)> = db
        .read_latest()
        .find::<RevisionListing>()
        .filter(RevisionListing::ENTRY_ID.eq(entry_id))
        .order_desc(RevisionListing::ID)
        .select((RevisionListing::ID, RevisionListing::REASON))
        .all()
        .await?;
    let published =
        rows.iter().find(|(_, reason)| reason == Reason::Published.as_str()).map(|(id, _)| *id);
    let doomed: Vec<Uuid> = rows
        .into_iter()
        .skip(usize::try_from(keep).unwrap_or(usize::MAX))
        .map(|(id, _)| id)
        .filter(|id| Some(*id) != published)
        .collect();
    let mut removed = 0;
    for chunk in doomed.chunks(DELETE_BATCH) {
        let transaction = db.begin_write().await?;
        removed += transaction
            .delete::<Revision>()
            .filter(Revision::ENTRY_ID.eq(entry_id))
            .filter(Revision::ID.is_in(chunk.to_vec()))
            .exec()
            .await?;
        transaction.commit().await?;
    }
    Ok(removed)
}
