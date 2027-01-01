//! Đăng, gỡ, lưu trữ, khôi phục khỏi lưu trữ.
//!
//! Mỗi mục có bản nháp (`content_entry`, luôn có, biên tập viên sửa) và, khi đang đăng, một bản đã đăng riêng
//! (`content_published`) người đọc thấy. Sửa bản nháp không đổi bản đã đăng cho tới khi đăng lại
//! (`has_unpublished_changes` báo). Trạng thái:
//! - `draft` → đăng → `published`; đăng lại chép bản nháp hiện tại sang bản đã đăng.
//! - `published` → gỡ → `draft` (bỏ bản đã đăng; đăng lại được).
//! - `draft` / `published` → lưu trữ → `archived` (bỏ bản đã đăng); khôi phục → `draft`; đăng thẳng từ lưu trữ cũng
//!   được.
//!
//! Mỗi lệnh một transaction: khoá dòng mục (`FOR UPDATE` trên PostgreSQL; SQLite đã ghi tuần tự), kiểm phiên bản
//! (`If-Match`), kiểm trạng thái, ghi cả hai bảng và event cùng lúc.
//!
//! Chuyên mục / thẻ và tác giả của mục hiện ngay trên bản đã đăng (không có bản nháp riêng), nên đổi chúng trên mục
//! đang đăng cần thêm `content.publish` ([`lock_for_live_change`]).

use std::collections::HashSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use uuid::Uuid;

use crate::addresses::Mounts;
use crate::api::PublishedEntry;
use crate::body;
use crate::canonical::Addresses;
use crate::closing;
use crate::entity::Entry;
use crate::images::CheckedImages;
use crate::permissions::{CONTENT_PUBLISH, CONTENT_WRITE};
use crate::public::PublishedListing;
use crate::publish_own::{self, PublishRight};
use crate::redirects_auto::{self, AddressMove, Owner, Writer};
use crate::restrictions;
use crate::revisions;
use crate::schedules;
use crate::scope;
use crate::service::{EntryKind, EntryService, not_found, slug_taken};
use crate::slug;
use crate::tree;

/// Trạng thái của mục.
pub(crate) const DRAFT: &str = "draft";
pub(crate) const PUBLISHED: &str = "published";
pub(crate) const ARCHIVED: &str = "archived";

/// Số id mỗi truy vấn của [`published_entries`]: giữ câu `IN (…)` dưới giới hạn tham số của SQLite / PostgreSQL.
const IDS_PER_QUERY: usize = 500;

/// Bản đã đăng của một mục: chép từ bản nháp lúc đăng. Chỉ có khi mục đang đăng.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_published", scope = tenant)]
pub(crate) struct Published {
    /// Id của mục (`content_entry.id`), cũng là khoá chính: một mục một bản đã đăng.
    #[record(primary_key)]
    pub entry_id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    pub kind: String,
    pub locale: String,
    pub title: String,
    /// Slug người đọc dùng; duy nhất theo (khách, loại, ngôn ngữ) trong các bản đã đăng.
    pub slug: String,
    /// Địa chỉ người đọc dùng: slug ĐÃ ĐĂNG của các trang cha rồi của mục (`tree.rs`).
    pub path: String,
    pub excerpt: String,
    pub body: String,
    pub word_count: i32,
    pub reading_time_minutes: i32,
    /// Ngày đăng hiển thị: lần đăng đầu tiên.
    pub published_at: Timestamp,
    /// Lần cuối bản đã đăng đổi (đăng lại).
    pub updated_at: Timestamp,
    /// Nhãn AI của bản đã đăng (`none`, `ai_assisted`, `ai_generated`; `ai_label.rs`).
    pub ai_label: String,
    /// Một người đã đăng (duyệt) bản này và nó có nhãn AI.
    pub ai_reviewed: bool,
    /// Tiêu đề + tóm tắt đã chuẩn hoá để tìm (chữ thường, bỏ dấu; `search.rs`). Chép từ bản nháp lúc đăng.
    pub search_folded: String,
    /// Mục đang bị ẩn vì lý do pháp lý: mọi đường đọc công khai phải bỏ dòng này (`restrictions::shown`).
    pub restricted: bool,
}

/// Việc đổi trạng thái.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Publish,
    Unpublish,
    Archive,
    Unarchive,
}

