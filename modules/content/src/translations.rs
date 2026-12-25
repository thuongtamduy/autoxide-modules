//! Bản dịch: mỗi bản dịch là một mục riêng (slug, trạng thái, lịch sử riêng), nối với các bản khác bằng
//! `translation_group_id`. Mỗi nhóm tối đa một mục mỗi ngôn ngữ — unique index `(tenant_id, translation_group_id,
//! locale)` quyết, nên hai request cùng dịch sang một ngôn ngữ chỉ một qua.
//!
//! Không bao giờ rơi về ngôn ngữ khác: hỏi một ngôn ngữ mà nhóm không có bản thì là không có (endpoint công khai trả 404).
//!
//! Trang con: bản dịch nằm dưới bản dịch (cùng ngôn ngữ) của trang cha; cha chưa có bản dịch ở ngôn ngữ đó thì 409
//! `content.parent_not_translated` — dịch trang cha trước. Sau khi tạo, cây mỗi ngôn ngữ độc lập (chuyển trang không
//! kéo bản dịch theo). Đăng theo luật cây trang: cha (bản dịch) chưa đăng thì `content.parent_not_published`.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::entity::{Entry, EntryListing};
use crate::events::{self, EntryCreated};
use crate::http::stored_body;
use crate::permissions::{CONTENT_READ, CONTENT_WRITE};
use crate::publish::{self, DRAFT, PUBLISHED};
use crate::revisions;
use crate::service::{
    EntryKind, EntryService, NewEntry, check_new, not_found, slug_taken, snapshot,
};
use crate::tree;

/// Số lần thử lại khi slug tự sinh bị request khác giành mất giữa lúc chọn và lúc ghi (như khi tạo mục).
const SLUG_RETRIES: usize = 20;
/// Số lần đọc lại mục gốc khi nó bị sửa đúng lúc đang dịch.
const SOURCE_RETRIES: usize = 5;

/// Chỉ vài cột của `content_entry`: để tra nhóm bản dịch (và nút) của nhiều mục mà không đọc cả dòng. Chỉ đọc.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry", scope = tenant)]
pub(crate) struct EntryGroup {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub translation_group_id: Uuid,
    /// Nút (website) của mục (C16).
    pub org_id: Uuid,
}

/// Bản dịch mới, chưa kiểm. Trường `None` chép từ mục gốc (riêng `slug`: làm từ tiêu đề như khi tạo mục).
#[derive(Debug, Clone)]
pub(crate) struct NewTranslation {
    pub locale: String,
    pub title: Option<String>,
    pub slug: Option<String>,
    pub excerpt: Option<String>,
    pub body: Option<Value>,
}

impl EntryService {
    /// Tạo bản dịch của mục `source_id` sang `input.locale`: một mục nháp mới cùng nhóm, chép tiêu đề, tóm tắt, thân
    /// bài (trường gửi kèm thì thay). Ngôn ngữ phải được cho phép (`content.locale_not_allowed`); nhóm đã có bản ở
    /// ngôn ngữ đó (kể cả chính mục gốc): 409 `content.translation_exists`. Slug theo luật tạo mục: không gửi thì làm từ
    /// tiêu đề, trùng thì thêm `-2`, `-3`…; gửi mà trùng: `content.slug_taken`.
    pub(crate) async fn create_translation(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        source_id: Uuid,
        input: NewTranslation,
    ) -> Result<Entry, Error> {
        for _ in 0..SOURCE_RETRIES {
            // Khoá mục gốc rồi mới chờ slug: nhập file ghi nhiều mục trong một transaction có thể chờ ngược lại. Database huỷ
            // một bên, bên đó chạy lại.
            let attempt = || self.translate_once(tenant, principal, source_id, input.clone());
            if let Some(entry) = tenant.db().write_with_retry(attempt).await? {
                self.held().hold_body(tenant, principal, entry.id, &entry.body, None).await;
                tracing::info!(
                    entry_id = %entry.id, source_id = %source_id, locale = %entry.locale,
                    "content translation created"
                );
                return Ok(entry);
            }
        }
        Err(version::changed())
    }

