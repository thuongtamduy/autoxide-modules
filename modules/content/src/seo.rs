//! SEO và ảnh đại diện của mục: `meta_title`, `meta_description`, `canonical_url`, `noindex`, ảnh chia sẻ
//! (`og_file_id`) và ảnh đại diện (`featured_file_id`).
//!
//! - Theo bản như phần còn lại của mục: biên tập viên sửa bản nháp (`stage = draft`); lúc đăng, bản nháp được chép
//!   sang bản đã đăng (`stage = published`, [`sync_published`], cùng transaction của lệnh đăng); gỡ / lưu trữ / xoá
//!   thì bỏ bản đã đăng. Mục chưa đặt SEO thì không có dòng, đọc ra giá trị mặc định (chuỗi rỗng, `false`, `null`).
//! - Sửa SEO là sửa bản nháp: cần `content.write`, `If-Match` theo phiên bản của mục, đổi phiên bản của mục và bật
//!   `has_unpublished_changes` khi mục đang đăng (người đọc thấy SEO cũ tới khi đăng lại).
//! - `canonical_url` kiểm bằng đúng bộ kiểm đích chuyển hướng (`redirects_check::check_target`): đường dẫn `/…` trong
//!   site hay `http(s)://host…`; scheme khác, `//host`, `\`, `user@`, khoảng trắng, ký tự điều khiển / vô hình bị từ
//!   chối; lưu dạng chỉ ASCII nhìn thấy được.
//!   `canonical_url` trỏ chính mục đi theo địa chỉ của mục (`canonical.rs`).
//! - Ảnh là file của module `files` của core, chỉ giữ ID. Đặt ảnh MỚI (khác ảnh đang có trong bản nháp) thì kiểm qua
//!   `Files::find` với chính người gọi: file có, cùng khách (database của khách), người gọi được xem (chủ file có
//!   `files.upload`, hay `files.manage`), và là ảnh raster ([`IMAGE_TYPES`]). Rồi gắn file vào mục
//!   (`Attachments::attach`, khoá `content.entry_seo:<id>`) TRƯỚC khi ghi: file đang được bài trỏ tới luôn có liên kết, nên
//!   không bị dọn khi người tải lên bị xoá tài khoản.
//! - Gỡ liên kết ([`SeoService::reconcile`]): file không còn được bản nháp hay bản đã đăng trỏ tới thì gỡ — ngay sau
//!   lệnh sửa SEO, và khi nhận event đăng / gỡ / lưu trữ / xoá / sửa SEO của chính module (event được gửi lại nhiều lần
//!   khi handler lỗi, nên việc gỡ không mất khi `files` lỗi thoáng qua). Gỡ thừa không xảy ra theo thứ tự thường; dư liên kết (gắn
//!   rồi lệnh ghi hỏng) được gỡ ở lần đối chiếu sau.
//! - Bản nháp nhận cả ảnh chưa công khai; lúc ĐĂNG mới đòi mọi ảnh đang công khai, và endpoint công khai đổi ID thành
//!   địa chỉ (`images.rs`).

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_files::api::{Attachments, Files, RecordKey};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, Event, EventHandler, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::canonical::Websites;
use crate::closing::Closer;
use crate::entity::Entry;
use crate::permissions::{CONTENT_READ, CONTENT_WRITE};
use crate::publish;
use crate::redirects_check::{self, TargetProblem, URL_MAX_BYTES};
use crate::service::not_found;

/// Bản nháp / bản đã đăng.
pub(crate) const STAGE_DRAFT: &str = "draft";
pub(crate) const STAGE_PUBLISHED: &str = "published";

pub(crate) const META_TITLE_MAX_LENGTH: usize = 300;
pub(crate) const META_DESCRIPTION_MAX_LENGTH: usize = 1000;

/// Kiểu nội dung nhận làm ảnh chia sẻ / ảnh đại diện: ảnh raster mà trình duyệt và mạng xã hội hiển thị được. Không
/// nhận SVG (có thể chứa script, mạng xã hội không hiển thị).
pub(crate) const IMAGE_TYPES: [&str; 5] =
    ["image/avif", "image/gif", "image/jpeg", "image/png", "image/webp"];

