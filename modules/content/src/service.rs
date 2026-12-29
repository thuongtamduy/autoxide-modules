//! Service: MỌI luật nằm ở đây. Handler REST và tool MCP chỉ lấy dữ liệu vào, kiểm permission, gọi một hàm, nên hai
//! đường cho cùng kết quả.
//!
//! Mỗi hàm nhận `TenantContext` của khách và truy vấn qua `tenant.db()`: handle đó tự lọc theo khách. Đọc qua
//! `read()`, ghi qua một transaction `begin_write()` ngắn, ghi luôn event — thay đổi và dòng audit cùng có hoặc cùng
//! không.

use autoxide_kernel::access::{Principal, Recheck};
use autoxide_kernel::db::{Queries as _, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Delivered, Event as _, EventHandler, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde_json::Value;
use uuid::Uuid;

use crate::addresses::{AddressBook, Mounts};
use crate::api::{Content, PublishedEntry, TermInfo};
use crate::authors;
use crate::canonical::Websites;
use crate::config::LocaleResolver;
pub(crate) use crate::entity::{Entry, EntryListing};
use crate::entries_write::{Addresses, draft};
use crate::events;
pub(crate) use crate::events::snapshot;
use crate::held_files::HeldFiles;
use crate::images::FilesApi;
use crate::moved_units;
use crate::permissions::CONTENT_READ;
use crate::publish;
use crate::revisions::{self, Save};
use crate::service_check::check_changes;
pub(crate) use crate::service_check::check_new;
use crate::slug;
use crate::tree;

/// "Không có cột chủ" cho `Principal::scope` (quyền theo người tạo của module là permission riêng, `ai_label.rs`).
pub(crate) const NO_OWNER: Option<autoxide_kernel::db::Col<EntryListing, Uuid>> = None;

/// Loại mục.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Post,
    Page,
}

impl EntryKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            EntryKind::Post => "post",
            EntryKind::Page => "page",
        }
    }
}

pub(crate) const TITLE_MAX_LENGTH: usize = 200;
pub(crate) const EXCERPT_MAX_LENGTH: usize = 1000;
/// Số lần thử lại khi slug tự sinh bị request khác giành mất giữa lúc chọn và lúc ghi.
const SLUG_RETRIES: usize = 20;
/// Số lô ứng viên (mỗi lô `modules_common::slug::BATCH`) `free_slug` thử trước khi bỏ cuộc.
const SLUG_BATCHES: u32 = 50;

/// Dữ liệu mục mới, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct NewEntry {
    pub kind: EntryKind,
    /// `None`: dùng ngôn ngữ mặc định của khách.
    pub locale: Option<String>,
    pub title: String,
    pub slug: Option<String>,
    pub excerpt: Option<String>,
    /// Thân bài JSON ProseMirror / Tiptap; `None` là thân bài trống.
    pub body: Option<Value>,
    /// Nút tổ chức (website) của mục; `None`: nút duy nhất người tạo được ghi (gốc khi có quyền toàn khách). C16.
    pub org_id: Option<Uuid>,
}

/// Bộ lọc danh sách mục.
#[derive(Debug, Clone, Default)]
pub(crate) struct EntryFilter {
    pub kind: Option<EntryKind>,
    /// Chỉ các trang con trực tiếp của trang này.
    pub parent_id: Option<Uuid>,
    /// Chữ tìm trong tiêu đề / tóm tắt, ĐÃ chuẩn hoá bằng `search::query` (`None`: không lọc).
    pub q: Option<String>,
    /// Chỉ mục của đúng nút này (trong phạm vi đọc của người gọi).
    pub org_id: Option<Uuid>,
    /// Chỉ mục mà website của nó không hiện một chuyên mục, thẻ hay tác giả đang gắn (`moved_units.rs`); ở `org_id` và các nút dưới.
    pub lost_links: bool,
}

/// Thay đổi một mục: trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct EntryChanges {
    pub title: Option<String>,
    pub slug: Option<String>,
    pub excerpt: Option<String>,
    pub body: Option<Value>,
}