    /// Một lần thử của [`create_translation`](Self::create_translation). `None`: mục gốc đổi giữa lúc chép chữ của nó và
    /// lúc khoá. Chữ chép đi và nhãn AI chép theo phải cùng một trạng thái, không thì chữ AI có thể mang nhãn `none`.
    async fn translate_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        source_id: Uuid,
        input: NewTranslation,
    ) -> Result<Option<Entry>, Error> {
        // Kết quả dẫn tới ghi: đọc bản mới nhất. Nhóm và cha đọc lại trong transaction (sau khoá) bên dưới.
        let source = tenant
            .db()
            .read_latest()
            .find::<Entry>()
            .filter(Entry::ID.eq(source_id))
            .one()
            .await?
            .ok_or_else(|| not_found(source_id))?;
        // Kiểm sớm (trước khi kiểm dữ liệu vào, chọn slug): mục gốc ngoài phạm vi báo như không có; lệnh ghi kiểm lại
        // trong transaction.
        crate::scope::early(
            principal,
            &tenant.db().read_latest(),
            &CONTENT_WRITE,
            source.org_id,
            || not_found(source_id),
        )
        .await?;
        if source.restricted {
            // Bản dịch chép nguyên nội dung đang bị ẩn thành một mục đăng được.
            return Err(crate::restrictions::entry_restricted(source_id));
        }
        let kind =
            if source.kind == EntryKind::Page.as_str() { EntryKind::Page } else { EntryKind::Post };
        let locales = self.locales().for_tenant(tenant).await?;
        let auto_slug = input.slug.is_none();
        let new = NewEntry {
            kind,
            locale: Some(input.locale),
            title: input.title.unwrap_or_else(|| source.title.clone()),
            slug: input.slug,
            excerpt: Some(input.excerpt.unwrap_or_else(|| source.excerpt.clone())),
            // Thân bài gốc đã qua bộ kiểm khi lưu; kiểm lại cùng bộ kiểm để bản dịch theo đúng luật hiện hành.
            body: Some(input.body.unwrap_or_else(|| stored_body(&source))),
            // Bản dịch luôn ở nút (website) của mục gốc.
            org_id: Some(source.org_id),
        };
        let checked = check_new(&new, &locales)?;
        if !locales.allows(&checked.locale) {
            return Err(locales.not_allowed(&checked.locale));
        }
        let now = Timestamp::now();
        let search_folded = crate::search::entry_key(&checked.title, &checked.excerpt);
        let mut entry = Entry {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: source.org_id,
            kind: kind.as_str().to_owned(),
            locale: checked.locale,
            title: checked.title,
            slug: checked.slug,
            parent_id: None,
            path: String::new(),
            excerpt: checked.excerpt,
            body: checked.body.json,
            word_count: checked.body.word_count,
            reading_time_minutes: checked.body.reading_time_minutes,
            status: DRAFT.to_owned(),
            has_unpublished_changes: false,
            published_at: None,
            created_by: Some(principal.user_id()),
            created_at: now,
            updated_at: now,
            // Đặt lại trong transaction từ dòng gốc đã khoá.
            translation_group_id: source.translation_group_id,
            search_folded,
            restricted: false,
        };
        let base_slug = entry.slug.clone();
        let top = self.top_level(tenant).await?;
        let reserved = top.reserved(&entry.kind, source.parent_id.is_some()).to_vec();
        for _ in 0..SLUG_RETRIES {
            if auto_slug {
                entry.slug = self.free_slug(tenant, &entry, &base_slug, &reserved).await?;
            }
            let transaction = tenant.db().begin_write().await?;
            if kind == EntryKind::Page {
                // Thứ tự khoá cố định (cây rồi dòng): trang cha của bản dịch không bị chuyển / đổi slug / xoá giữa lúc
                // đọc địa chỉ của nó và lúc ghi.
                tree::lock_tree(&transaction, tenant).await?;
            }
            // Khoá dòng gốc: lệnh gỡ khỏi nhóm đồng thời phải chờ, nên bản dịch vào đúng nhóm hiện tại của mục gốc.
            let current = transaction
                .find::<Entry>()
                .filter(Entry::ID.eq(source_id))
                .for_update()
                .one()
                .await?
                .ok_or_else(|| not_found(source_id))?;
            // `content.write` ở nút của mục gốc (bản dịch ở cùng nút); ngoài phạm vi đọc: 404 như không có.
            crate::scope::write(principal, &transaction, &CONTENT_WRITE, current.org_id, || {
                not_found(source_id)
            })
            .await?;
            if current.updated_at != source.updated_at {
                transaction.rollback().await?;
                return Ok(None);
            }
            entry.org_id = current.org_id;
            entry.translation_group_id = current.translation_group_id;
            if translation_in(&transaction, current.translation_group_id, &entry.locale).await? {
                return Err(translation_exists(&entry.locale));
            }
            (entry.parent_id, entry.path) = match current.parent_id {
                None => (None, tree::path_under(None, &entry.slug)),
                Some(parent) => {
                    let translated = translated_parent(&transaction, parent, &entry.locale).await?;
                    // Cùng kiểm như tạo trang dưới cha: là trang, cùng ngôn ngữ, còn chỗ thêm một cấp.
                    let parent = tree::parent_for_new_page(
                        &transaction,
                        translated,
                        &entry.locale,
                        entry.org_id,
                    )
                    .await?;
                    (Some(parent.id), tree::path_under(Some(&parent.path), &entry.slug))
                }
            };
            top.check(&entry.kind, entry.parent_id.is_some(), &entry.slug)?;
            if entry.parent_id.is_some() {
                top.check_paths([entry.path.as_str()])?;
            }
            // Unique index quyết (nhóm + ngôn ngữ, và slug), không phải các câu đọc trên.
            if let Err(error) = transaction.insert(entry.clone()).exec().await {
                if !is_unique_violation(&error) {
                    return Err(error);
                }
                // PostgreSQL đã hỏng transaction sau lỗi: bỏ nó, hỏi lại trên kết nối ghi xem index nào chặn.
                let _ = transaction.rollback().await;
                if self.translation_taken(tenant, &entry).await? {
                    return Err(translation_exists(&entry.locale));
                }
                if auto_slug {
                    // Request khác vừa giành slug này: chọn lại.
                    continue;
                }
                return Err(slug_taken(&entry.slug));
            }
            // Nhãn AI: ít nhất nhãn của mục gốc (dịch nội dung AI vẫn là nội dung AI); agent dịch thì `ai_generated`.
            crate::ai_label::on_create(
                &transaction,
                tenant,
                principal,
                entry.id,
                entry.org_id,
                Some(source_id),
            )
            .await?;
            // Như mọi mục mới (C9): bản lưu đầu tiên của bản dịch, cùng transaction.
            revisions::record(
                &transaction,
                tenant,
                &entry,
                revisions::Reason::Created,
                entry.created_by,
                now,
            )
            .await?;
            let event = EntryCreated(Change::created(snapshot(&entry)));
            self.outbox()
                .record(
                    &transaction,
                    tenant,
                    modules_common::caller::actor(principal),
                    events::subject(entry.id),
                    &event,
                )
                .await?;
            transaction.commit().await?;
            return Ok(Some(entry));
        }
        Err(slug_taken(&base_slug))
    }

    /// Các bản trong nhóm bản dịch của mục `id` (gồm chính nó), theo trang keyset. Mục không có: 404.
    pub(crate) async fn list_translations(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<EntryListing>, Error> {
        let read = tenant.db().read();
        let entry = read
            .find::<EntryGroup>()
            .filter(EntryGroup::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        crate::scope::read(principal, &read, &CONTENT_READ, entry.org_id, || not_found(id)).await?;
        // Bản dịch ở cùng nút với mục gốc; vẫn lọc theo phạm vi đọc để không lộ bản nào nằm ngoài (dữ liệu sửa tay).
        let scope =
            principal.scope(&CONTENT_READ, EntryListing::ORG_ID, crate::service::NO_OWNER)?;
        // Index `(tenant_id, translation_group_id, id)` phục vụ.
        read.find::<EntryListing>()
            .filter(EntryListing::TRANSLATION_GROUP_ID.eq(entry.translation_group_id))
            .filter(scope)
            .page(EntryListing::ID, page)
            .await
    }

    /// Gỡ mục `id` khỏi nhóm bản dịch: nó sang một nhóm mới của riêng nó, các bản còn lại giữ nguyên nhóm cũ. Mục đang
    /// đăng cần thêm `content.publish` (liên kết ngôn ngữ trên website đổi ngay). `expected` như `If-Match`. Đổi phiên
    /// bản của mục. Mục vốn đứng một mình: trả nguyên mục, không ghi gì.
    pub(crate) async fn detach_translation(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng, kiểm quyền đăng (mục đang đăng) rồi phiên bản — cùng luật như đổi chuyên mục / tác giả.
        publish::lock_for_live_change(&transaction, principal, id, expected).await?;
        let before = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        let members = transaction
            .find::<EntryGroup>()
            .filter(EntryGroup::TRANSLATION_GROUP_ID.eq(before.translation_group_id))
            .count()
            .await?;
        if members <= 1 {
            transaction.rollback().await?;
            return Ok(before);
        }
        let changed = transaction
            .update::<Entry>()
            .set(Entry::TRANSLATION_GROUP_ID, Uuid::now_v7())
            .set(Entry::UPDATED_AT, Timestamp::now())
            .filter(Entry::ID.eq(id))
            .returning()
            .await?;
        let after = changed.into_iter().next().ok_or_else(|| not_found(id))?;
        let event = TranslationDetached {
            org_id: after.org_id,
            entry_id: id,
            kind: after.kind.clone(),
            locale: after.locale.clone(),
            previous_group_id: before.translation_group_id,
            translation_group_id: after.translation_group_id,
            published: after.status == PUBLISHED,
        };
        self.outbox()
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                events::subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Nhóm của `entry` đã có bản ở ngôn ngữ của nó chưa, đọc trên kết nối ghi (không qua bản sao đọc): ngay sau một
    /// lần ghi bị unique index từ chối, phải thấy dòng vừa thắng.
    async fn translation_taken(
        &self,
        tenant: &TenantContext,
        entry: &Entry,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let taken = translation_in(&transaction, entry.translation_group_id, &entry.locale).await?;
        transaction.rollback().await?;
        Ok(taken)
    }
}

/// Nhóm `group` đã có mục ở ngôn ngữ `locale` chưa (index unique của nhóm phục vụ).
async fn translation_in(
    transaction: &autoxide_kernel::db::TenantTx,
    group: Uuid,
    locale: &str,
) -> Result<bool, Error> {
    let count = transaction
        .find::<EntryListing>()
        .filter(EntryListing::TRANSLATION_GROUP_ID.eq(group))
        .filter(EntryListing::LOCALE.eq(locale.to_owned()))
        .count()
        .await?;
    Ok(count > 0)
}

/// Bản dịch ở ngôn ngữ `locale` của trang cha `parent` (trong transaction đã khoá cây). Không có: 409
/// `content.parent_not_translated`.
async fn translated_parent(
    transaction: &autoxide_kernel::db::TenantTx,
    parent: Uuid,
    locale: &str,
) -> Result<Uuid, Error> {
    let group = transaction.find::<EntryGroup>().filter(EntryGroup::ID.eq(parent)).one().await?;
    // Cha luôn còn (không xoá được trang còn con); thiếu là dữ liệu hỏng: báo như cha chưa có bản dịch.
    let Some(group) = group else {
        return Err(parent_not_translated(parent, locale));
    };
    let translated = transaction
        .find::<EntryListing>()
        .filter(EntryListing::TRANSLATION_GROUP_ID.eq(group.translation_group_id))
        .filter(EntryListing::LOCALE.eq(locale.to_owned()))
        .one()
        .await?;
    translated.map(|row| row.id).ok_or_else(|| parent_not_translated(parent, locale))
}

/// Nhóm bản dịch của các mục `ids` (mục không có hay của khách khác: không có trong kết quả). Một truy vấn; người gọi
/// giữ `ids` dưới giới hạn tham số (500).
pub(crate) async fn groups_of(
    tenant: &TenantContext,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Uuid>, Error> {
    let rows = tenant
        .db()
        .read()
        .find::<EntryGroup>()
        .filter(EntryGroup::ID.is_in(ids.to_vec()))
        .all()
        .await?;
    Ok(rows.into_iter().map(|row| (row.id, row.translation_group_id)).collect())
}

// `code` là hợp đồng với client và là i18n key; bản tiếng Việt ở `locales/vi.json`.
fn translation_exists(locale: &str) -> Error {
    Error::conflict(
        "content.translation_exists",
        "This entry already has a version in `{locale}`; edit that one instead.",
    )
    .with_param("locale", locale)
}

fn parent_not_translated(parent_id: Uuid, locale: &str) -> Error {
    Error::conflict(
        "content.parent_not_translated",
        "The parent page `{parent_id}` has no `{locale}` translation yet; translate it first.",
    )
    .with_param("parent_id", parent_id)
    .with_param("locale", locale)
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) const TRANSLATION_DETACHED: EventInfo = EventInfo::of::<TranslationDetached>(
    "A post or page was taken out of its translation group; the other translations stay linked.",
)
.about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![TRANSLATION_DETACHED]
}

/// Payload of `content.translation_detached`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TranslationDetached {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    /// The entry taken out of its group.
    pub entry_id: Uuid,
    /// `post` or `page`.
    pub kind: String,
    /// Language of the entry.
    pub locale: String,
    /// The group it was in; the other translations stay in it.
    pub previous_group_id: Uuid,
    /// Its new group, of its own.
    pub translation_group_id: Uuid,
    /// Whether the entry is published: if so, the language links of the published members of both groups changed.
    pub published: bool,
}

impl Event for TranslationDetached {
    const NAME: &'static str = "content.translation_detached";
}