/// Loại bản ghi trong khoá liên kết file: `content.entry_seo:<id mục>`. Riêng cho ảnh SEO — đối chiếu gỡ MỌI file gắn
/// vào khoá này mà SEO không dùng, nên tính năng khác gắn file vào bài phải dùng loại khác.
pub(crate) const RECORD_KIND: &str = "content.entry_seo";

/// SEO của một mục ở một bản (nháp / đã đăng). Mục có tối đa một dòng mỗi bản.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_seo", scope = tenant)]
pub(crate) struct SeoRow {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub entry_id: Uuid,
    /// [`STAGE_DRAFT`] hay [`STAGE_PUBLISHED`].
    pub stage: String,
    pub meta_title: String,
    pub meta_description: String,
    pub canonical_url: String,
    pub noindex: bool,
    pub og_file_id: Option<Uuid>,
    pub featured_file_id: Option<Uuid>,
    pub updated_at: Timestamp,
}

/// Các trường SEO (đã kiểm). `Default`: mục chưa đặt SEO. `Serialize` / `Deserialize`: phiên bản (`revisions.rs`)
/// lưu SEO nháp dạng JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seo {
    pub meta_title: String,
    pub meta_description: String,
    pub canonical_url: String,
    pub noindex: bool,
    pub og_file_id: Option<Uuid>,
    pub featured_file_id: Option<Uuid>,
}

impl Seo {
    pub(crate) fn of(row: &SeoRow) -> Self {
        Seo {
            meta_title: row.meta_title.clone(),
            meta_description: row.meta_description.clone(),
            canonical_url: row.canonical_url.clone(),
            noindex: row.noindex,
            og_file_id: row.og_file_id,
            featured_file_id: row.featured_file_id,
        }
    }

    /// File ảnh bản này trỏ tới.
    pub(crate) fn files(&self) -> impl Iterator<Item = Uuid> {
        self.og_file_id.into_iter().chain(self.featured_file_id)
    }

    fn row(&self, tenant: TenantKey, entry_id: Uuid, stage: &str, now: Timestamp) -> SeoRow {
        SeoRow {
            id: Uuid::now_v7(),
            tenant_id: tenant,
            entry_id,
            stage: stage.to_owned(),
            meta_title: self.meta_title.clone(),
            meta_description: self.meta_description.clone(),
            canonical_url: self.canonical_url.clone(),
            noindex: self.noindex,
            og_file_id: self.og_file_id,
            featured_file_id: self.featured_file_id,
            updated_at: now,
        }
    }
}

impl From<Seo> for SeoInput {
    fn from(seo: Seo) -> Self {
        SeoInput {
            meta_title: seo.meta_title,
            meta_description: seo.meta_description,
            canonical_url: seo.canonical_url,
            noindex: seo.noindex,
            og_file_id: seo.og_file_id,
            featured_file_id: seo.featured_file_id,
        }
    }
}

/// SEO bản nháp của mục `entry_id` trong `transaction` (chưa đặt thì mặc định): phiên bản lưu nó cùng transaction.
pub(crate) async fn draft_in(transaction: &TenantTx, entry_id: Uuid) -> Result<Seo, Error> {
    let rows = transaction
        .find::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.eq(entry_id))
        .filter(SeoRow::STAGE.eq(STAGE_DRAFT.to_owned()))
        .all()
        .await?;
    Ok(draft_of(&rows))
}

/// Như [`draft_in`], đọc bản mới nhất ngoài transaction (dữ liệu dẫn tới một lần ghi).
pub(crate) async fn draft_latest(tenant: &TenantContext, entry_id: Uuid) -> Result<Seo, Error> {
    let rows = tenant
        .db()
        .read_latest()
        .find::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.eq(entry_id))
        .filter(SeoRow::STAGE.eq(STAGE_DRAFT.to_owned()))
        .all()
        .await?;
    Ok(draft_of(&rows))
}

/// SEO của một mục: bản nháp, bản đã đăng (khi đang đăng) và phiên bản của mục (`ETag`).
#[derive(Debug, Clone)]
pub(crate) struct EntrySeo {
    pub draft: Seo,
    pub published: Option<Seo>,
    pub version: Timestamp,
}

