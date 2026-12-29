//! Chuyển hướng làm tay (`content_redirect`): một đường dẫn cũ của website (theo khách và ngôn ngữ) trả 301 / 302 /
//! 307 / 308 tới một đường dẫn trong site hay một URL `http(s)`, hoặc 410 (đã gỡ hẳn).
//!
//! - Nguồn chuẩn hoá ([`redirects_check::normalize_path`]) nên `/a/`, `/a?x=1`, `/a` là một: không trùng được.
//! - Đích kiểm chống open redirect / chèn header ([`redirects_check::check_target`]).
//! - Không vòng lặp, không chuỗi dài quá `MAX_CHAIN` chuyển hướng liên tiếp, xét cả hai phạm vi (`redirects_chain.rs`). Mọi thay đổi chuyển hướng của một khách
//!   chạy lần lượt (dòng khoá `content_redirect_lock`) nên hai chuyển hướng trỏ vào nhau ghi cùng lúc không cùng qua
//!   bước kiểm.
//! - [`RedirectService::lookup`] tra "nguồn → đích" cho endpoint công khai (C12) dùng sau.
//! - Chuyển hướng máy chủ tự ghi (`source = auto`, khi địa chỉ đã đăng đổi hay thôi đăng) ở `redirects_auto.rs`; người
//!   quản trị sửa / xoá chúng như chuyển hướng tay. Sửa một chuyển hướng tự động thì nó thành chuyển hướng tay (máy
//!   chủ không đụng tới nữa); tạo chuyển hướng tay ở nguồn đang có chuyển hướng tự động thì thay nó.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::addresses::{AddressBook, Mounts, without_language};
use crate::config;
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ};
use crate::redirects_chain;
use crate::redirects_check::{self, PATH_MAX_BYTES, Target, TargetProblem, URL_MAX_BYTES};
use crate::restrictions;
use crate::restrictions_hold;
use crate::scope;

/// Mã trạng thái nhận được. 410: địa chỉ đã gỡ hẳn, không có đích.
pub(crate) const STATUSES: [i32; 5] = [301, 302, 307, 308, 410];
pub(crate) const GONE: i32 = 410;

/// Chuyển hướng người quản trị làm (hay đã sửa).
pub(crate) const MANUAL: &str = "manual";
/// Chuyển hướng máy chủ tự ghi cho một mục (`redirects_auto.rs`).
pub(crate) const AUTO: &str = "auto";
/// Phạm vi địa chỉ của website: chuyển hướng tay và địa chỉ của trang.
pub(crate) const SITE: &str = "site";
/// Phạm vi địa chỉ của bài viết (`/<slug>`): website đặt chúng dưới tiền tố bài viết của nó (`addresses.rs`), nên bài viết
/// `/a` và trang `/a` là hai địa chỉ khác nhau.
pub(crate) const POSTS: &str = "post";
/// Phạm vi địa chỉ của chuyên mục (`/<slug>`, dưới tiền tố chuyên mục).
pub(crate) const CATEGORIES: &str = "category";
/// Phạm vi địa chỉ của thẻ (`/<slug>`, dưới tiền tố thẻ).
pub(crate) const TAGS: &str = "tag";

/// Who made a redirect: `manual` (an editor) or `auto` (the server, when a published address changed or was taken
/// down; it always points straight to the current address of the entry, category or tag, or is 410). Editing an `auto` redirect makes it
/// `manual`: the server leaves it alone from then on.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RedirectSource {
    Manual,
    Auto,
}

impl RedirectSource {
    /// Từ cột `source` (chỉ ghi [`MANUAL`] / [`AUTO`]).
    pub(crate) fn stored(value: &str) -> Self {
        if value == AUTO { RedirectSource::Auto } else { RedirectSource::Manual }
    }
}

/// Which addresses a redirect is for: `site` (an address of the website, as readers request it), or `post`, `category` or
/// `tag` (the address of a post, a category or a tag, `/<slug>`, which the website puts under its own prefix for them).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RedirectScope {
    Site,
    Post,
    Category,
    Tag,
}