// `impl EntryService` ở file khác file khai struct: Rust cho phép nhiều khối `impl` trong cùng crate; service vẫn là
// một, handler gọi `service.publish(…)` như mọi hàm khác.
impl EntryService {
    /// Đổi trạng thái mục `id` theo `action` (người dùng làm tay). `expected`: phiên bản đọc được (`If-Match`); khác
    /// thì 412. Làm tay thì lịch đăng / gỡ còn chờ của mục bị huỷ cùng transaction (`schedules.rs`).
    pub(crate) async fn change_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        action: Action,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        // Hỏi `files` trước transaction (không giữ khoá trong lúc gọi module khác).
        let images = self.images_to_change(tenant, principal, id, action).await?;
        // Hai bài đã đổi slug cho nhau rồi cùng đăng: chờ nhau ở index duy nhất của địa chỉ đã đăng, database huỷ một bên và bên
        // đó chạy lại (như `terms.rs`).
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let after = self
                .change_status_in(&transaction, tenant, principal, id, action, expected, &images)
                .await?;
            schedules::after_manual_change(
                self.outbox(),
                &transaction,
                tenant,
                Actor::from(principal),
                id,
                action,
            )
            .await?;
            transaction.commit().await?;
            Ok(after)
        };
        let changed = tenant.db().write_with_retry(attempt).await;
        self.after_change(tenant, principal, id, action, &images).await;
        let after = changed?;
        tracing::info!(entry_id = %id, status = %after.status, "content entry status changed");
        if action == Action::Publish {
            // Người đăng có thể xem được ảnh mà người viết không gắn được.
            self.held().hold_body(tenant, principal, id, &after.body, None).await;
        }
        Ok(after)
    }

    /// Sau transaction của lệnh `action` (xong hay hỏng): đưa ảnh của mục về đúng trạng thái của nó (`closing.rs`). Đăng, gỡ một mục
    /// thường thì ảnh không đổi gì.
    pub(crate) async fn after_change(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        action: Action,
        images: &CheckedImages,
    ) {
        let (closer, actor) = (self.held().closer(), Actor::from(principal));
        if let Some(opened) = images.opened() {
            closer.close_again(tenant, actor, id, opened).await;
        }
        if matches!(action, Action::Archive | Action::Unarchive) {
            closer.settle_now(tenant, actor, id).await;
        }
    }

    /// Như [`images_for`](Self::images_for); ảnh nào chính mục đang đóng (`closing.rs`: đăng thẳng từ lưu trữ, hay ảnh vừa bỏ ra lại thêm
    /// vào lúc đang lưu trữ) thì mở nó, khi `principal` được đăng mục đó. Gọi xong transaction thì gọi [`after_change`](Self::after_change).
    pub(crate) async fn images_to_change(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        action: Action,
    ) -> Result<CheckedImages, Error> {
        let images = self.images_for(tenant, id, action).await?;
        if images.hidden().is_empty() {
            return Ok(images);
        }
        let transaction = tenant.db().begin_write().await?;
        let entry = transaction.find::<Entry>().filter(Entry::ID.eq(id)).one().await?;
        // Không được đăng, hay mục bị ẩn: để lệnh đăng tự báo lỗi của nó.
        let opens = match &entry {
            Some(entry) if !entry.restricted => {
                publish_own::require(&transaction, principal, entry).await.is_ok()
            }
            _ => false,
        };
        transaction.rollback().await?;
        if opens { self.open_images(tenant, principal, id, images).await } else { Ok(images) }
    }

    /// Mở các ảnh bản nháp `id` dùng mà chính mục đang đóng. Người gọi đã kiểm quyền đăng.
    pub(crate) async fn open_images(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        images: CheckedImages,
    ) -> Result<CheckedImages, Error> {
        let (actor, hidden) = (Actor::from(principal), images.hidden());
        Ok(images.with_opened(self.held().closer().open_draft(tenant, actor, id, &hidden).await?))
    }

    /// Ảnh của bản nháp `id` đã hỏi `files`, để đưa cho [`change_status_in`](Self::change_status_in); chỉ việc đăng cần.
    pub(crate) async fn images_for(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        action: Action,
    ) -> Result<CheckedImages, Error> {
        let images = match action {
            Action::Publish => CheckedImages::of_draft(self.files(), tenant, id).await?,
            Action::Unpublish | Action::Archive | Action::Unarchive => CheckedImages::skipped(),
        };
        Ok(images.with_addresses(self.websites().load(tenant).await?))
    }

    /// Phần việc của [`change_status`](Self::change_status) trong `transaction` của người gọi (không commit): lệnh tay
    /// và job lịch đăng (`schedules_run.rs`) đi cùng một đường đăng / gỡ. `images`: từ
    /// [`images_for`](Self::images_for), gọi trước transaction.
    // Mỗi tham số một ý; gom vào struct chỉ thêm một kiểu dùng ở hai chỗ gọi.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn change_status_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        action: Action,
        expected: Option<Timestamp>,
        images: &CheckedImages,
    ) -> Result<Entry, Error> {
        // Trang: khoá cây trước khoá dòng (luật "cha đã đăng" đọc dòng của trang khác; `tree.rs`).
        tree::lock_if_page(transaction, tenant, id).await?;
        let before = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // `content.publish` ở nút của mục, hay `content.publish_own` với mục của mình (lệnh tay và job lịch đăng cùng
        // luật), trước phiên bản.
        let right = publish_own::require(transaction, principal, &before).await?;
        check_version(&before, expected)?;
        // Gỡ, lưu trữ thì được: chúng không đưa nội dung trở lại.
        if action == Action::Publish && before.restricted {
            return Err(restrictions::entry_restricted(id));
        }
        let is_page = before.kind == EntryKind::Page.as_str();
        let old = transaction.find::<Published>().filter(Published::ENTRY_ID.eq(id)).one().await?;
        // Không có địa chỉ website (việc dựng tay trong test): không tiền tố nào để so.
        let none = Mounts::default();
        let mounts = images.addresses().map_or(&none, Addresses::mounts);
        let taken = images.addresses().map_or(&[][..], Addresses::taken);
        let now = Timestamp::now();
        let mut after = before.clone();
        after.updated_at = now;
        after.has_unpublished_changes = false;
        let new = match action {
            Action::Publish => {
                let published_at = before.published_at.unwrap_or(now);
                after.status = PUBLISHED.to_owned();
                after.published_at = Some(published_at);
                // Địa chỉ đã đăng: dưới địa chỉ đã đăng của trang cha (cha chưa đăng: 409).
                let path = tree::published_path(transaction, &before).await?;
                let moves = old.as_ref().is_none_or(|old| old.path != path);
                // Bản nháp có thể có từ trước khi một website, hay module khác, lấy tiền tố đó: không để nó hiện ra ở đấy, vì trang thắng bài
                // viết ở cùng địa chỉ. Trang đang đăng sẵn ở đó thì sửa rồi đăng lại vẫn được.
                if is_page && moves {
                    slug::check_path(&mounts.prefixes(), taken, &path)?;
                }
                if right == PublishRight::Own && is_page && moves {
                    publish_own::ensure_hides_no_post(transaction, mounts, &before, &path).await?;
                }
                // Nhãn AI: mục `ai_generated` chỉ một người đăng được (409); người đăng là người duyệt.
                let ai = crate::ai_label::at_publish(transaction, principal, right, id).await?;
                // Ảnh: người đọc phải xem được mọi ảnh của bản sắp đăng (409).
                images.ensure_public(transaction, &before).await?;
                Some(published_copy(&before, path, published_at, now, &ai))
            }
            Action::Unpublish => {
                if before.status != PUBLISHED {
                    return Err(not_published(id));
                }
                if is_page {
                    tree::ensure_no_published_children(transaction, id).await?;
                }
                after.status = DRAFT.to_owned();
                None
            }
            Action::Archive => {
                if before.status == ARCHIVED {
                    return Err(already_archived(id));
                }
                if is_page && before.status == PUBLISHED {
                    tree::ensure_no_published_children(transaction, id).await?;
                }
                after.status = ARCHIVED.to_owned();
                None
            }
            Action::Unarchive => {
                if before.status != ARCHIVED {
                    return Err(not_archived(id));
                }
                after.status = DRAFT.to_owned();
                None
            }
        };
        // Bỏ bản cũ rồi ghi bản mới (nếu có): cùng transaction nên người đọc không bao giờ thấy lúc giữa.
        if old.is_some() {
            transaction.delete::<Published>().filter(Published::ENTRY_ID.eq(id)).exec().await?;
        }
        let mut path_changes = Vec::new();
        if let Some(new) = &new {
            // Unique index quyết: bản đã đăng của mục khác đang giữ slug này thì 409.
            if let Err(error) = transaction.insert(new.clone()).exec().await {
                return Err(if is_unique_violation(&error) {
                    slug_taken(&new.slug)
                } else {
                    error
                });
            }
            if let Some(old) = old.as_ref().filter(|old| old.path != new.path) {
                path_changes.push(tree::PathChange {
                    entry_id: id,
                    old_path: old.path.clone(),
                    path: new.path.clone(),
                });
                if is_page {
                    // Đăng lại với slug mới: địa chỉ đã đăng của các trang con đang đăng đi theo, cùng transaction.
                    let below = tree::levels_below(transaction, id, tree::Below::Published).await?;
                    let draft = &before.path;
                    let rebuilt =
                        tree::rebuild_below(transaction, &below, id, draft, Some(&new.path), now)
                            .await?;
                    // Địa chỉ của trang con là của người viết trang con: chỉ `_own` thì không đổi được.
                    if right == PublishRight::Own && !rebuilt.published.is_empty() {
                        return Err(publish_own::subpages_would_move(id));
                    }
                    for moved in &rebuilt.published {
                        slug::check_path(&mounts.prefixes(), taken, &moved.path)?;
                    }
                    path_changes.extend(rebuilt.published);
                }
            }
        }
        // SEO theo bản như phần còn lại: đăng chép SEO nháp sang bản đã đăng, việc khác bỏ bản đã đăng (`seo.rs`).
        crate::seo::sync_published(transaction, tenant, id, new.is_some()).await?;
        if let Some(addresses) = images.addresses() {
            crate::canonical::follow(transaction, tenant, addresses, &after, &[], &path_changes)
                .await?;
        }
        let changed = transaction
            .update::<Entry>()
            .set(Entry::STATUS, after.status.clone())
            .set(Entry::HAS_UNPUBLISHED_CHANGES, false)
            .set(Entry::PUBLISHED_AT, after.published_at)
            .set(Entry::UPDATED_AT, now)
            .filter(Entry::ID.eq(id))
            .filter(Entry::UPDATED_AT.eq(before.updated_at))
            .exec()
            .await?;
        if changed == 0 {
            // Không xảy ra khi dòng đã khoá; để an toàn nếu database không khoá được.
            return Err(version::changed());
        }
        if closing::is_closed(&before.status, before.restricted)
            != closing::is_closed(&after.status, after.restricted)
        {
            closing::queue(transaction, tenant, id).await?;
        }
        let change =
            Change::updated(snapshot(&before, old.as_ref()), snapshot(&after, new.as_ref()));
        let subject = crate::events::subject(id);
        let actor = Actor::from(principal);
        // Event là kiểu riêng từng việc (tên event là hằng của kiểu), nên mỗi nhánh gọi `record` với kiểu của nó.
        match action {
            Action::Publish => {
                self.outbox()
                    .record(transaction, tenant, actor, subject, &EntryPublished(change))
                    .await?;
            }
            Action::Unpublish => {
                self.outbox()
                    .record(transaction, tenant, actor, subject, &EntryUnpublished(change))
                    .await?;
            }
            Action::Archive => {
                self.outbox()
                    .record(transaction, tenant, actor, subject, &EntryArchived(change))
                    .await?;
            }
            Action::Unarchive => {
                self.outbox()
                    .record(transaction, tenant, actor, subject, &EntryUnarchived(change))
                    .await?;
            }
        }
        let reason = match action {
            Action::Publish => Some(revisions::Reason::Published),
            Action::Unpublish => Some(revisions::Reason::Unpublished),
            Action::Archive => Some(revisions::Reason::Archived),
            // Khôi phục khỏi lưu trữ không đổi nội dung: bản lúc lưu trữ đã có.
            Action::Unarchive => None,
        };
        if let Some(reason) = reason {
            let by = Some(principal.user_id());
            revisions::record(transaction, tenant, &after, reason, by, now).await?;
        }
        tree::record_path_changes(
            self.outbox(),
            transaction,
            tenant,
            principal,
            mounts,
            &after,
            path_changes,
        )
        .await?;
        // Bắt đầu / thôi đăng: chuyển hướng tự động của mục (đổi địa chỉ khi vẫn đăng đã qua `record_path_changes`).
        if old.is_some() != new.is_some() {
            let change = AddressMove {
                owner: Owner::Entry(id),
                org_id: before.org_id,
                old: old.as_ref().map(|old| old.path.clone()),
                new: new.as_ref().map(|new| new.path.clone()),
                shown: true,
            };
            let writer = Writer { outbox: self.outbox(), tenant, principal, mounts };
            redirects_auto::follow(transaction, &writer, &before.kind, &before.locale, &[change])
                .await?;
        }
        if let (Action::Publish, Some(addresses)) = (action, images.addresses()) {
            // Từ đây có địa chỉ công khai dưới các tiền tố này: ghi lại để đổi tiền tố thì chúng tự chuyển hướng.
            crate::prefix_history::remember(transaction, tenant, addresses.used()).await?;
        }
        Ok(after)
    }

    /// Mục `entry` đang bị xoá (trong `transaction`): bỏ bản đã đăng nếu có và ghi `content.entry_unpublished` với
    /// `after` rỗng — bản đã đăng có thể mang slug khác bản nháp, website cần nó để xoá cache đúng địa chỉ.
    pub(crate) async fn take_down_deleted(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        entry: &Entry,
    ) -> Result<(), Error> {
        let published =
            transaction.find::<Published>().filter(Published::ENTRY_ID.eq(entry.id)).one().await?;
        let Some(published) = published else { return Ok(()) };
        transaction.delete::<Published>().filter(Published::ENTRY_ID.eq(entry.id)).exec().await?;
        let event = EntryUnpublished(Change::deleted(snapshot(entry, Some(&published))));
        self.outbox()
            .record(
                transaction,
                tenant,
                Actor::from(principal),
                crate::events::subject(entry.id),
                &event,
            )
            .await?;
        // Địa chỉ đã đăng (và các địa chỉ cũ của mục) thành 410.
        let change = AddressMove {
            owner: Owner::Entry(entry.id),
            org_id: entry.org_id,
            old: Some(published.path.clone()),
            new: None,
            shown: true,
        };
        // Mục đang bị ẩn thì không xoá được, và xoá không chiếm địa chỉ nào: không cần tiền tố.
        let mounts = Mounts::default();
        let writer = Writer { outbox: self.outbox(), tenant, principal, mounts: &mounts };
        redirects_auto::follow(transaction, &writer, &entry.kind, &entry.locale, &[change]).await
    }
}

