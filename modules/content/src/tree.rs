//! Trang cha con: `parent_id` (chỉ trang), địa chỉ tính sẵn `path`, chuyển trang (`move`), luật giữ cây đúng.
//!
//! Quyết định (ghi ở `docs/DECISIONS.md`):
//! - Cây tối đa [`MAX_DEPTH`] cấp; cha là trang cùng khách, cùng ngôn ngữ; không vòng (`content.tree_cycle`).
//! - Hai địa chỉ: `content_entry.path` từ slug BẢN NHÁP các cấp (biên tập viên xem trước), `content_published.path` từ
//!   slug BẢN ĐÃ ĐĂNG các cấp (người đọc dùng) — nhất quán với việc tách bản đã đăng: sửa slug nháp không đổi địa chỉ
//!   công khai cho tới khi đăng lại. Vị trí trong cây (cha) thì không có bản nháp: chuyển là đổi ngay cả hai.
//! - Trang đã đăng luôn có cha đã đăng (hoặc ở gốc): không đăng trang con trước trang cha, không gỡ / lưu trữ trang
//!   còn trang con đang đăng, không chuyển trang đang đăng vào dưới trang chưa đăng. Nhờ vậy địa chỉ đã đăng luôn tính
//!   được từ địa chỉ đã đăng của cha.
//! - Xoá trang còn trang con: 409 `content.page_has_children` (như chuyên mục) — không mất cả nhánh do nhầm.
//! - Mọi việc đổi cây trang (tạo trang dưới cha, chuyển, đổi slug, đăng / gỡ / lưu trữ / xoá trang) chạy lần lượt qua
//!   MỘT dòng khoá mỗi khách (`content_page_lock`), lấy TRƯỚC khoá dòng mục: hai lệnh chuyển chéo nhau không cùng qua
//!   khâu chặn vòng, và thứ tự khoá cố định nên không kẹt nhau.
//! - Đổi slug hay chuyển cha thì địa chỉ của cả cây con cập nhật trong cùng transaction; địa chỉ đã đăng đổi thì ghi
//!   event `content.published_paths_changed` và chuyển hướng tự động 301 từ địa chỉ cũ (`redirects_auto.rs`);
//!   `canonical_url` trỏ chính mục thì đi theo (`canonical.rs`).
//! - Một lệnh đổi địa chỉ của tối đa [`SUBTREE_MAX`] trang con (409 `content.subtree_too_large`), biết trước khi ghi.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use uuid::Uuid;

use crate::addresses::Mounts;
use crate::canonical::{self, Addresses};
use crate::entity::{Entry, EntryListing};
use crate::events::{self, EntrySnapshot};
use crate::permissions::{CONTENT_PUBLISH, CONTENT_WRITE};
use crate::public::PublishedListing;
use crate::publish::{PUBLISHED, Published, published_path_of};
use crate::redirects_auto::{self, AddressMove, Owner, Writer};
use crate::scope;
use crate::service::{EntryKind, EntryService, not_found, snapshot};
use crate::slug::TopLevel;

/// Số cấp tối đa của cây trang (trang ở gốc là cấp 1).
pub(crate) const MAX_DEPTH: usize = 5;

/// Số trang con tối đa đổi địa chỉ trong một lệnh. Mỗi trang vài câu ghi trong MỘT transaction giữ khoá cây (SQLite: giữ
/// kết nối ghi duy nhất của cả database), nên không có trần thì cây lớn làm mọi lệnh ghi khác chờ tới quá giờ. Số đo ở
/// `docs/DECISIONS.md`.
pub(crate) const SUBTREE_MAX: usize = 1000;

/// Dòng khoá cây trang của một khách: chỉ để `SELECT … FOR UPDATE`, không mang dữ liệu.
#[derive(Record, Clone, Debug)]
#[record(table = "content_page_lock", scope = tenant)]
pub(crate) struct PageLock {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
}

/// A published address that changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct PathChange {
    pub entry_id: Uuid,
    /// The address readers used until now.
    pub old_path: String,
    /// The new address.
    pub path: String,
}

/// Trang con cần tính lại địa chỉ: chỉ các cột phải dùng, không kéo cả dòng của hàng trăm trang.
#[derive(Debug, Clone)]
pub(crate) struct Subpage {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub slug: String,
    /// Địa chỉ nháp hiện tại.
    pub path: String,
}