/// SEO gửi lên, chưa kiểm: thay CẢ bản nháp.
#[derive(Debug, Clone, Default)]
pub(crate) struct SeoInput {
    pub meta_title: String,
    pub meta_description: String,
    pub canonical_url: String,
    pub noindex: bool,
    pub og_file_id: Option<Uuid>,
    pub featured_file_id: Option<Uuid>,
}

/// SEO nháp sắp ghi: đã kiểm, ảnh mới đã gắn vào mục ([`SeoService::prepare`]). Ghi bằng [`write_draft`] trong một
/// transaction, rồi LUÔN gọi [`SeoService::settle`], kể cả khi ghi hỏng (gỡ ảnh đã gắn mà không dùng).
#[derive(Debug)]
pub(crate) struct PreparedSeo {
    seo: Seo,
    /// SEO nháp lúc chuẩn bị: lúc ghi mà đã khác thì 412.
    read_before: Seo,
    /// Ảnh mới (trường, file), chưa có trong SEO nháp lúc chuẩn bị.
    fresh: Vec<(&'static str, Uuid)>,
}

// Service giữ handle tới module `files` (có thể thiếu: chương trình rút gọn hay test không bật `files`; khi đó chỉ
// đặt ảnh là bị từ chối, phần chữ vẫn chạy).
pub(crate) struct SeoService {
    outbox: Outbox,
    pub(crate) files: Option<Arc<dyn Files>>,
    pub(crate) attachments: Option<Arc<dyn Attachments>>,
    /// Địa chỉ các website (`canonical.rs`); `None` (test): lưu canonical y như gửi.
    websites: Option<Arc<Websites>>,
    pub(crate) closer: Closer,
}

impl SeoService {
    pub(crate) fn new(
        outbox: Outbox,
        files: Option<Arc<dyn Files>>,
        attachments: Option<Arc<dyn Attachments>>,
    ) -> Self {
        SeoService { outbox, files, attachments, websites: None, closer: Closer::default() }
    }

    pub(crate) fn with_closer(mut self, closer: Closer) -> Self {
        self.closer = closer;
        self
    }

    /// Nhận ra canonical là địa chỉ cũ của chính mục bằng địa chỉ các website `websites`.
    pub(crate) fn with_websites(mut self, websites: Arc<Websites>) -> Self {
        self.websites = Some(websites);
        self
    }

    /// SEO của mục `entry_id`. Không có mục: `content.entry_not_found`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
    ) -> Result<EntrySeo, Error> {
        let read = tenant.db().read();
        let entry = read
            .find::<Entry>()
            .filter(Entry::ID.eq(entry_id))
            .one()
            .await?
            .ok_or_else(|| not_found(entry_id))?;
        crate::scope::read(principal, &read, &CONTENT_READ, entry.org_id, || not_found(entry_id))
            .await?;
        let rows = read.find::<SeoRow>().filter(SeoRow::ENTRY_ID.eq(entry_id)).all().await?;
        Ok(entry_seo(&rows, entry.updated_at))
    }

    /// Thay SEO bản nháp của mục `entry_id` bằng `input`. `expected`: phiên bản của mục (`If-Match`). Trả SEO và
    /// phiên bản mới của mục (không đổi gì thì phiên bản giữ nguyên).
    pub(crate) async fn set(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        input: SeoInput,
        expected: Option<Timestamp>,
    ) -> Result<EntrySeo, Error> {
        let prepared = self.prepare(tenant, principal, entry_id, input, expected).await?;
        let written = self.write(tenant, principal, entry_id, &prepared, expected).await;
        let settled = self.settle(tenant, principal, entry_id, &prepared, written.is_ok()).await;
        let written = written?;
        settled?;
        Ok(written)
    }