// Service không giữ database: database thuộc khách của từng lần gọi.
pub(crate) struct EntryService {
    outbox: Outbox,
    /// Ngôn ngữ và tiền tố địa chỉ của các website (`addresses.rs`).
    book: AddressBook,
    /// Website theo khoá (`content.sites`), cho module khác hỏi qua `Content::site` (M9).
    sites: std::sync::Arc<crate::sites::SiteDirectory>,
    /// Địa chỉ các website của khách: canonical trỏ chính mục đi theo địa chỉ của nó (`canonical.rs`).
    websites: std::sync::Arc<Websites>,
    /// Module `files` của core: lúc đăng, mọi ảnh phải đang công khai (`images.rs`).
    files: FilesApi,
    /// Giữ ảnh của thân bài khi tài khoản người tải lên bị xoá (`held_files.rs`).
    held: HeldFiles,
    /// Kiểm lại quyền của người hẹn khi lịch chạy (`schedules_run.rs`).
    recheck: Option<Recheck>,
}

impl EntryService {
    /// Với cấu hình mặc định của module (ngôn ngữ `vi`, `en`), không có cài đặt theo khách.
    #[cfg(test)]
    pub(crate) fn new(outbox: Outbox) -> Self {
        Self::with_book(outbox, AddressBook::plain(None))
    }

    pub(crate) fn with_book(outbox: Outbox, book: AddressBook) -> Self {
        let sites = std::sync::Arc::new(crate::sites::SiteDirectory::new(None));
        let websites = std::sync::Arc::new(Websites::unset(book.clone()));
        EntryService {
            outbox,
            book,
            sites,
            websites,
            files: None,
            held: HeldFiles::default(),
            recheck: None,
        }
    }

    /// Nhận ra canonical trỏ chính mục bằng địa chỉ các website `websites`.
    pub(crate) fn with_websites(mut self, websites: std::sync::Arc<Websites>) -> Self {
        self.websites = websites;
        self
    }

    pub(crate) fn websites(&self) -> &Websites {
        &self.websites
    }

    /// Luật địa chỉ ở cấp đầu của khách. Đọc cài đặt: gọi ngoài transaction.
    pub(crate) async fn top_level(&self, tenant: &TenantContext) -> Result<slug::TopLevel, Error> {
        let locales = self.locales().for_tenant(tenant).await?;
        let mounts = self.book.mounts(tenant).await?;
        let theirs = self.websites.neighbours().locales(tenant).await?;
        Ok(slug::TopLevel {
            locales: locales.list().iter().cloned().chain(theirs).collect(),
            posts: mounts.posts_at_root(),
            prefixes: mounts.prefixes(),
            taken: self.websites.neighbours().taken(tenant).await?,
        })
    }

    /// Nơi nội dung của khách được gắn, ở mọi website. Đọc cài đặt: gọi ngoài transaction.
    pub(crate) async fn mounts(&self, tenant: &TenantContext) -> Result<Mounts, Error> {
        self.book.mounts(tenant).await
    }

    /// Dùng `sites` (cài đặt `content.sites` của khách) cho `Content::site`.
    pub(crate) fn with_sites(mut self, sites: std::sync::Arc<crate::sites::SiteDirectory>) -> Self {
        self.sites = sites;
        self
    }

    /// Kiểm ảnh lúc đăng bằng module `files` (có thể vắng mặt).
    pub(crate) fn with_files(mut self, files: FilesApi) -> Self {
        self.files = files;
        self
    }

    /// Giữ ảnh của thân bài bằng `held`.
    pub(crate) fn with_held(mut self, held: HeldFiles) -> Self {
        self.held = held;
        self
    }

    pub(crate) fn held(&self) -> &HeldFiles {
        &self.held
    }

    pub(crate) fn files(&self) -> &FilesApi {
        &self.files
    }

    /// Kiểm lại quyền của người hẹn bằng `recheck` khi lịch đăng / gỡ chạy.
    pub(crate) fn with_recheck(mut self, recheck: Recheck) -> Self {
        self.recheck = Some(recheck);
        self
    }

    pub(crate) fn recheck(&self) -> Option<&Recheck> {
        self.recheck.as_ref()
    }