/// Địa chỉ của các trang con vừa đổi ([`rebuild_below`]).
#[derive(Debug, Default)]
pub(crate) struct Rebuilt {
    /// Địa chỉ nháp.
    pub drafts: Vec<PathChange>,
    /// Địa chỉ đã đăng.
    pub published: Vec<PathChange>,
}

impl EntryService {
    /// Chuyển trang `id` vào dưới trang `parent` (`None`: lên gốc). Chặn vòng, quá [`MAX_DEPTH`] cấp, cha khác ngôn
    /// ngữ; trang đang đăng cần thêm `content.publish` và cha đã đăng. Địa chỉ của trang và cả cây con đổi cùng lúc.
    pub(crate) async fn move_page(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parent: Option<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        // Địa chỉ mới không được trùng mã ngôn ngữ (lên gốc) hay tiền tố của website (đọc cài đặt ngoài transaction).
        let top = self.top_level(tenant).await?;
        let addresses = self.websites().load(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá cây trước khi đọc: hai lệnh chuyển cùng lúc không thể cùng qua khâu chặn vòng.
        lock_tree(&transaction, tenant).await?;
        let before = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // Quyền trước, phiên bản sau (như `lock_for_live_change`): `content.write` ở nút của trang; đổi địa chỉ công
        // khai là việc của người đăng bài.
        scope::write(principal, &transaction, &CONTENT_WRITE, before.org_id, || not_found(id))
            .await?;
        if before.status == PUBLISHED {
            scope::write(principal, &transaction, &CONTENT_PUBLISH, before.org_id, || {
                not_found(id)
            })
            .await?;
        }
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        if before.kind != EntryKind::Page.as_str() {
            return Err(only_pages());
        }
        if parent == before.parent_id {
            // Đã ở đúng chỗ: không đổi gì, không event (transaction bỏ khi ra khỏi hàm).
            return Ok(before);
        }
        let published = transaction
            .find::<PublishedListing>()
            .filter(PublishedListing::ENTRY_ID.eq(id))
            .one()
            .await?;
        let below = levels_below(&transaction, id, Below::All).await?;
        if parent.is_none() {
            top.check(&before.kind, false, &before.slug)?;
            // Địa chỉ đã đăng đổi ngay theo slug đã đăng.
            if let Some(published) = &published {
                top.check(&before.kind, false, &published.slug)?;
            }
        }
        let (draft_path, published_path) = match parent {
            None => (
                path_under(None, &before.slug),
                published.as_ref().map(|published| path_under(None, &published.slug)),
            ),
            Some(parent_id) => {
                if parent_id == id {
                    return Err(cycle());
                }
                let parent =
                    parent_page(&transaction, parent_id, &before.locale, before.org_id).await?;
                let chain = ancestors(&transaction, parent_id).await?;
                if chain.contains(&id) {
                    return Err(cycle());
                }
                // Cấp của cha + chính trang + các cấp con bên dưới.
                if chain.len() + 1 + below.len() > MAX_DEPTH {
                    return Err(too_deep());
                }
                let published_path = match &published {
                    None => None,
                    Some(published) => {
                        let parent_published = transaction
                            .find::<Published>()
                            .filter(Published::ENTRY_ID.eq(parent_id))
                            .one()
                            .await?
                            .ok_or_else(|| parent_not_published(parent_id))?;
                        Some(path_under(Some(&parent_published.path), &published.slug))
                    }
                };
                (path_under(Some(&parent.path), &before.slug), published_path)
            }
        };
        let now = Timestamp::now();
        let after = transaction
            .update::<Entry>()
            .set(Entry::PARENT_ID, parent)
            .set(Entry::PATH, draft_path.clone())
            .set(Entry::UPDATED_AT, now)
            .filter(Entry::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(version::changed)?;
        let mut changes = Vec::new();
        if let (Some(published), Some(path)) = (&published, &published_path) {
            set_published_path(&transaction, id, &published.path, path, &mut changes).await?;
        }
        let rebuilt =
            rebuild_below(&transaction, &below, id, &draft_path, published_path.as_deref(), now)
                .await?;
        changes.extend(rebuilt.published);
        let mut drafts = rebuilt.drafts;
        drafts.push(PathChange { entry_id: id, old_path: before.path.clone(), path: draft_path });
        top.check_paths(drafts.iter().chain(&changes).map(|change| change.path.as_str()))?;
        canonical::follow(&transaction, tenant, &addresses, &after, &drafts, &changes).await?;
        let event = EntryMoved(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox()
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                events::subject(id),
                &event,
            )
            .await?;
        record_path_changes(
            self.outbox(),
            &transaction,
            tenant,
            principal,
            addresses.mounts(),
            &after,
            changes,
        )
        .await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %id, "content page moved");
        Ok(after)
    }
}

/// Khoá cây trang của khách: bảo đảm dòng khoá có rồi giữ khoá dòng tới hết transaction (PostgreSQL `FOR UPDATE`;
/// SQLite đã ghi tuần tự).
pub(crate) async fn lock_tree(transaction: &TenantTx, tenant: &TenantContext) -> Result<(), Error> {
    let lock = PageLock { id: Uuid::now_v7(), tenant_id: TenantKey::new(tenant.id()) };
    transaction.insert(lock).on_conflict_do_nothing([PageLock::TENANT_ID.key()]).exec().await?;
    transaction.find::<PageLock>().for_update().one().await?;
    Ok(())
}

/// Khoá cây trang nếu mục `id` là trang. Gọi TRƯỚC khi khoá dòng mục (thứ tự khoá cố định: cây rồi dòng). Loại của
/// mục không bao giờ đổi nên đọc nó trước khi khoá vẫn đúng.
pub(crate) async fn lock_if_page(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<(), Error> {
    let entry = transaction.find::<EntryListing>().filter(EntryListing::ID.eq(id)).one().await?;
    if entry.is_some_and(|entry| entry.kind == EntryKind::Page.as_str()) {
        lock_tree(transaction, tenant).await?;
    }
    Ok(())
}

/// Địa chỉ của mục có slug `slug` dưới địa chỉ `parent` (`None`: ở gốc): `/a/b` + `c` → `/a/b/c`.
pub(crate) fn path_under(parent: Option<&str>, slug: &str) -> String {
    format!("{}/{slug}", parent.unwrap_or(""))
}

/// Trang cha `parent_id` cho một trang mới ngôn ngữ `locale` (trong transaction đã khoá cây): kiểm tồn tại, là trang,
/// cùng ngôn ngữ, còn chỗ cho thêm một cấp. Trả trang cha.
pub(crate) async fn parent_for_new_page(
    transaction: &TenantTx,
    parent_id: Uuid,
    locale: &str,
    org: Uuid,
) -> Result<Entry, Error> {
    let parent = parent_page(transaction, parent_id, locale, org).await?;
    if ancestors(transaction, parent_id).await?.len() + 1 > MAX_DEPTH {
        return Err(too_deep());
    }
    Ok(parent)
}

/// Địa chỉ đã đăng của mục `entry` khi đăng nó: dưới địa chỉ đã đăng của trang cha. Cha chưa đăng: 409
/// `content.parent_not_published`. Gọi khi đã khoá cây (mục là trang).
pub(crate) async fn published_path(transaction: &TenantTx, entry: &Entry) -> Result<String, Error> {
    let Some(parent_id) = entry.parent_id else {
        return Ok(path_under(None, &entry.slug));
    };
    let parent = transaction
        .find::<Published>()
        .filter(Published::ENTRY_ID.eq(parent_id))
        .one()
        .await?
        .ok_or_else(|| parent_not_published(parent_id))?;
    Ok(path_under(Some(&parent.path), &entry.slug))
}

/// Trang `id` sắp thôi đăng (gỡ / lưu trữ): còn trang con đang đăng thì 409 — địa chỉ của chúng nằm dưới địa chỉ
/// của trang này.
pub(crate) async fn ensure_no_published_children(
    transaction: &TenantTx,
    id: Uuid,
) -> Result<(), Error> {
    let count = transaction
        .find::<EntryListing>()
        .filter(EntryListing::PARENT_ID.eq(Some(id)))
        .filter(EntryListing::STATUS.eq(PUBLISHED.to_owned()))
        .count()
        .await?;
    if count > 0 {
        return Err(Error::conflict(
            "content.page_has_published_children",
            "The page still has {count} published subpages; take them down or move them first.",
        )
        .with_param("count", count));
    }
    Ok(())
}

/// Trang `id` sắp bị xoá: còn trang con (mọi trạng thái) thì 409.
pub(crate) async fn ensure_no_children(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    let count = transaction
        .find::<EntryListing>()
        .filter(EntryListing::PARENT_ID.eq(Some(id)))
        .count()
        .await?;
    if count > 0 {
        return Err(Error::conflict(
            "content.page_has_children",
            "The page still has {count} subpages; move or delete them first.",
        )
        .with_param("count", count));
    }
    Ok(())
}

/// Trang con nào đổi địa chỉ theo trang cha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Below {
    /// Mọi trang con: địa chỉ nháp của trang cha đổi.
    All,
    /// Chỉ trang con đang đăng: chỉ địa chỉ đã đăng của trang cha đổi (đăng lại). Trang con đang đăng luôn có cha đang
    /// đăng, nên đi theo chúng là tới đủ.
    Published,
}

/// Các cấp con của trang `root`, cấp gần trước (không gồm `root`). Dừng sau [`MAX_DEPTH`] cấp: cây đúng không sâu
/// hơn, và chặn lặp vô hạn nếu dữ liệu hỏng. Hơn [`SUBTREE_MAX`] trang: 409 `content.subtree_too_large`, sau khi đọc
/// không quá một dòng hơn trần.
pub(crate) async fn levels_below(
    transaction: &TenantTx,
    root: Uuid,
    which: Below,
) -> Result<Vec<Vec<Subpage>>, Error> {
    let mut levels = Vec::new();
    let mut room = SUBTREE_MAX;
    let mut parents = vec![Some(root)];
    while levels.len() < MAX_DEPTH {
        let mut find = transaction
            .find::<EntryListing>()
            .filter(EntryListing::PARENT_ID.is_in(parents))
            .limit(room as u64 + 1);
        if which == Below::Published {
            find = find.filter(EntryListing::STATUS.eq(PUBLISHED.to_owned()));
        }
        // Không `ORDER BY`: database sẽ phải đọc hết con của mọi cha để sắp trước khi `LIMIT` cắt. Sắp ở đây.
        let mut children: Vec<Subpage> = find
            .select((
                EntryListing::ID,
                EntryListing::PARENT_ID,
                EntryListing::SLUG,
                EntryListing::PATH,
            ))
            .all()
            .await?
            .into_iter()
            .map(|(id, parent_id, slug, path)| Subpage { id, parent_id, slug, path })
            .collect();
        if children.is_empty() {
            break;
        }
        room = room.checked_sub(children.len()).ok_or_else(|| subtree_too_large(SUBTREE_MAX))?;
        children.sort_unstable_by_key(|child| child.id);
        parents = children.iter().map(|child| Some(child.id)).collect();
        levels.push(children);
    }
    Ok(levels)
}

/// Tính lại địa chỉ (nháp và đã đăng) của các cấp con `levels` (từ [`levels_below`] của `root`), khi địa chỉ của
/// `root` vừa thành `draft_path` / `published_path`. Ghi những dòng đổi; mục có địa chỉ nháp đổi thì đổi cả phiên bản
/// (`path` là một phần của mục). Trả các địa chỉ vừa đổi.
pub(crate) async fn rebuild_below(
    transaction: &TenantTx,
    levels: &[Vec<Subpage>],
    root: Uuid,
    draft_path: &str,
    published_path: Option<&str>,
    now: Timestamp,
) -> Result<Rebuilt, Error> {
    let mut rebuilt = Rebuilt::default();
    // Địa chỉ mới của cấp trên, theo id: cấp dưới tính từ đó.
    let mut above: HashMap<Uuid, (String, Option<String>)> =
        HashMap::from([(root, (draft_path.to_owned(), published_path.map(str::to_owned)))]);
    for level in levels {
        let ids: Vec<Uuid> = level.iter().map(|child| child.id).collect();
        let published: HashMap<Uuid, (String, String)> = transaction
            .find::<PublishedListing>()
            .filter(PublishedListing::ENTRY_ID.is_in(ids))
            .select((PublishedListing::ENTRY_ID, PublishedListing::SLUG, PublishedListing::PATH))
            .all()
            .await?
            .into_iter()
            .map(|(id, slug, path)| (id, (slug, path)))
            .collect();
        let mut next = HashMap::new();
        for child in level {
            let Some((parent_draft, parent_published)) =
                child.parent_id.and_then(|parent| above.get(&parent))
            else {
                continue;
            };
            let draft = path_under(Some(parent_draft), &child.slug);
            if draft != child.path {
                transaction
                    .update::<Entry>()
                    .set(Entry::PATH, draft.clone())
                    .set(Entry::UPDATED_AT, now)
                    .filter(Entry::ID.eq(child.id))
                    .exec()
                    .await?;
                rebuilt.drafts.push(PathChange {
                    entry_id: child.id,
                    old_path: child.path.clone(),
                    path: draft.clone(),
                });
            }
            let child_published = match (published.get(&child.id), parent_published) {
                (Some((slug, old)), Some(parent_path)) => {
                    let path = path_under(Some(parent_path), slug);
                    set_published_path(transaction, child.id, old, &path, &mut rebuilt.published)
                        .await?;
                    Some(path)
                }
                (Some((_, old)), None) => {
                    // Không xảy ra khi luật "cha đã đăng" được giữ; để nguyên địa chỉ cũ, không đoán.
                    tracing::warn!(entry_id = %child.id, "published content page under an unpublished parent");
                    Some(old.clone())
                }
                (None, _) => None,
            };
            next.insert(child.id, (draft, child_published));
        }
        above = next;
    }
    Ok(rebuilt)
}

/// Bản nháp `before` vừa thành `after` (dòng đã ghi): địa chỉ nháp đổi thì trang con và canonical trỏ chính mục đi theo.
/// Địa chỉ đã đăng không đổi tới khi đăng lại. Địa chỉ mới của trang nào là tiền tố của website (`top`) thì từ chối.
pub(crate) async fn draft_moved(
    transaction: &TenantTx,
    tenant: &TenantContext,
    addresses: &Addresses,
    top: &TopLevel,
    before: &Entry,
    after: &Entry,
) -> Result<(), Error> {
    if after.path == before.path {
        return Ok(());
    }
    let mut drafts = Vec::new();
    if after.kind == EntryKind::Page.as_str() {
        let below = levels_below(transaction, after.id, Below::All).await?;
        let published = published_path_of(transaction, after.id).await?;
        let (published, now) = (published.as_deref(), after.updated_at);
        drafts =
            rebuild_below(transaction, &below, after.id, &after.path, published, now).await?.drafts;
    }
    drafts.push(PathChange {
        entry_id: after.id,
        old_path: before.path.clone(),
        path: after.path.clone(),
    });
    if after.kind == EntryKind::Page.as_str() {
        top.check_paths(drafts.iter().map(|change| change.path.as_str()))?;
    }
    canonical::follow(transaction, tenant, addresses, after, &drafts, &[]).await
}

/// Đặt địa chỉ đã đăng của mục `id` (đang là `old`) thành `path` nếu khác, ghi lại thay đổi vào `changes`.
async fn set_published_path(
    transaction: &TenantTx,
    id: Uuid,
    old: &str,
    path: &str,
    changes: &mut Vec<PathChange>,
) -> Result<(), Error> {
    if old == path {
        return Ok(());
    }
    transaction
        .update::<Published>()
        .set(Published::PATH, path.to_owned())
        .filter(Published::ENTRY_ID.eq(id))
        .exec()
        .await?;
    changes.push(PathChange { entry_id: id, old_path: old.to_owned(), path: path.to_owned() });
    Ok(())
}

/// Ghi event `content.published_paths_changed` và chuyển hướng tự động 301 từ mỗi địa chỉ cũ (cùng transaction) khi
/// có địa chỉ đã đăng đổi vì mục `entry` được đăng lại với slug mới hay (trang) được chuyển. Địa chỉ mới đang có
/// chuyển hướng tay: 409 `content.path_has_redirect`.
// Mỗi tham số một ý, như `change_status_in`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_path_changes(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    mounts: &Mounts,
    entry: &Entry,
    changes: Vec<PathChange>,
) -> Result<(), Error> {
    if changes.is_empty() {
        return Ok(());
    }
    let moves: Vec<AddressMove> = changes
        .iter()
        // Trang con cùng nút với trang cha (`parent_page`): cả cây con mang nút của `entry`.
        .map(|change| AddressMove {
            owner: Owner::Entry(change.entry_id),
            org_id: entry.org_id,
            old: Some(change.old_path.clone()),
            new: Some(change.path.clone()),
            shown: true,
        })
        .collect();
    let writer = Writer { outbox, tenant, principal, mounts };
    redirects_auto::follow(transaction, &writer, &entry.kind, &entry.locale, &moves).await?;
    let event = PublishedPathsChanged {
        org_id: entry.org_id,
        entry_id: entry.id,
        kind: entry.kind.clone(),
        locale: entry.locale.clone(),
        changes,
    };
    outbox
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

/// Trang `parent_id` làm cha cho mục ngôn ngữ `locale` ở nút `org`: phải là trang của khách, cùng ngôn ngữ, cùng nút
/// (cây trang và địa chỉ của nó thuộc một website). Trang của nút khác báo như không có (không lộ trang của nhánh khác).
async fn parent_page(
    transaction: &TenantTx,
    parent_id: Uuid,
    locale: &str,
    org: Uuid,
) -> Result<Entry, Error> {
    let parent = transaction
        .find::<Entry>()
        .filter(Entry::ID.eq(parent_id))
        .filter(Entry::ORG_ID.eq(org))
        .one()
        .await?
        .ok_or_else(|| {
            Error::validation(vec![FieldError::new(
                "parent_id",
                "not_found",
                "no page has this id",
            )])
        })?;
    if parent.kind != EntryKind::Page.as_str() {
        return Err(Error::validation(vec![FieldError::new(
            "parent_id",
            "not_page",
            "must be the id of a page",
        )]));
    }
    if parent.locale != locale {
        return Err(Error::validation(vec![FieldError::new(
            "parent_id",
            "locale",
            "must be a page in the same language",
        )]));
    }
    Ok(parent)
}

/// Chuỗi từ `start` lên gốc (gồm `start`). Dừng sau [`MAX_DEPTH`] + 1 bước: cây đúng không sâu hơn, và chặn lặp nếu
/// dữ liệu hỏng.
async fn ancestors(transaction: &TenantTx, start: Uuid) -> Result<Vec<Uuid>, Error> {
    let mut chain = Vec::new();
    let mut current = Some(start);
    while let Some(id) = current {
        if chain.len() > MAX_DEPTH {
            break;
        }
        let row = transaction.find::<EntryListing>().filter(EntryListing::ID.eq(id)).one().await?;
        let Some(row) = row else { break };
        chain.push(id);
        current = row.parent_id;
    }
    Ok(chain)
}

pub(crate) fn only_pages() -> Error {
    Error::validation(vec![FieldError::new(
        "parent_id",
        "not_allowed",
        "only pages have a parent; posts stay at the top",
    )])
}

fn cycle() -> Error {
    Error::conflict("content.tree_cycle", "A page cannot go under itself or one of its subpages.")
}

fn too_deep() -> Error {
    Error::conflict("content.tree_too_deep", "Pages can be at most {max_depth} levels deep.")
        .with_param("max_depth", MAX_DEPTH)
}

/// Lệnh đổi địa chỉ của quá nhiều trang con, hay phải viết lại quá nhiều chuyển hướng cũ của chúng.
pub(crate) fn subtree_too_large(max: usize) -> Error {
    Error::conflict(
        "content.subtree_too_large",
        "More than {max} addresses of subpages (or redirects from their former addresses) would change at once; move some subpages elsewhere first.",
    )
    .with_param("max", max)
}

fn parent_not_published(parent_id: Uuid) -> Error {
    Error::conflict(
        "content.parent_not_published",
        "The parent page `{parent_id}` is not published; publish it first.",
    )
    .with_param("parent_id", parent_id)
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) const ENTRY_MOVED: EventInfo = EventInfo::of::<EntryMoved>(
    "A page was moved under another parent page (or to the top); the path and version of its subpages changed with it.",
).about_unit();
pub(crate) const PUBLISHED_PATHS_CHANGED: EventInfo = EventInfo::of::<PublishedPathsChanged>(
    "Published addresses changed: an entry was published again with a new slug, or a page was moved.",
).about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![ENTRY_MOVED, PUBLISHED_PATHS_CHANGED]
}

/// Payload of `content.entry_moved`: the page `before` and `after` the move (`parent_id`, `path`). Its subpages moved
/// with it: their `path` and version changed too, without an event of their own; read them again.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryMoved(pub Change<EntrySnapshot>);

impl Event for EntryMoved {
    const NAME: &'static str = "content.entry_moved";
}

/// Payload of `content.published_paths_changed`: every published address that changed, the entry's own and those of
/// its subpages. Purge cached pages at each `old_path`; links to it should now lead to `path`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PublishedPathsChanged {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    /// The entry that was moved or published.
    pub entry_id: Uuid,
    /// `post` or `page`: a post's `path` is `/<slug>`, under the website's own prefix for posts.
    pub kind: String,
    /// Language of the entry and its subpages.
    pub locale: String,
    pub changes: Vec<PathChange>,
}

impl Event for PublishedPathsChanged {
    const NAME: &'static str = "content.published_paths_changed";
}