    /// Phần trước transaction của một lệnh ghi SEO: kiểm `input`, kiểm và gắn ảnh mới. Hỏng thì không để lại gì.
    pub(crate) async fn prepare(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        input: SeoInput,
        expected: Option<Timestamp>,
    ) -> Result<PreparedSeo, Error> {
        let mut seo = check_input(input)?;
        // Đọc trước (không khoá) để biết ảnh nào là ảnh MỚI cần kiểm và gắn; lệnh ghi bên dưới kiểm lại trong
        // transaction. `read_latest`: dữ liệu dẫn tới một lần ghi.
        let read = tenant.db().read_latest();
        let entry = read
            .find::<Entry>()
            .filter(Entry::ID.eq(entry_id))
            .one()
            .await?
            .ok_or_else(|| not_found(entry_id))?;
        // Kiểm sớm (trước khi gắn ảnh); lệnh ghi kiểm lại trong transaction.
        crate::scope::early(principal, &read, &CONTENT_WRITE, entry.org_id, || not_found(entry_id))
            .await?;
        if expected.is_some_and(|expected| expected != entry.updated_at) {
            return Err(version::changed());
        }
        if let Some(websites) = &self.websites {
            seo.canonical_url = websites.current(tenant, &entry, seo.canonical_url).await?;
        }
        let current = draft_latest(tenant, entry_id).await?;
        let held: HashSet<Uuid> = current.files().collect();
        let fresh = [("og_file_id", seo.og_file_id), ("featured_file_id", seo.featured_file_id)]
            .into_iter()
            .filter_map(|(field, file)| {
                file.filter(|file| !held.contains(file)).map(|file| (field, file))
            })
            .collect::<Vec<_>>();
        // Kiểm và gắn ngoài transaction: `files` ghi bằng transaction của nó (một lần gọi module khác, không giữ khoá
        // của module này trong lúc chờ). Kiểm hỏng thì chưa gắn gì.
        let prepared = PreparedSeo { seo, read_before: current, fresh };
        if !prepared.fresh.is_empty() {
            self.check_images(tenant, principal, &prepared.fresh).await?;
            if let Err(error) = self.attach(tenant, principal, entry_id, &prepared.fresh).await {
                // Gắn được ảnh đầu mà ảnh sau hỏng: gỡ ảnh đầu.
                self.settle(tenant, principal, entry_id, &prepared, false).await?;
                return Err(error);
            }
        }
        Ok(prepared)
    }

    /// Phần sau transaction của một lệnh ghi SEO; `written`: transaction đã commit. Lỗi trả về là lỗi gắn lại ảnh của
    /// một lệnh ĐÃ ghi xong.
    pub(crate) async fn settle(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        prepared: &PreparedSeo,
        written: bool,
    ) -> Result<(), Error> {
        // Đã ghi: gắn lại ảnh mới (gắn lại không lỗi, không event). Một lần đối chiếu chạy song song (event của lệnh
        // trước) đọc dòng SEO trước khi lệnh này ghi có thể vừa gỡ nó; sau lần gắn này ảnh đang dùng có liên kết, trừ
        // khi lần đối chiếu đó gỡ đúng sau lúc này — khe còn lại ghi ở `docs/DECISIONS.md`.
        let attached = match written && !prepared.fresh.is_empty() {
            true => self.attach(tenant, principal, entry_id, &prepared.fresh).await,
            false => Ok(()),
        };
        // Tập ảnh đổi thì đối chiếu liên kết, thành công hay hỏng: gỡ ảnh cũ không còn dùng, hay ảnh đã gắn mà lệnh
        // hỏng giữa chừng (gắn ảnh sau hỏng, ghi hỏng).
        let files_changed = prepared.read_before.files().collect::<HashSet<_>>()
            != prepared.seo.files().collect::<HashSet<_>>();
        let unwritten: Vec<Uuid> = match written {
            true => Vec::new(),
            false => prepared.fresh.iter().map(|(_, file_id)| *file_id).collect(),
        };
        if files_changed
            && let Err(error) = self.align(tenant, principal, entry_id, &unwritten).await
        {
            // Event của lệnh ghi (nếu đã ghi) sẽ đối chiếu lại; lỗi ở đây không làm hỏng lệnh đã xong.
            tracing::warn!(entry_id = %entry_id, error = %error, "content seo: detaching unused files failed");
        }
        attached
    }

