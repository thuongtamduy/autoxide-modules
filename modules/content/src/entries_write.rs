//! Ghi một mục TRONG transaction của bên gọi: một lệnh REST ghi một mục (`service.rs`), file CSV ghi cả file trong một transaction
//! (`sheets/`). Mọi luật ghi (quyền, địa chỉ, phiên bản, nhãn AI, event) ở đây nên hai đường cho cùng kết quả.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::config::Locales;
use crate::entity::{Entry, EntryListing};
use crate::events::{self, snapshot};
use crate::publish;
use crate::revisions::{self, Save};
use crate::service::{EntryService, NewEntry, not_found, slug_conflict};
use crate::service_check::{CheckedChanges, check_new};
use crate::slug;
use crate::tree;

/// Thứ chỉ cần khi slug đổi, đọc trước transaction (cài đặt của khách).
#[derive(Clone, Copy, Default)]
pub(crate) struct Addresses<'a> {
    pub top: Option<&'a slug::TopLevel>,
    pub sites: Option<&'a crate::canonical::Addresses>,
}

/// Dòng của mục mới từ dữ liệu vào đã kiểm, chưa có nút (`org_id`) và địa chỉ.
pub(crate) fn draft(
    tenant: &TenantContext,
    principal: &Principal,
    input: &NewEntry,
    parent: Option<Uuid>,
    locales: &Locales,
) -> Result<Entry, Error> {
    let checked = check_new(input, locales)?;
    if !locales.allows(&checked.locale) {
        return Err(locales.not_allowed(&checked.locale));
    }
    let now = Timestamp::now();
    let search_folded = crate::search::entry_key(&checked.title, &checked.excerpt);
    Ok(Entry {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: Uuid::nil(),
        kind: input.kind.as_str().to_owned(),
        locale: checked.locale,
        title: checked.title,
        slug: checked.slug,
        parent_id: parent,
        path: String::new(),
        excerpt: checked.excerpt,
        body: checked.body.json,
        word_count: checked.body.word_count,
        reading_time_minutes: checked.body.reading_time_minutes,
        status: publish::DRAFT.to_owned(),
        has_unpublished_changes: false,
        published_at: None,
        created_by: Some(principal.user_id()),
        created_at: now,
        updated_at: now,
        // Mục mới chưa là bản dịch của mục nào: một nhóm bản dịch mới của riêng nó (`translations.rs`).
        translation_group_id: Uuid::now_v7(),
        search_folded,
        restricted: false,
    })
}

impl EntryService {
    /// Ghi mục mới `entry` (từ [`draft`], đã có nút và slug) kèm nhãn AI, phiên bản đầu, event. Slug trùng: lỗi unique của database,
    /// bên gọi đổi thành `slug_taken` hay chọn slug khác.
    pub(crate) async fn insert_new(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        top: &slug::TopLevel,
        entry: &mut Entry,
    ) -> Result<(), Error> {
        let parent = entry.parent_id;
        // `content.write` hay `content.write_own` ở nút của mục (`ai_label.rs`): kiểm ở service, trong transaction
        // (nút đang khoá → `org_frozen`), để REST và MCP cùng luật.
        crate::ai_label::require_create(transaction, principal, entry.org_id, parent.is_some())
            .await?;
        top.check(&entry.kind, parent.is_some(), &entry.slug)?;
        entry.path = match parent {
            None => tree::path_under(None, &entry.slug),
            Some(parent) => {
                // Khoá cây: trang cha không bị chuyển / đổi slug / xoá giữa lúc đọc địa chỉ của nó và lúc ghi.
                tree::lock_tree(transaction, tenant).await?;
                // Trang cha cùng ngôn ngữ, cùng nút (website) với trang mới.
                let parent =
                    tree::parent_for_new_page(transaction, parent, &entry.locale, entry.org_id)
                        .await?;
                tree::path_under(Some(&parent.path), &entry.slug)
            }
        };
        if parent.is_some() {
            top.check_paths([entry.path.as_str()])?;
        }
        transaction.insert(entry.clone()).exec().await?;
        crate::ai_label::on_create(transaction, tenant, principal, entry.id, entry.org_id, None)
            .await?;
        revisions::record(
            transaction,
            tenant,
            entry,
            revisions::Reason::Created,
            entry.created_by,
            entry.created_at,
        )
        .await?;
        let event = events::EntryCreated(Change::created(snapshot(entry)));
        self.outbox()
            .record(
                transaction,
                tenant,
                modules_common::caller::actor(principal),
                events::subject(entry.id),
                &event,
            )
            .await?;
        Ok(())
    }