    /// Outbox của module, cho các phần của service ở file khác (`publish.rs`).
    pub(crate) fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// Ngôn ngữ cho phép theo khách, cho các phần của service ở file khác (`translations.rs`).
    pub(crate) fn locales(&self) -> &LocaleResolver {
        self.book.locales()
    }

    /// Tạo bản nháp. Không gửi `slug` thì làm từ tiêu đề và, nếu đã có mục cùng loại, cùng ngôn ngữ dùng nó, thêm
    /// `-2`, `-3`…; slug do người dùng đặt mà trùng: `content.slug_taken`. Không gửi `locale` thì dùng ngôn ngữ mặc
    /// định của khách; ngôn ngữ ngoài danh sách: `content.locale_not_allowed`.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewEntry,
    ) -> Result<Entry, Error> {
        self.create_at(tenant, principal, input, None).await
    }

    /// Như [`create`](Self::create), đặt trang mới dưới trang `parent` (chỉ trang có cha: cùng ngôn ngữ, tối đa
    /// [`tree::MAX_DEPTH`] cấp).
    pub(crate) async fn create_under(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewEntry,
        parent: Uuid,
    ) -> Result<Entry, Error> {
        self.create_at(tenant, principal, input, Some(parent)).await
    }

    async fn create_at(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewEntry,
        parent: Option<Uuid>,
    ) -> Result<Entry, Error> {
        if parent.is_some() && input.kind != EntryKind::Page {
            return Err(tree::only_pages());
        }
        let locales = self.locales().for_tenant(tenant).await?;
        let mut entry = draft(tenant, principal, &input, parent, &locales)?;
        let permission = crate::ai_label::create_permission(principal);
        entry.org_id =
            crate::scope::unit_for_new(tenant, principal, permission, input.org_id).await?;
        let auto_slug = input.slug.is_none();
        let base_slug = entry.slug.clone();
        let top = self.top_level(tenant).await?;
        let reserved = top.reserved(&entry.kind, parent.is_some());
        for _ in 0..SLUG_RETRIES {
            if auto_slug {
                // Slug tự sinh trùng mã ngôn ngữ (tiêu đề "VI") coi như đã có người dùng: thành `vi-2`.
                entry.slug = self.free_slug(tenant, &entry, &base_slug, &reserved).await?;
            }
            let transaction = tenant.db().begin_write().await?;
            // Unique index quyết, không phải câu đọc ở `free_slug`: hai request cùng lúc không thể cùng qua.
            if let Err(error) =
                self.insert_new(&transaction, tenant, principal, &top, &mut entry).await
            {
                if auto_slug && is_unique_violation(&error) {
                    // Request khác vừa giành slug này: bỏ giao dịch (trên PostgreSQL nó đã hỏng) rồi chọn lại.
                    let _ = transaction.rollback().await;
                    continue;
                }
                return Err(slug_conflict(error, &entry.slug));
            }
            transaction.commit().await?;
            tracing::info!(entry_id = %entry.id, kind = %entry.kind, "content entry created");
            self.held.hold_body(tenant, principal, entry.id, &entry.body, None).await;
            return Ok(entry);
        }
        Err(slug_taken(&base_slug))
    }

    /// Slug tự sinh còn trống đầu tiên: `base`, `base-2`, `base-3`… cho cùng khách, loại, ngôn ngữ. Hỏi từng lô ứng
    /// viên bằng một truy vấn theo index unique.
    pub(crate) async fn free_slug(
        &self,
        tenant: &TenantContext,
        entry: &Entry,
        base: &str,
        reserved: &[String],
    ) -> Result<String, Error> {
        for batch in 0..SLUG_BATCHES {
            let candidates = slug::candidates(base, batch);
            // Kết quả dẫn tới ghi nên đọc bản mới nhất (`read_latest`), không đọc bản sao có thể trễ.
            let taken: Vec<String> = tenant
                .db()
                .read_latest()
                .find::<EntryListing>()
                .filter(EntryListing::KIND.eq(entry.kind.clone()))
                .filter(EntryListing::LOCALE.eq(entry.locale.clone()))
                .filter(EntryListing::SLUG.is_in(candidates.clone()))
                .select((EntryListing::SLUG,))
                .all()
                .await?
                .into_iter()
                .map(|(slug,): (String,)| slug)
                .collect();
            if let Some(free) = candidates.into_iter().find(|candidate| {
                !taken.contains(candidate) && !slug::is_locale_code(candidate, reserved)
            }) {
                return Ok(free);
            }
        }
        // 1000 mục cùng một tiêu đề: coi như trùng thật, để người dùng đặt slug tay.
        Err(slug_taken(base))
    }

    /// Một trang danh sách, mới nhất trước trừ khi request nói khác, theo `filter` (loại, trang cha, chữ tìm).
    pub(crate) async fn list_filtered(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &EntryFilter,
        page: &PageRequest,
    ) -> Result<Page<EntryListing>, Error> {
        // Phạm vi `content.read` của người gọi (nút + nhánh): index `(tenant_id, org_id, id)`.
        let scope = || principal.scope(&CONTENT_READ, EntryListing::ORG_ID, NO_OWNER);
        // `read()` trả một handle tạm; giữ nó trong biến để `find` (mượn handle) sống đủ lâu — luật mượn của Rust.
        let read = tenant.db().read();
        // `EntryListing`: không đọc cột `body`.
        let mut find = read.find::<EntryListing>().filter(scope()?);
        match filter.org_id {
            _ if filter.lost_links => {
                find =
                    find.filter(moved_units::filter(&read, tenant, filter.org_id, &scope).await?);
            }
            Some(org) => find = find.filter(EntryListing::ORG_ID.eq(org)),
            None => {}
        }
        if let Some(kind) = filter.kind {
            // Index `(tenant_id, kind, id)` phục vụ; không lọc thì `(tenant_id, id)`.
            find = find.filter(EntryListing::KIND.eq(kind.as_str().to_owned()));
        }
        if let Some(parent) = filter.parent_id {
            // Index `(tenant_id, parent_id, id)` phục vụ (con của một trang đều là trang nên lọc loại thêm không tốn).
            find = find.filter(EntryListing::PARENT_ID.eq(Some(parent)));
        }
        if let Some(q) = &filter.q {
            find = find.filter(crate::search::ENTRIES.matches(&read, Some(q)).await?);
        }
        find.page(EntryListing::ID, page).await
    }

    /// Mục `id`. Không có (hay của khách khác): `content.entry_not_found`.
    /// Ngoài phạm vi `content.read` của người gọi: cũng `content.entry_not_found` (không lộ mục tồn tại).
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Entry, Error> {
        let read = tenant.db().read();
        let entry = read
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        crate::scope::read(principal, &read, &CONTENT_READ, entry.org_id, || not_found(id)).await?;
        Ok(entry)
    }

    /// Sửa mục `id`. `expected`: phiên bản đọc được (`If-Match`); người khác sửa trước thì 412 `precondition_failed`.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: EntryChanges,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        self.update_saving(tenant, principal, id, changes, expected, Save::Auto).await
    }

    /// Như [`update`](Self::update); `save` nói lưu phiên bản thế nào (`revisions.rs`), cùng transaction.
    pub(crate) async fn update_saving(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: EntryChanges,
        expected: Option<Timestamp>,
        save: Save<'_>,
    ) -> Result<Entry, Error> {
        let checked = check_changes(&changes)?;
        let top = match &checked.slug {
            Some(_) => Some(self.top_level(tenant).await?),
            None => None,
        };
        let addresses = match &checked.slug {
            Some(_) => Some(self.websites.load(tenant).await?),
            None => None,
        };
        // Hai mục trao slug cho nhau chờ nhau ở index duy nhất: database huỷ một bên, bên đó chạy lại (như `terms.rs`).
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let around = Addresses { top: top.as_ref(), sites: addresses.as_ref() };
            let checked = checked.clone();
            let (before, after) = self
                .update_in(&transaction, tenant, principal, id, checked, expected, save, around)
                .await?;
            if after.is_some() {
                transaction.commit().await?;
            }
            Ok((before, after))
        };
        let (before, after) = tenant.db().write_with_retry(attempt).await?;
        let Some(after) = after else { return Ok(before) };
        if after.body != before.body {
            self.held.hold_body(tenant, principal, id, &after.body, Some(&before.body)).await;
        }
        Ok(after)
    }

    /// Xoá hẳn mục `id`. `expected` như [`update`](Self::update).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Trang: khoá cây trước (không ai đặt trang con mới dưới nó giữa lúc đếm và lúc xoá).
        tree::lock_if_page(&transaction, tenant, id).await?;
        // Khoá dòng: lệnh đăng / gỡ đồng thời chờ, nên trạng thái trong event là trạng thái lúc xoá.
        let before = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // `content.delete`, hay `content.delete_own` với bản nháp của mình (`ai_label.rs`).
        crate::ai_label::require_delete(&transaction, principal, &before).await?;
        // Phiên bản trước luật cây: người cầm bản cũ nhận 412 như mọi việc khác, không phải 409.
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        if before.restricted {
            // Xoá là bỏ luôn 451 ở địa chỉ và thứ luật bắt giữ.
            return Err(crate::restrictions::entry_restricted(id));
        }
        if before.kind == EntryKind::Page.as_str() {
            // Còn trang con thì không xoá: mất cả nhánh do nhầm là mất nhiều hơn người dùng định.
            tree::ensure_no_children(&transaction, id).await?;
        }
        let mut delete = transaction.delete::<Entry>().filter(Entry::ID.eq(id));
        if let Some(expected) = expected {
            delete = delete.filter(Entry::UPDATED_AT.eq(expected));
        }
        if delete.exec().await? == 0 {
            return Err(version::changed());
        }
        // Gỡ tác giả khỏi mục vừa xoá (cùng transaction, không để dòng nối mồ côi).
        authors::detach_entry(&transaction, id).await?;
        // Dòng nối mục ↔ term cùng bị xoá trong transaction này: không để dòng mồ côi.
        crate::terms::unlink_entry(&transaction, id).await?;
        // Các phiên bản đã lưu của mục đi cùng mục.
        revisions::delete_for_entry(&transaction, id).await?;
        // Lịch đăng / gỡ của mục đi cùng mục (job còn chờ thấy không còn lịch thì bỏ qua).
        crate::schedules::delete_for_entry(&transaction, id).await?;
        // SEO của mục đi cùng; liên kết file được gỡ khi event xoá tới (`seo.rs`).
        crate::seo::unlink_entry(&transaction, id).await?;
        // Nhãn AI và yêu cầu duyệt của mục đi cùng.
        crate::ai_label::delete_for_entry(&transaction, id).await?;
        // Mục đang đăng: bản đã đăng đi cùng (người đọc không còn thấy), kèm event gỡ mang địa chỉ đã đăng.
        self.take_down_deleted(&transaction, tenant, principal, &before).await?;
        let event = events::EntryDeleted(Change::deleted(snapshot(&before)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::subject(id), &event)
            .await?;
        // Ảnh của mục thôi công khai, trừ ảnh bản ghi khác còn dùng (`closing.rs`).
        crate::closing::queue(&transaction, tenant, id).await?;
        transaction.commit().await?;
        self.held.closer().settle_now(tenant, Actor::from(principal), id).await;
        Ok(())
    }
}