    /// Ghi bản nháp trong một transaction: khoá dòng mục, kiểm phiên bản, ghi SEO, đổi phiên bản của mục, ghi event.
    async fn write(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        prepared: &PreparedSeo,
        expected: Option<Timestamp>,
    ) -> Result<EntrySeo, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng mục: lệnh đăng / sửa SEO đồng thời của cùng mục chạy lần lượt (PostgreSQL; SQLite đã tuần tự).
        let entry = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(entry_id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(entry_id))?;
        crate::scope::write(principal, &transaction, &CONTENT_WRITE, entry.org_id, || {
            not_found(entry_id)
        })
        .await?;
        if expected.is_some_and(|expected| expected != entry.updated_at) {
            return Err(version::changed());
        }
        let rows = transaction.find::<SeoRow>().filter(SeoRow::ENTRY_ID.eq(entry_id)).all().await?;
        let now = Timestamp::now();
        if !write_draft(&self.outbox, &transaction, tenant, principal, &entry, prepared, now)
            .await?
        {
            // Như cũ: không đổi phiên bản, không event (người khác đang sửa mục không bị 412 vô cớ).
            transaction.rollback().await?;
            return Ok(entry_seo(&rows, entry.updated_at));
        }
        // SEO là một phần của bản nháp: đổi phiên bản của mục; mục đang đăng có thay đổi người đọc chưa thấy.
        let mut update = transaction
            .update::<Entry>()
            .set(Entry::UPDATED_AT, now)
            .filter(Entry::ID.eq(entry_id));
        if entry.status == publish::PUBLISHED {
            update = update.set(Entry::HAS_UNPUBLISHED_CHANGES, true);
        }
        update.exec().await?;
        // Agent sửa SEO (chữ người đọc thấy ở kết quả tìm kiếm): nâng nhãn AI như sửa nội dung.
        crate::ai_label::after_edit(&self.outbox, &transaction, tenant, principal, &entry).await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %entry_id, "content entry seo changed");
        let published = rows.iter().find(|row| row.stage == STAGE_PUBLISHED).map(Seo::of);
        Ok(EntrySeo { draft: prepared.seo.clone(), published, version: now })
    }
}

/// Event của chính module làm đổi tập ảnh một mục trỏ tới (đăng chép nháp đè bản đã đăng, gỡ / lưu trữ / xoá bỏ bản đã
/// đăng, sửa SEO): đối chiếu liên kết của mục. Handler lỗi thì event được gửi lại (có giới hạn số lần), chạy lại an toàn.
#[autoxide_kernel::async_trait]
impl EventHandler for SeoService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(entry_id) = event
            .subject
            .as_deref()
            .and_then(|subject| subject.strip_prefix("content.entry:"))
            .and_then(|id| Uuid::try_parse(id).ok())
        else {
            return Ok(());
        };
        self.reconcile(&event.tenant, &event_principal(&event.actor), entry_id).await
    }
}

/// Người gỡ khi nhận event: không có người gọi thật, nên ghi là người đã làm việc gây ra event (người, API key, đường
/// vào, loại), không kèm quyền nào — `detach` không đòi quyền (module chủ bản ghi đã kiểm khi làm việc đó). Event của
/// hệ thống (không người) ghi id rỗng (nil): `Principal` luôn cần một id người dùng.
pub(crate) fn event_principal(actor: &Actor) -> Principal {
    let mut principal =
        Principal::new(actor.user_id.unwrap_or_else(Uuid::nil), Vec::<String>::new())
            .with_access(actor.access);
    if let Some(key) = actor.api_key_id {
        principal = principal.via_api_key(key);
    }
    if let Some(kind) = actor.kind {
        principal = principal.with_actor_kind(kind);
    }
    principal
}

/// Event mà [`SeoService`] nghe để đối chiếu liên kết file.
pub(crate) fn watched_events() -> [&'static str; 5] {
    [
        EntrySeoChanged::NAME,
        crate::publish::EntryPublished::NAME,
        crate::publish::EntryUnpublished::NAME,
        crate::publish::EntryArchived::NAME,
        crate::events::EntryDeleted::NAME,
    ]
}

// ---- dùng chung với lệnh đăng / xoá (cùng transaction) ----------------------------------------------------------

/// Đặt bản đã đăng của SEO theo việc vừa làm, trong transaction của lệnh đổi trạng thái: `published` (đăng / đăng lại)
/// chép bản nháp sang bản đã đăng; ngược lại (gỡ / lưu trữ / khôi phục) bỏ bản đã đăng.
pub(crate) async fn sync_published(
    transaction: &TenantTx,
    tenant: &TenantContext,
    entry_id: Uuid,
    published: bool,
) -> Result<(), Error> {
    transaction
        .delete::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.eq(entry_id))
        .filter(SeoRow::STAGE.eq(STAGE_PUBLISHED.to_owned()))
        .exec()
        .await?;
    if !published {
        return Ok(());
    }
    let draft = transaction
        .find::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.eq(entry_id))
        .filter(SeoRow::STAGE.eq(STAGE_DRAFT.to_owned()))
        .one()
        .await?;
    if let Some(draft) = draft {
        let row = Seo::of(&draft).row(
            TenantKey::new(tenant.id()),
            entry_id,
            STAGE_PUBLISHED,
            Timestamp::now(),
        );
        transaction.insert(row).exec().await?;
    }
    Ok(())
}