/// Khoá mục `entry_id` trước khi đổi thứ hiện ngay trên bản đã đăng (chuyên mục / thẻ, tác giả), trong transaction
/// của lệnh đó. Cần `content.write` ở nút của mục (ngoài phạm vi đọc: 404); mục đang đăng thì cần thêm
/// `content.publish` (403); `expected` (`If-Match`) khác phiên bản thì 412. Trả phiên bản hiện tại và nút của mục;
/// danh sách có đổi thì gọi thêm [`touch`].
pub(crate) async fn lock_for_live_change(
    transaction: &TenantTx,
    principal: &Principal,
    entry_id: Uuid,
    expected: Option<Timestamp>,
) -> Result<(Timestamp, Uuid), Error> {
    // Khoá dòng mục: hai lệnh cùng mục chạy lần lượt, và lệnh đăng / gỡ đồng thời phải chờ — trạng thái đọc ở đây
    // đúng tới hết transaction.
    let entry = transaction
        .find::<Entry>()
        .filter(Entry::ID.eq(entry_id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| not_found(entry_id))?;
    // Quyền trước, phiên bản sau: người không đủ quyền không biết được mục có vừa đổi hay không.
    let hidden = || not_found(entry_id);
    scope::write(principal, transaction, &CONTENT_WRITE, entry.org_id, hidden).await?;
    if entry.status == PUBLISHED {
        scope::write(principal, transaction, &CONTENT_PUBLISH, entry.org_id, hidden).await?;
    }
    check_version(&entry, expected)?;
    Ok((entry.updated_at, entry.org_id))
}

/// Đổi phiên bản của mục `entry_id` (đã khoá bằng [`lock_for_live_change`]) vì danh sách chuyên mục / tác giả của nó
/// vừa đổi — danh sách là một phần của mục. Trả phiên bản mới: `ETag` của response.
pub(crate) async fn touch(transaction: &TenantTx, entry_id: Uuid) -> Result<Timestamp, Error> {
    let now = Timestamp::now();
    transaction
        .update::<Entry>()
        .set(Entry::UPDATED_AT, now)
        .filter(Entry::ID.eq(entry_id))
        .exec()
        .await?;
    Ok(now)
}

/// Bản đã đăng của các mục trong `ids` (mục nháp, lưu trữ, đã xoá, đang ẩn vì lý do pháp lý, của khách khác hay ở ngôn ngữ ngoài
/// `locales` bị bỏ qua), theo thứ tự id.
pub(crate) async fn published_entries(
    tenant: &TenantContext,
    ids: &[Uuid],
    locales: &[String],
) -> Result<Vec<PublishedEntry>, Error> {
    // Bỏ id lặp: menu có thể trỏ nhiều mục tới cùng một bài.
    let mut unique: Vec<Uuid> = ids.iter().copied().collect::<HashSet<_>>().into_iter().collect();
    unique.sort_unstable();
    let read = tenant.db().read();
    let mut found = Vec::new();
    // Thường một truy vấn (menu tối đa 200 mục); danh sách dài thì chia lô, mỗi lô theo khoá chính.
    for chunk in unique.chunks(IDS_PER_QUERY) {
        // `PublishedListing`: không kéo thân bài (tới 512 KiB mỗi mục) — người đọc vãng lai cũng gọi tới đây (menu, bình
        // luận).
        let rows = read
            .find::<PublishedListing>()
            .filter(PublishedListing::ENTRY_ID.is_in(chunk.to_vec()))
            .filter(restrictions::shown())
            .filter(PublishedListing::LOCALE.is_in(locales.to_vec()))
            .order_asc(PublishedListing::ENTRY_ID)
            .all()
            .await?;
        if rows.is_empty() {
            continue;
        }
        // Nhóm bản dịch nằm ở bản nháp (vị trí trong nhóm không có bản nháp riêng): một truy vấn nữa cho các mục
        // đang đăng của lô.
        let found_ids: Vec<Uuid> = rows.iter().map(|row| row.entry_id).collect();
        let groups = crate::translations::groups_of(tenant, &found_ids).await?;
        // Mục vừa bị xoá giữa hai câu đọc thì không còn nhóm: bỏ, như mục đã xoá.
        found.extend(rows.into_iter().filter_map(|row| {
            let translation_group_id = *groups.get(&row.entry_id)?;
            Some(PublishedEntry {
                id: row.entry_id,
                kind: row.kind,
                locale: row.locale,
                title: row.title,
                slug: row.slug,
                path: row.path,
                translation_group_id,
                org_id: row.org_id,
            })
        }));
    }
    Ok(found)
}

/// Địa chỉ đã đăng của mục `entry_id`; `None` khi mục không đang đăng.
pub(crate) async fn published_path_of(
    transaction: &TenantTx,
    entry_id: Uuid,
) -> Result<Option<String>, Error> {
    let row =
        transaction.find::<Published>().filter(Published::ENTRY_ID.eq(entry_id)).one().await?;
    Ok(row.map(|row| row.path))
}

fn published_copy(
    entry: &Entry,
    path: String,
    published_at: Timestamp,
    now: Timestamp,
    ai: &crate::ai_label::PublishedAi,
) -> Published {
    Published {
        entry_id: entry.id,
        tenant_id: entry.tenant_id,
        org_id: entry.org_id,
        kind: entry.kind.clone(),
        locale: entry.locale.clone(),
        title: entry.title.clone(),
        slug: entry.slug.clone(),
        path,
        excerpt: entry.excerpt.clone(),
        body: entry.body.clone(),
        word_count: entry.word_count,
        reading_time_minutes: entry.reading_time_minutes,
        published_at,
        updated_at: now,
        ai_label: ai.label.as_str().to_owned(),
        ai_reviewed: ai.reviewed,
        search_folded: entry.search_folded.clone(),
        restricted: entry.restricted,
    }
}

fn check_version(entry: &Entry, expected: Option<Timestamp>) -> Result<(), Error> {
    match expected {
        Some(expected) if expected != entry.updated_at => Err(version::changed()),
        _ => Ok(()),
    }
}

fn not_published(id: Uuid) -> Error {
    Error::conflict("content.not_published", "Entry `{id}` is not published.").with_param("id", id)
}

fn already_archived(id: Uuid) -> Error {
    Error::conflict("content.already_archived", "Entry `{id}` is already archived.")
        .with_param("id", id)
}

fn not_archived(id: Uuid) -> Error {
    Error::conflict("content.not_archived", "Entry `{id}` is not archived.").with_param("id", id)
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) const ENTRY_PUBLISHED: EventInfo = EventInfo::of::<EntryPublished>(
    "A post or page was published (first time, or its draft published again).",
)
.about_unit();
pub(crate) const ENTRY_UNPUBLISHED: EventInfo = EventInfo::of::<EntryUnpublished>(
    "A post or page was taken down: it is a draft again, or (`after` is null) it was deleted.",
)
.about_unit();
pub(crate) const ENTRY_ARCHIVED: EventInfo =
    EventInfo::of::<EntryArchived>("A post or page was archived (taken down for good).")
        .about_unit();
pub(crate) const ENTRY_UNARCHIVED: EventInfo =
    EventInfo::of::<EntryUnarchived>("An archived post or page was brought back as a draft.")
        .about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![ENTRY_PUBLISHED, ENTRY_UNPUBLISHED, ENTRY_ARCHIVED, ENTRY_UNARCHIVED]
}