/// Event của chính module làm đổi thân bài mà mục hay bản đã đăng dùng: gỡ ảnh không còn dùng (`held_files.rs`). Handler
/// lỗi thì event được gửi lại, chạy lại an toàn.
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`; macro biến nó thành hàm
// trả future đóng hộp.
#[autoxide_kernel::async_trait]
impl EventHandler for EntryService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(entry_id) = events::subject_id(event, "content.entry:") else { return Ok(()) };
        let principal = modules_common::caller::doer(&event.actor, event.tenant.id());
        self.held.settle_body(&event.tenant, &principal, entry_id, &[]).await
    }
}

/// Event mà [`EntryService`] nghe để đối chiếu ảnh của thân bài.
pub(crate) fn watched_events() -> [&'static str; 5] {
    [
        events::EntryUpdated::NAME,
        events::EntryDeleted::NAME,
        publish::EntryPublished::NAME,
        publish::EntryUnpublished::NAME,
        publish::EntryArchived::NAME,
    ]
}

#[autoxide_kernel::async_trait]
impl Content for EntryService {
    async fn entry_exists(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let found = tenant.db().read().find::<Entry>().filter(Entry::ID.eq(id)).count().await?;
        Ok(found > 0)
    }

    async fn entry_unit(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<Uuid>, Error> {
        let found = tenant
            .db()
            .read_latest()
            .find::<EntryListing>()
            .filter(EntryListing::ID.eq(id))
            .one()
            .await?;
        Ok(found.map(|entry| entry.org_id))
    }

    async fn site(
        &self,
        tenant: &TenantContext,
        site: crate::api::SiteChoice<'_>,
    ) -> Result<crate::api::SiteScope, Error> {
        use crate::api::{SiteAddresses, SiteScope, SiteUnits};
        // Khoá lạ / sai dạng / nút đã mất là "không có website" với module khác (nó tự báo lỗi của nó).
        match self.sites.resolve(tenant, site).await {
            Ok(site) => {
                let addresses = SiteAddresses::from(self.book.site(tenant, site.as_ref()).await?);
                let main = self.websites.main_url(tenant).await?;
                Ok(match site {
                    Some(site) => SiteScope::Units(SiteUnits {
                        key: site.key,
                        url: site.url.or(main),
                        org_id: site.org,
                        units: site.chain,
                        addresses,
                    }),
                    None => SiteScope::Tenant(addresses),
                })
            }
            Err(error)
                if error.code() == "content.site_not_found"
                    || error.code() == "content.site_invalid" =>
            {
                Ok(SiteScope::Unknown)
            }
            Err(error) => Err(error),
        }
    }

    async fn websites(&self, tenant: &TenantContext) -> Result<Vec<crate::api::Website>, Error> {
        self.websites.listed(tenant).await
    }

    fn keep_addresses(&self, owner: std::sync::Arc<dyn crate::api::AddressOwner>) {
        self.websites.neighbours().add(owner);
    }

    async fn pages_at(
        &self,
        tenant: &TenantContext,
        paths: &[String],
        drafts_of: Option<&Principal>,
    ) -> Result<Vec<crate::api::PageAt>, Error> {
        let locales = self.locales().for_tenant(tenant).await?;
        crate::neighbours::pages_at(tenant, locales.list(), paths, drafts_of).await
    }

    async fn published_entries(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<PublishedEntry>, Error> {
        // Ngôn ngữ khách đã tắt không còn trên website: bỏ, như endpoint công khai.
        let locales = self.locales().for_tenant(tenant).await?;
        publish::published_entries(tenant, ids, locales.list()).await
    }

    async fn terms(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        locale: &str,
    ) -> Result<Vec<TermInfo>, Error> {
        let locales = self.locales().for_tenant(tenant).await?.matching(locale);
        crate::terms::terms_in_locale(tenant, ids, &locales).await
    }

    async fn children_of_categories_in(
        &self,
        tenant: &TenantContext,
        parent_ids: &[Uuid],
        locale: &str,
        limit_per_parent: u32,
        units: Option<&[Uuid]>,
    ) -> Result<Vec<TermInfo>, Error> {
        let locales = self.locales().for_tenant(tenant).await?.matching(locale);
        crate::terms::children_of_categories(tenant, parent_ids, &locales, limit_per_parent, units)
            .await
    }
}

pub(crate) fn slug_conflict(error: Error, slug: &str) -> Error {
    if is_unique_violation(&error) { slug_taken(slug) } else { error }
}

pub(crate) fn slug_taken(slug: &str) -> Error {
    Error::conflict(
        "content.slug_taken",
        "Another entry of the same kind and language already uses the slug `{slug}`.",
    )
    .with_param("slug", slug)
}

// `code` là hợp đồng với client và là i18n key: câu tiếng Anh ở đây là mặc định, bản tiếng Việt ở `locales/vi.json`.
pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("content.entry_not_found", "There is no entry `{id}`.").with_param("id", id)
}