/// Ghi SEO nháp đã chuẩn bị của mục `entry` trong `transaction` (dòng mục đã khoá, quyền đã kiểm), kèm event. Trả
/// `false` khi SEO vẫn như cũ (không ghi gì). Phiên bản của mục do người gọi đổi.
pub(crate) async fn write_draft(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    entry: &Entry,
    prepared: &PreparedSeo,
    now: Timestamp,
) -> Result<bool, Error> {
    let entry_id = entry.id;
    let before = draft_in(transaction, entry_id).await?;
    // Bản nháp đổi giữa lần đọc trước và lúc khoá (lệnh khác gửi `*`): ảnh coi là "đang có" có thể đã bị gỡ, nên
    // không ghi trên giả định cũ — 412 để người gọi đọc lại.
    if before != prepared.read_before {
        return Err(version::changed());
    }
    if before == prepared.seo {
        return Ok(false);
    }
    transaction
        .delete::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.eq(entry_id))
        .filter(SeoRow::STAGE.eq(STAGE_DRAFT.to_owned()))
        .exec()
        .await?;
    transaction
        .insert(prepared.seo.row(TenantKey::new(tenant.id()), entry_id, STAGE_DRAFT, now))
        .exec()
        .await?;
    let event =
        EntrySeoChanged(Change::updated(snapshot(entry, &before), snapshot(entry, &prepared.seo)));
    outbox
        .record(
            transaction,
            tenant,
            modules_common::caller::actor(principal),
            crate::events::subject(entry_id),
            &event,
        )
        .await?;
    Ok(true)
}

/// Bỏ mọi dòng SEO của mục `entry_id` (mục đang bị xoá, cùng transaction). Liên kết file được gỡ khi event xoá tới.
pub(crate) async fn unlink_entry(transaction: &TenantTx, entry_id: Uuid) -> Result<(), Error> {
    transaction.delete::<SeoRow>().filter(SeoRow::ENTRY_ID.eq(entry_id)).exec().await?;
    Ok(())
}

// ---- kiểm đầu vào -----------------------------------------------------------------------------------------------

/// Mã lỗi của `files` khi file không có hay người gọi không được xem (không phân biệt hai trường hợp).
pub(crate) const FILE_NOT_FOUND: &str = "files.file_not_found";

pub(crate) fn check_input(input: SeoInput) -> Result<Seo, Error> {
    let mut problems = Vec::new();
    let meta_title =
        check_text("meta_title", &input.meta_title, META_TITLE_MAX_LENGTH, &mut problems);
    let meta_description = check_text(
        "meta_description",
        &input.meta_description,
        META_DESCRIPTION_MAX_LENGTH,
        &mut problems,
    );
    let canonical_url = check_canonical(&input.canonical_url, &mut problems);
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    Ok(Seo {
        meta_title,
        meta_description,
        canonical_url,
        noindex: input.noindex,
        og_file_id: input.og_file_id,
        featured_file_id: input.featured_file_id,
    })
}

/// Chữ hiển thị trong `<title>` / `<meta>` và kết quả tìm kiếm: bỏ khoảng trắng đầu cuối, tối đa `max` ký tự, không ký
/// tự điều khiển (cả xuống dòng) hay ký tự vô hình (đảo chiều chữ, độ rộng 0…) dùng để giả mạo hiển thị.
fn check_text(
    field: &'static str,
    raw: &str,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    let text = raw.trim();
    if text.chars().count() > max {
        problems.push(
            FieldError::new(field, "length", "must be at most {max_length} characters")
                .with_param("max_length", max),
        );
    }
    if text.chars().any(|c| {
        c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') || redirects_check::is_invisible(c)
    }) {
        problems.push(FieldError::new(
            field,
            "format",
            "must not contain control characters, line breaks or invisible characters",
        ));
    }
    text.to_owned()
}