    /// Sửa mục `id`. Trả mục trước khi sửa và sau khi sửa; `None`: không trường nào đổi nên không ghi gì. `around` bắt buộc khi
    /// `checked` có slug.
    #[expect(
        clippy::too_many_arguments,
        reason = "mọi thứ một lệnh sửa cần, đã kiểm và đọc trước transaction"
    )]
    pub(crate) async fn update_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        mut checked: CheckedChanges,
        expected: Option<Timestamp>,
        save: Save<'_>,
        around: Addresses<'_>,
    ) -> Result<(Entry, Option<Entry>), Error> {
        if checked.slug.is_some() {
            // Đổi slug của trang đổi địa chỉ của cả cây con: khoá cây trước khoá dòng (thứ tự khoá của `tree.rs`).
            tree::lock_if_page(transaction, tenant, id).await?;
        }
        // Khoá dòng (PostgreSQL; SQLite đã ghi tuần tự): lệnh đăng / gỡ đồng thời phải chờ, nên trạng thái đọc ở đây
        // còn đúng khi đặt `has_unpublished_changes` bên dưới.
        let before = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // `content.write`, hay `content.write_own` với mục của mình (`ai_label.rs`).
        crate::ai_label::require_write(transaction, principal, &before).await?;
        // Chỉ khi slug thật sự đổi: mục có sẵn (ngôn ngữ bật sau) vẫn sửa được khi gửi lại slug cũ.
        if let (Some(top), Some(slug)) = (around.top, &checked.slug)
            && *slug != before.slug
        {
            top.check(&before.kind, before.parent_id.is_some(), slug)?;
        }
        if matches!(save, Save::Auto) {
            // Trường gửi lại y như cũ không phải là sửa. Không còn trường nào đổi (bấm "Lưu" mà không sửa gì) thì không
            // ghi: phiên bản mới sẽ làm hỏng lịch đăng đã duyệt và báo "có thay đổi chưa đăng" không có thật.
            checked.title.take_if(|title| *title == before.title);
            checked.slug.take_if(|slug| *slug == before.slug);
            checked.excerpt.take_if(|excerpt| *excerpt == before.excerpt);
            checked.body.take_if(|body| body.json == before.body);
            if checked.is_empty() {
                if expected.is_some_and(|expected| expected != before.updated_at) {
                    return Err(version::changed());
                }
                return Ok((before, None));
            }
        }
        let mut update = transaction
            .update::<Entry>()
            .set(Entry::UPDATED_AT, Timestamp::now())
            .filter(Entry::ID.eq(id));
        let touches_draft = checked.title.is_some()
            || checked.slug.is_some()
            || checked.excerpt.is_some()
            || checked.body.is_some();
        if before.status == publish::PUBLISHED && touches_draft {
            // Sửa bản nháp của mục đang đăng: người đọc vẫn thấy bản cũ cho tới khi đăng lại.
            update = update.set(Entry::HAS_UNPUBLISHED_CHANGES, true);
        }
        if checked.title.is_some() || checked.excerpt.is_some() {
            // Cột tìm kiếm theo tiêu đề / tóm tắt sau khi sửa (trường không gửi giữ giá trị cũ), cùng câu `UPDATE`.
            let title = checked.title.as_deref().unwrap_or(&before.title);
            let excerpt = checked.excerpt.as_deref().unwrap_or(&before.excerpt);
            update = update.set(Entry::SEARCH_FOLDED, crate::search::entry_key(title, excerpt));
        }
        if let Some(title) = checked.title {
            update = update.set(Entry::TITLE, title);
        }
        if let Some(slug) = &checked.slug {
            let parent_path = match before.parent_id {
                Some(parent) => Some(parent_path(transaction, parent).await?),
                None => None,
            };
            update = update
                .set(Entry::SLUG, slug.clone())
                .set(Entry::PATH, tree::path_under(parent_path.as_deref(), slug));
        }
        if let Some(excerpt) = checked.excerpt {
            update = update.set(Entry::EXCERPT, excerpt);
        }
        if let Some(body) = checked.body {
            update = update
                .set(Entry::BODY, body.json)
                .set(Entry::WORD_COUNT, body.word_count)
                .set(Entry::READING_TIME_MINUTES, body.reading_time_minutes);
        }
        if let Some(expected) = expected {
            // Kiểm phiên bản ngay trong câu `UPDATE`: người khác vừa sửa thì 0 dòng.
            update = update.filter(Entry::UPDATED_AT.eq(expected));
        }
        let changed = update
            .returning()
            .await
            .map_err(|error| slug_conflict(error, checked.slug.as_deref().unwrap_or_default()))?;
        let Some(after) = changed.into_iter().next() else {
            return Err(version::changed());
        };
        self.after_update(transaction, tenant, principal, &before, &after, save).await?;
        if let (Some(addresses), Some(top)) = (around.sites, around.top) {
            // SAU `after_update`: bản lưu "trước khi sửa" giữ canonical cũ, và SEO của bản khôi phục đã ghi xong.
            tree::draft_moved(transaction, tenant, addresses, top, &before, &after).await?;
        }
        if touches_draft {
            // Agent sửa nội dung: nhãn AI lên `ai_generated`. SAU `after_update`: bản lưu "trước khi sửa" mang nhãn cũ.
            crate::ai_label::after_edit(self.outbox(), transaction, tenant, principal, &after)
                .await?;
        }
        let event = events::EntryUpdated(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox()
            .record(
                transaction,
                tenant,
                modules_common::caller::actor(principal),
                events::subject(id),
                &event,
            )
            .await?;
        Ok((before, Some(after)))
    }
}

/// Địa chỉ nháp của trang cha `parent` (trong transaction đã khoá cây).
async fn parent_path(transaction: &TenantTx, parent: Uuid) -> Result<String, Error> {
    let row = transaction.find::<EntryListing>().filter(EntryListing::ID.eq(parent)).one().await?;
    // Cha luôn còn (không xoá được trang còn con); thiếu là dữ liệu hỏng: coi như ở gốc thay vì làm hỏng việc sửa.
    Ok(row.map(|row| row.path).unwrap_or_default())
}