impl RedirectScope {
    /// Từ cột `scope` (chỉ ghi [`SITE`] và các phạm vi có tiền tố).
    pub(crate) fn stored(value: &str) -> Self {
        match value {
            POSTS => RedirectScope::Post,
            CATEGORIES => RedirectScope::Category,
            TAGS => RedirectScope::Tag,
            _ => RedirectScope::Site,
        }
    }
}

/// Một chuyển hướng. Riêng của module.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_redirect", scope = tenant)]
pub(crate) struct Redirect {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    pub locale: String,
    /// Đường dẫn nguồn đã chuẩn hoá; duy nhất theo (khách, ngôn ngữ).
    pub from_path: String,
    /// Đích như trả trong `Location` (chỉ ASCII); `None` khi 410.
    pub to_url: Option<String>,
    /// Đích chuẩn hoá khi nằm trong site, để đi theo chuỗi; `None` khi đích là site khác hay 410.
    pub to_path: Option<String>,
    pub status_code: i32,
    pub created_at: Timestamp,
    /// Đổi mỗi lần sửa; cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
    /// [`MANUAL`] hay [`AUTO`].
    pub source: String,
    /// [`SITE`], [`POSTS`], [`CATEGORIES`] hay [`TAGS`]; nguồn duy nhất theo (khách, ngôn ngữ, phạm vi).
    pub scope: String,
    /// Mục có địa chỉ cũ này (chỉ chuyển hướng tự động; chỉ giữ ID).
    pub entry_id: Option<Uuid>,
    /// Chuyên mục / thẻ có địa chỉ cũ này (chỉ chuyển hướng tự động; chỉ giữ ID).
    pub term_id: Option<Uuid>,
}

/// Dòng khoá của khách: thay đổi chuyển hướng khoá dòng này trước nên chạy lần lượt.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_redirect_lock", scope = tenant)]
pub(crate) struct RedirectLock {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
}

// ---- event ----------------------------------------------------------------------------------------------------

pub(crate) const REDIRECT_CREATED: EventInfo =
    EventInfo::of::<RedirectCreated>("A redirect was created.").about_unit();
pub(crate) const REDIRECT_UPDATED: EventInfo =
    EventInfo::of::<RedirectUpdated>("A redirect was changed.").about_unit();
pub(crate) const REDIRECT_DELETED: EventInfo =
    EventInfo::of::<RedirectDeleted>("A redirect was deleted.").about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![REDIRECT_CREATED, REDIRECT_UPDATED, REDIRECT_DELETED]
}

/// A redirect, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RedirectSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub locale: String,
    pub from_path: String,
    /// `null` for 410.
    pub to_url: Option<String>,
    pub status_code: i32,
    #[schema(inline)]
    pub source: RedirectSource,
    #[schema(inline)]
    pub scope: RedirectScope,
    /// For `auto`: the entry whose old address this is.
    pub entry_id: Option<Uuid>,
    /// For `auto`: the category or tag whose old address this is.
    pub term_id: Option<Uuid>,
}

/// Payload of `content.redirect_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RedirectCreated(pub Change<RedirectSnapshot>);
impl Event for RedirectCreated {
    const NAME: &'static str = "content.redirect_created";
}

/// Payload of `content.redirect_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RedirectUpdated(pub Change<RedirectSnapshot>);
impl Event for RedirectUpdated {
    const NAME: &'static str = "content.redirect_updated";
}

/// Payload of `content.redirect_deleted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct RedirectDeleted(pub Change<RedirectSnapshot>);
impl Event for RedirectDeleted {
    const NAME: &'static str = "content.redirect_deleted";
}

pub(crate) fn subject(id: Uuid) -> Option<String> {
    Some(format!("content.redirect:{id}"))
}