/// Địa chỉ chuẩn: rỗng (địa chỉ của chính mục), hay đúng luật đích chuyển hướng; lưu dạng đã chuẩn hoá.
fn check_canonical(raw: &str, problems: &mut Vec<FieldError>) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    match redirects_check::check_target(raw) {
        Ok(target) => target.url,
        Err(TargetProblem::Invalid) => {
            problems.push(FieldError::new(
                "canonical_url",
                "format",
                "must be a path starting with a single `/` or an `http://` / `https://` address, without spaces, `\\` or control characters",
            ));
            String::new()
        }
        Err(TargetProblem::TooLong) => {
            problems.push(
                FieldError::new("canonical_url", "length", "must be at most {max_bytes} bytes")
                    .with_param("max_bytes", URL_MAX_BYTES),
            );
            String::new()
        }
    }
}

/// `content_type` (có thể kèm tham số `; …`) là một kiểu trong [`IMAGE_TYPES`].
pub(crate) fn is_image(content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    IMAGE_TYPES.contains(&essence.as_str())
}

pub(crate) fn file_not_found(field: &'static str) -> FieldError {
    FieldError::new(field, "not_found", "must be the id of a file you may see")
}

pub(crate) fn not_an_image(field: &'static str) -> FieldError {
    FieldError::new(field, "not_image", "must be a PNG, JPEG, GIF, WebP or AVIF image")
}

pub(crate) fn files_unavailable() -> Error {
    Error::unavailable(
        "content.files_unavailable",
        "Images cannot be set: the files module is not running on this server.",
    )
}

pub(crate) fn record_key(entry_id: Uuid) -> Result<RecordKey, Error> {
    RecordKey::new(RECORD_KIND, entry_id)
}

fn draft_of(rows: &[SeoRow]) -> Seo {
    rows.iter().find(|row| row.stage == STAGE_DRAFT).map(Seo::of).unwrap_or_default()
}

fn entry_seo(rows: &[SeoRow], version: Timestamp) -> EntrySeo {
    EntrySeo {
        draft: draft_of(rows),
        published: rows.iter().find(|row| row.stage == STAGE_PUBLISHED).map(Seo::of),
        version,
    }
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) const ENTRY_SEO_CHANGED: EventInfo = EventInfo::of::<EntrySeoChanged>(
    "The SEO fields or images of a post or page draft were changed.",
)
.about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![ENTRY_SEO_CHANGED]
}

/// SEO of a draft, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SeoSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub meta_title: String,
    pub meta_description: String,
    pub canonical_url: String,
    pub noindex: bool,
    pub og_file_id: Option<Uuid>,
    pub featured_file_id: Option<Uuid>,
}

/// Payload of `content.entry_seo_changed`: the draft SEO `before` and `after` the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntrySeoChanged(pub Change<SeoSnapshot>);

impl Event for EntrySeoChanged {
    const NAME: &'static str = "content.entry_seo_changed";
}

fn snapshot(entry: &Entry, seo: &Seo) -> SeoSnapshot {
    SeoSnapshot {
        org_id: entry.org_id,
        meta_title: seo.meta_title.clone(),
        meta_description: seo.meta_description.clone(),
        canonical_url: seo.canonical_url.clone(),
        noindex: seo.noindex,
        og_file_id: seo.og_file_id,
        featured_file_id: seo.featured_file_id,
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn kiem_kieu_anh() {
        assert!(is_image("image/png"));
        assert!(is_image("IMAGE/JPEG; charset=binary"));
        assert!(!is_image("image/svg+xml"));
        assert!(!is_image("text/html"));
        assert!(!is_image(""));
    }

    #[test]
    fn kiem_chu_seo() {
        let mut problems = Vec::new();
        assert_eq!(check_text("meta_title", "  Tiêu đề  ", 300, &mut problems), "Tiêu đề");
        assert!(problems.is_empty());
        check_text("meta_title", "a\u{202E}b", 300, &mut problems);
        check_text("meta_title", "a\nb", 300, &mut problems);
        check_text("meta_title", &"x".repeat(301), 300, &mut problems);
        let codes: Vec<&str> = problems.iter().map(|problem| problem.code.as_ref()).collect();
        assert_eq!(codes, ["format", "format", "length"]);
    }
}