/// A post or page, as status events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct StatusSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub kind: String,
    pub locale: String,
    /// `draft`, `published` or `archived`.
    pub status: String,
    /// Whether the draft has changes readers do not see yet.
    pub has_unpublished_changes: bool,
    /// What readers see; `null` when it is not published. Purge cached pages at the `slug` of `before.published`.
    pub published: Option<PublishedSnapshot>,
}

/// The published version of a post or page, as events tell it (no body; read the entry for it).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PublishedSnapshot {
    pub title: String,
    pub slug: String,
    /// Address readers use: published slugs of the parent pages, then its own (`/about/team`).
    pub path: String,
    pub excerpt: String,
    /// Words in the published body.
    pub word_count: i32,
    /// Fingerprint of the published body (16 hex digits).
    pub body_fingerprint: String,
    /// Date shown as the publication date: the first time it was published.
    pub published_at: Timestamp,
    /// Last time the published version changed.
    pub updated_at: Timestamp,
    /// AI label of the published version: `none`, `ai_assisted` or `ai_generated`.
    pub ai_label: String,
    /// Whether a person published (reviewed) this AI-labelled version.
    pub ai_reviewed: bool,
}

/// Payload of `content.entry_published`: the entry `before` and `after` publishing.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryPublished(pub Change<StatusSnapshot>);