pub(crate) fn snapshot(redirect: &Redirect) -> RedirectSnapshot {
    RedirectSnapshot {
        org_id: redirect.org_id,
        locale: redirect.locale.clone(),
        from_path: redirect.from_path.clone(),
        to_url: redirect.to_url.clone(),
        status_code: redirect.status_code,
        source: RedirectSource::stored(&redirect.source),
        scope: RedirectScope::stored(&redirect.scope),
        entry_id: redirect.entry_id,
        term_id: redirect.term_id,
    }
}

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<autoxide_kernel::db::Col<Redirect, Uuid>> = None;

// ---- service --------------------------------------------------------------------------------------------------

/// Chuyển hướng mới, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct NewRedirect {
    /// `None`: ngôn ngữ mặc định của khách.
    pub locale: Option<String>,
    pub from_path: String,
    /// Bắt buộc trừ khi 410; 410 thì không được có.
    pub to_url: Option<String>,
    pub status_code: i32,
    /// Nút tổ chức (website) của chuyển hướng; `None`: nút duy nhất người tạo được quản lý (gốc khi toàn khách). C16.
    pub org_id: Option<Uuid>,
}

/// Thay đổi chuyển hướng: trường `None` giữ nguyên. Đổi sang 410 thì đích cũ tự bỏ; đổi từ 410 sang mã khác thì
/// phải gửi `to_url`.
#[derive(Debug, Clone, Default)]
pub(crate) struct RedirectChanges {
    pub locale: Option<String>,
    pub from_path: Option<String>,
    pub to_url: Option<String>,
    pub status_code: Option<i32>,
}

pub(crate) struct RedirectService {
    outbox: Outbox,
    /// Ngôn ngữ và tiền tố của các website: địa chỉ đầy đủ của chuyển hướng có phạm vi.
    book: AddressBook,
}

impl RedirectService {
    pub(crate) fn new(outbox: Outbox, book: AddressBook) -> Self {
        RedirectService { outbox, book }
    }

    /// Tạo chuyển hướng. Nguồn đã có chuyển hướng: `content.redirect_exists`; vòng / chuỗi dài: 409.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewRedirect,
    ) -> Result<Redirect, Error> {
        let mut problems = Vec::new();
        let locale = self.check_locale(tenant, input.locale.as_deref(), &mut problems).await?;
        let from_path = check_from(&input.from_path, &mut problems);
        let status_code = check_status(input.status_code, &mut problems);
        let target = input.to_url.as_deref().and_then(|raw| check_to(raw, &mut problems));
        check_pair(status_code, input.to_url.is_some(), &mut problems);
        let (Some(locale), Some(from_path), true) = (locale, from_path, problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let target = target.map(|target| in_language(target, &locale));
        let org = scope::unit_for_new(tenant, principal, &CONTENT_MANAGE, input.org_id).await?;
        let now = Timestamp::now();
        let redirect = Redirect {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            locale,
            from_path,
            to_url: target.as_ref().map(|target| target.url.clone()),
            to_path: target.and_then(|target| target.path),
            status_code,
            created_at: now,
            updated_at: now,
            source: MANUAL.to_owned(),
            scope: SITE.to_owned(),
            entry_id: None,
            term_id: None,
        };
        let mounts = self.book.mounts(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &CONTENT_MANAGE, scope::target(org)).await?;
        lock(&transaction, tenant).await?;
        self.ensure_not_held(&transaction, tenant, principal, &mounts, &redirect).await?;
        // Tay thắng tự động: chuyển hướng tự động đang ở nguồn này bị thay (trước khi kiểm chuỗi, để nó không tính).
        self.replace_auto(&transaction, tenant, principal, &redirect).await?;
        redirects_chain::check(&transaction, &redirect, &mounts).await?;
        // Unique index quyết nguồn trùng (khoá ở trên đã làm các lần ghi đi lần lượt; index vẫn là chốt cuối).
        transaction.insert(redirect.clone()).exec().await.map_err(conflict)?;
        let event = RedirectCreated(Change::created(snapshot(&redirect)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(redirect.id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(redirect_id = %redirect.id, status = redirect.status_code, "content redirect created");
        Ok(redirect)
    }

    /// Một trang danh sách, mới nhất trước trừ khi request nói khác; `locale` lọc theo ngôn ngữ.
    /// Chỉ chuyển hướng trong phạm vi `content.read` của người gọi (index `(tenant_id, org_id, id)`).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        locale: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Redirect>, Error> {
        let scope = principal.scope(&CONTENT_READ, Redirect::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<Redirect>().filter(scope);
        if let Some(locale) = locale {
            find = find.filter(Redirect::LOCALE.eq(locale.to_owned()));
        }
        find.page(Redirect::ID, page).await
    }

    /// Ngoài phạm vi `content.read`: như không có (`content.redirect_not_found`).
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Redirect, Error> {
        let read = tenant.db().read();
        let redirect = read
            .find::<Redirect>()
            .filter(Redirect::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, &CONTENT_READ, redirect.org_id, || not_found(id)).await?;
        Ok(redirect)
    }

    /// Tra chuyển hướng của đường dẫn `path` (dạng bất kỳ: có query, `/` cuối, `%XX`…) trong ngôn ngữ `locale`, phạm
    /// vi `scope` ([`SITE`]: địa chỉ của website; [`POSTS`], [`CATEGORIES`], [`TAGS`]: địa chỉ `/<slug>` đã bỏ tiền tố
    /// của loại đó). Đường dẫn sai dạng hay không có chuyển hướng: `None`. Không kiểm permission: endpoint công khai
    /// (C12) và tool MCP gọi, mỗi nơi tự kiểm. Chỉ trả chuyển hướng; trang đang công khai ở cùng địa chỉ thắng chuyển
    /// hướng là việc của người gọi.
    pub(crate) async fn lookup(
        &self,
        tenant: &TenantContext,
        scope: &str,
        locale: &str,
        path: &str,
    ) -> Result<Option<Redirect>, Error> {
        let Some(path) = redirects_check::normalize_path(path) else {
            return Ok(None);
        };
        if path.len() > PATH_MAX_BYTES {
            return Ok(None);
        }
        tenant
            .db()
            .read()
            .find::<Redirect>()
            .filter(Redirect::LOCALE.eq(locale.to_owned()))
            .filter(Redirect::SCOPE.eq(scope.to_owned()))
            .filter(Redirect::FROM_PATH.eq(path))
            .one()
            .await
    }

    /// Như [`lookup`](Self::lookup) cho người quản trị (tool `find_redirect`): chuyển hướng ngoài phạm vi
    /// `content.read` của người gọi báo như không có.
    pub(crate) async fn find_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        scope: &str,
        locale: &str,
        path: &str,
    ) -> Result<Option<Redirect>, Error> {
        let Some(found) = self.lookup(tenant, scope, locale, path).await? else { return Ok(None) };
        let readable =
            crate::scope::allows(principal, &tenant.db().read(), &CONTENT_READ, found.org_id)
                .await?;
        Ok(readable.then_some(found))
    }

    /// Ngôn ngữ cho tra cứu: ngôn ngữ gửi lên, hay ngôn ngữ mặc định của khách.
    pub(crate) async fn lookup_locale(
        &self,
        tenant: &TenantContext,
        locale: Option<&str>,
    ) -> Result<String, Error> {
        match locale {
            Some(locale) => Ok(locale.trim().to_owned()),
            None => Ok(self.book.locales().for_tenant(tenant).await?.default_locale().to_owned()),
        }
    }

    /// Sửa chuyển hướng. `expected`: phiên bản đã đọc (`If-Match`); người khác sửa trước thì 412.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: RedirectChanges,
        expected: Option<Timestamp>,
    ) -> Result<Redirect, Error> {
        // Kiểm từng trường gửi lên trước khi mở transaction (đọc cài đặt ngôn ngữ của khách ở ngoài transaction).
        let mut problems = Vec::new();
        let locale = match &changes.locale {
            Some(locale) => self.check_locale(tenant, Some(locale), &mut problems).await?,
            None => None,
        };
        let from_path = changes.from_path.as_deref().map(|raw| check_from(raw, &mut problems));
        let status_code = changes.status_code.map(|status| check_status(status, &mut problems));
        let target = changes.to_url.as_deref().map(|raw| check_to(raw, &mut problems));
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let mounts = self.book.mounts(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        lock(&transaction, tenant).await?;
        let before = transaction
            .find::<Redirect>()
            .filter(Redirect::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        scope::write(principal, &transaction, &CONTENT_MANAGE, before.org_id, || not_found(id))
            .await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        // Ghép thay đổi vào bản hiện tại rồi kiểm cặp mã / đích một lần nữa trên kết quả.
        let status_code = status_code.unwrap_or(before.status_code);
        let language = locale.unwrap_or_else(|| before.locale.clone());
        let (to_url, to_path) = match target {
            // Địa chỉ dưới một tiền tố (chuyển hướng tự động của bài) không mang tiền tố ngôn ngữ: `/en` ở đó là slug của bài.
            Some(Some(target)) if before.scope == SITE => {
                let target = in_language(target, &language);
                (Some(target.url), target.path)
            }
            Some(Some(target)) => (Some(target.url), target.path),
            // Lỗi của `to_url` đã báo ở trên; nhánh này không tới.
            Some(None) => (None, None),
            None if status_code == GONE => (None, None),
            None => (before.to_url.clone(), before.to_path.clone()),
        };
        check_pair(status_code, to_url.is_some(), &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let merged = Redirect {
            locale: language,
            from_path: from_path.flatten().unwrap_or_else(|| before.from_path.clone()),
            to_url,
            to_path,
            status_code,
            updated_at: Timestamp::now(),
            // Người quản trị sửa: từ nay là chuyển hướng tay, máy chủ không viết lại nó nữa.
            source: MANUAL.to_owned(),
            entry_id: None,
            term_id: None,
            ..before.clone()
        };
        // Không đổi gì (PATCH rỗng hay gửi lại đúng giá trị cũ): không ghi, không phát event, phiên bản giữ nguyên
        // (chuyển hướng tự động vẫn là tự động).
        let unchanged = Redirect {
            updated_at: before.updated_at,
            source: before.source.clone(),
            entry_id: before.entry_id,
            term_id: before.term_id,
            ..merged.clone()
        };
        if unchanged == before {
            return Ok(before);
        }
        restrictions::keep_redirect(&transaction, &before).await?;
        self.ensure_not_held(&transaction, tenant, principal, &mounts, &merged).await?;
        self.replace_auto(&transaction, tenant, principal, &merged).await?;
        redirects_chain::check(&transaction, &merged, &mounts).await?;
        let mut update = transaction
            .update::<Redirect>()
            .set(Redirect::LOCALE, merged.locale.clone())
            .set(Redirect::FROM_PATH, merged.from_path.clone())
            .set(Redirect::TO_URL, merged.to_url.clone())
            .set(Redirect::TO_PATH, merged.to_path.clone())
            .set(Redirect::STATUS_CODE, merged.status_code)
            .set(Redirect::UPDATED_AT, merged.updated_at)
            .set(Redirect::SOURCE, merged.source.clone())
            .set(Redirect::ENTRY_ID, merged.entry_id)
            .set(Redirect::TERM_ID, merged.term_id)
            .filter(Redirect::ID.eq(id));
        if let Some(expected) = expected {
            update = update.filter(Redirect::UPDATED_AT.eq(expected));
        }
        let changed = update.returning().await.map_err(conflict)?;
        let Some(after) = changed.into_iter().next() else {
            return Err(version::changed());
        };
        let event = RedirectUpdated(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá chuyển hướng; địa chỉ cũ thôi chuyển hướng. Xoá không tạo được vòng hay chuỗi dài hơn, nhưng vẫn khoá như
    /// khi sửa để bản ghi trong event là đúng bản bị xoá (không phải bản trước một lần sửa đang chạy).
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        lock(&transaction, tenant).await?;
        let before = transaction
            .find::<Redirect>()
            .filter(Redirect::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        scope::write(principal, &transaction, &CONTENT_MANAGE, before.org_id, || not_found(id))
            .await?;
        restrictions::keep_redirect(&transaction, &before).await?;
        let mut delete = transaction.delete::<Redirect>().filter(Redirect::ID.eq(id));
        if let Some(expected) = expected {
            delete = delete.filter(Redirect::UPDATED_AT.eq(expected));
        }
        if delete.exec().await? == 0 {
            return Err(version::changed());
        }
        let event = RedirectDeleted(Change::deleted(snapshot(&before)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Chuyển hướng tay `row` sắp ghi không đặt ở địa chỉ của mục đang bị ẩn vì lý do pháp lý (`restrictions_hold.rs`).
    async fn ensure_not_held(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        mounts: &Mounts,
        row: &Redirect,
    ) -> Result<(), Error> {
        let addresses = mounts.full(&row.scope, &row.from_path);
        let wanted = addresses.into_iter().map(|address| (address, None)).collect();
        restrictions_hold::ensure_free(transaction, principal, mounts, &row.locale, &wanted)
            .await?;
        restrictions_hold::ensure_redirect(transaction, tenant, mounts, row).await
    }

    /// Chuyển hướng tay `row` sắp ghi: xoá chuyển hướng TỰ ĐỘNG khác đang ở cùng nguồn (cùng ngôn ngữ, phạm vi), kèm
    /// event. Chuyển hướng tay khác ở đó thì để unique index báo `content.redirect_exists`.
    async fn replace_auto(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        row: &Redirect,
    ) -> Result<(), Error> {
        let found = transaction
            .find::<Redirect>()
            .filter(Redirect::LOCALE.eq(row.locale.clone()))
            .filter(Redirect::SCOPE.eq(row.scope.clone()))
            .filter(Redirect::FROM_PATH.eq(row.from_path.clone()))
            .filter(Redirect::SOURCE.eq(AUTO.to_owned()))
            .one()
            .await?;
        let Some(found) = found.filter(|found| found.id != row.id) else {
            return Ok(());
        };
        // Địa chỉ của website là chung cả khách: chuyển hướng tự động của mục ở nút người gọi không quản lý (nhánh
        // khác) không bị thay — báo như nguồn đã có chuyển hướng.
        if !scope::allows(principal, transaction, &CONTENT_MANAGE, found.org_id).await? {
            return Err(redirect_exists());
        }
        transaction.delete::<Redirect>().filter(Redirect::ID.eq(found.id)).exec().await?;
        let event = RedirectDeleted(Change::deleted(snapshot(&found)));
        self.outbox
            .record(transaction, tenant, Actor::from(principal), subject(found.id), &event)
            .await?;
        Ok(())
    }

    /// Ngôn ngữ của chuyển hướng: bỏ trống thì mặc định của khách; sai dạng thì ghi lỗi; ngoài danh sách của khách
    /// thì `content.locale_not_allowed` (như khi tạo mục). Trả `Ok(None)` khi đã ghi lỗi vào `problems`.
    async fn check_locale(
        &self,
        tenant: &TenantContext,
        given: Option<&str>,
        problems: &mut Vec<FieldError>,
    ) -> Result<Option<String>, Error> {
        let locales = self.book.locales().for_tenant(tenant).await?;
        let locale = given.map_or(locales.default_locale(), str::trim).to_owned();
        if !config::is_locale(&locale) {
            problems.push(FieldError::new(
                "locale",
                "format",
                "must be a language code such as `vi` or `en-US`",
            ));
            return Ok(None);
        }
        if !locales.allows(&locale) {
            return Err(locales.not_allowed(&locale));
        }
        Ok(Some(locale))
    }
}

/// Khoá thay đổi chuyển hướng của khách: đảm bảo dòng khoá có rồi giữ khoá hàng tới hết transaction (PostgreSQL
/// `FOR UPDATE`; SQLite ghi tuần tự sẵn).
pub(crate) async fn lock(transaction: &TenantTx, tenant: &TenantContext) -> Result<(), Error> {
    let row = RedirectLock { id: Uuid::now_v7(), tenant_id: TenantKey::new(tenant.id()) };
    transaction.insert(row).on_conflict_do_nothing([RedirectLock::TENANT_ID.key()]).exec().await?;
    transaction.find::<RedirectLock>().for_update().one().await?;
    Ok(())
}

// ---- kiểm dữ liệu vào -----------------------------------------------------------------------------------------

fn check_from(raw: &str, problems: &mut Vec<FieldError>) -> Option<String> {
    let Some(path) = redirects_check::normalize_path(raw) else {
        problems.push(FieldError::new(
            "from_path",
            "format",
            "must be a path starting with `/`, without `\\`, control characters, `.` or `..` segments, or a broken `%`",
        ));
        return None;
    };
    if path.len() > PATH_MAX_BYTES {
        problems.push(
            FieldError::new("from_path", "length", "must be at most {max_bytes} bytes")
                .with_param("max_bytes", PATH_MAX_BYTES),
        );
        return None;
    }
    Some(path)
}

fn check_to(raw: &str, problems: &mut Vec<FieldError>) -> Option<Target> {
    match redirects_check::check_target(raw) {
        Ok(target) => Some(target),
        Err(TargetProblem::Invalid) => {
            problems.push(FieldError::new(
                "to_url",
                "format",
                "must be a path starting with a single `/` or an `http://` / `https://` address, without spaces, `\\` or control characters",
            ));
            None
        }
        Err(TargetProblem::TooLong) => {
            problems.push(
                FieldError::new("to_url", "length", "must be at most {max_bytes} bytes")
                    .with_param("max_bytes", URL_MAX_BYTES),
            );
            None
        }
    }
}

/// Đích trong site của chuyển hướng ngôn ngữ `locale`, lưu không kèm tiền tố của chính ngôn ngữ đó: website thêm nó lúc trả
/// (`Address::target`), và phép chặn vòng so được với nguồn.
fn in_language(target: Target, locale: &str) -> Target {
    match target.path {
        Some(path) => Target {
            url: without_language(locale, &target.url),
            path: Some(without_language(locale, &path)),
        },
        None => target,
    }
}

fn check_status(status: i32, problems: &mut Vec<FieldError>) -> i32 {
    if !STATUSES.contains(&status) {
        problems.push(FieldError::new(
            "status_code",
            "invalid",
            "must be 301, 302, 307, 308 or 410",
        ));
    }
    status
}

/// 410 không có đích; mã khác bắt buộc có đích.
fn check_pair(status: i32, has_target: bool, problems: &mut Vec<FieldError>) {
    if !STATUSES.contains(&status) {
        return;
    }
    if status == GONE && has_target {
        problems.push(FieldError::new("to_url", "not_allowed", "must be omitted for 410 (gone)"));
    } else if status != GONE && !has_target {
        problems.push(FieldError::new(
            "to_url",
            "required",
            "is required unless the status is 410",
        ));
    }
}

/// Lỗi trùng của `content_redirect`: chỉ một unique index (nguồn theo ngôn ngữ và phạm vi).
fn conflict(error: Error) -> Error {
    if is_unique_violation(&error) { redirect_exists() } else { error }
}

fn redirect_exists() -> Error {
    Error::conflict(
        "content.redirect_exists",
        "A redirect from this address already exists in this language; change it instead.",
    )
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("content.redirect_not_found", "There is no redirect `{id}`.")
        .with_param("id", id)
}