impl Event for EntryPublished {
    const NAME: &'static str = "content.entry_published";
}

/// Payload of `content.entry_unpublished`: the entry `before` and `after` it was taken down; `after` is `null` when it
/// was taken down because it was deleted (`content.entry_deleted` follows).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryUnpublished(pub Change<StatusSnapshot>);

impl Event for EntryUnpublished {
    const NAME: &'static str = "content.entry_unpublished";
}

/// Payload of `content.entry_archived`: the entry `before` and `after` it was archived.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryArchived(pub Change<StatusSnapshot>);

impl Event for EntryArchived {
    const NAME: &'static str = "content.entry_archived";
}

/// Payload of `content.entry_unarchived`: the entry `before` and `after` it was brought back as a draft.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryUnarchived(pub Change<StatusSnapshot>);

impl Event for EntryUnarchived {
    const NAME: &'static str = "content.entry_unarchived";
}

fn snapshot(entry: &Entry, published: Option<&Published>) -> StatusSnapshot {
    StatusSnapshot {
        org_id: entry.org_id,
        kind: entry.kind.clone(),
        locale: entry.locale.clone(),
        status: entry.status.clone(),
        has_unpublished_changes: entry.has_unpublished_changes,
        published: published.map(|published| PublishedSnapshot {
            title: published.title.clone(),
            slug: published.slug.clone(),
            path: published.path.clone(),
            excerpt: published.excerpt.clone(),
            word_count: published.word_count,
            body_fingerprint: body::fingerprint(&published.body),
            published_at: published.published_at,
            updated_at: published.updated_at,
            ai_label: published.ai_label.clone(),
            ai_reviewed: published.ai_reviewed,
        }),
    }
}
