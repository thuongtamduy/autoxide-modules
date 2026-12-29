//! Chuyển mục sang nút tổ chức (website) khác — `POST /entries/{id}/transfer`, tool `transfer_entry`.
//!
//! Luật (lý do ở `docs/DECISIONS.md`):
//! - Đi cùng nhau: mục, mọi bản dịch của nó, và (trang) mọi trang con, cùng bản dịch của chúng — nhóm bản dịch và cây
//!   trang luôn nằm trong một website. Tối đa [`FAMILY_MAX`] mục một lần. Trang còn trang cha ở lại thì 409
//!   `content.transfer_has_parent` (lên gốc trước): chuyển nút không bao giờ đổi địa chỉ.
//! - Quyền ghi ở CẢ hai nút: `content.write`; có mục đang đăng thì thêm `content.publish` (nội dung rời một website và
//!   hiện ngay ở website kia). Bản đang đăng mang nhãn `ai_generated` thì chỉ một người chuyển được, như khi đăng.
//! - Chuyên mục / thẻ, tác giả gắn với mục: nút mới thấy được hết thì giữ, còn cái không thấy thì 409
//!   `content.transfer_links_not_visible` — người dùng gỡ trước, không gỡ ngầm.
//! - Còn lịch đăng / gỡ đang chờ: 409 `content.transfer_has_schedule` — lịch chạy bằng quyền và phiên bản lúc hẹn, chuyển
//!   xong là hỏng; không huỷ ngầm (mất lịch gỡ là bài ở lại mãi).
//! - Địa chỉ duy nhất trong cả khách nên không đụng mục khác; đụng chuyển hướng TAY của website đích thì 409 như khi đăng;
//!   mục sang đó mà hiện ra ở địa chỉ của một mục đang bị ẩn vì lý do pháp lý thì 409 `content.restricted_address_used`.
//!   Chuyển hướng tự động của mục (địa chỉ cũ của nó) đi theo mục.
//! - Mọi bảng chép nút của mục (`content_published`, `content_entry_ai`, `content_schedule`) đổi cùng transaction; mỗi mục
//!   một event `content.entry_transferred`.
//!
//! Khoá: LUÔN lấy khoá cây trang của khách trước (kể cả bài viết), rồi các dòng mục, rồi khoá chuyển hướng. Hai lệnh
//! chuyển của một khách nhờ đó chạy lần lượt, nên khoá nhiều dòng mục không kẹt nhau; các lệnh khác không giữ hai dòng
//! mục mà không có khoá cây.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel, EntryAi};
use crate::authors::{Author, EntryAuthor};
use crate::entity::{Entry, EntryListing};
use crate::permissions::{CONTENT_PUBLISH, CONTENT_READ, CONTENT_WRITE};
use crate::public::PublishedListing;
use crate::publish::{PUBLISHED, Published};
use crate::redirects::{self, AUTO, MANUAL, Redirect};
use crate::redirects_auto;
use crate::restrictions::Restriction;
use crate::restrictions_hold;
use crate::schedules::{PENDING, Schedule};
use crate::scope;
use crate::service::{EntryService, not_found};
use crate::terms_model::{EntryTerm, Term};
use crate::tree;

/// Số mục tối đa đi cùng trong một lần chuyển (bản dịch, trang con): giữ transaction ngắn và câu `IN (…)` nhỏ.
pub(crate) const FAMILY_MAX: usize = 200;
/// Số id nêu trong câu lỗi (chuyên mục / tác giả không thấy được): đủ để xử lý từng đợt.
const NAMED_MAX: usize = 20;

impl EntryService {
    /// Chuyển mục `id` (cùng bản dịch, trang con) sang nút `org`. `expected`: phiên bản của mục `id` (`If-Match`). Đã ở
    /// nút đó: trả nguyên, không ghi gì.
    pub(crate) async fn transfer(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        org: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        // Đọc cài đặt: ngoài transaction.
        let mounts = self.mounts(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        tree::lock_tree(&transaction, tenant).await?;
        let entry = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        let hidden = || not_found(id);
        // Quyền trước, phiên bản sau (như mọi lệnh ghi của mục).
        scope::write(principal, &transaction, &CONTENT_WRITE, entry.org_id, hidden).await?;
        if expected.is_some_and(|expected| expected != entry.updated_at) {
            return Err(version::changed());
        }
        if entry.org_id == org {
            return Ok(entry);
        }
        let family = lock_family(&transaction, id).await?;
        let live = family.iter().any(|member| member.status == PUBLISHED);
        // Nút cũ: mọi thành viên cùng nút với mục (luật của bản dịch và cây trang); vẫn kiểm từng nút để dữ liệu lệch
        // không thành đường ghi vào website khác.
        let sources: BTreeSet<Uuid> = family.iter().map(|member| member.org_id).collect();
        for source in sources {
            scope::write(principal, &transaction, &CONTENT_WRITE, source, hidden).await?;
            if live {
                scope::write(principal, &transaction, &CONTENT_PUBLISH, source, hidden).await?;
            }
        }
        // Nút mới: ngoài phạm vi hay không có thì cùng một lỗi 403 `org_out_of_scope`.
        principal.require_write_at(&transaction, &CONTENT_WRITE, scope::target(org)).await?;
        if live {
            principal.require_write_at(&transaction, &CONTENT_PUBLISH, scope::target(org)).await?;
        }

        if let Some(hidden) = family.iter().find(|member| member.restricted) {
            return Err(crate::restrictions::entry_restricted(hidden.id));
        }
        ensure_tree_moves_whole(&family)?;
        let ids: Vec<Uuid> = family.iter().map(|member| member.id).collect();
        let published = transaction
            .find::<PublishedListing>()
            .filter(PublishedListing::ENTRY_ID.is_in(ids.clone()))
            .order_asc(PublishedListing::ENTRY_ID)
            .all()
            .await?;
        // Đưa một bản AI tạo lên một website là việc của người chịu trách nhiệm đăng, như `ai_label::at_publish`.
        if !ai_label::is_person(principal)
            && let Some(row) =
                published.iter().find(|row| AiLabel::stored(&row.ai_label) == AiLabel::Generated)
        {
            return Err(ai_label::review_required(row.entry_id));
        }
        ensure_no_schedule(&transaction, &ids).await?;
        let chain = scope::chain(&transaction, tenant, org).await?;
        ensure_links_visible(&transaction, &ids, &chain).await?;
        redirects::lock(&transaction, tenant).await?;
        ensure_addresses_free(&transaction, tenant, principal, &published, org, &chain).await?;
        restrictions_hold::ensure_transfer(&transaction, tenant, &mounts, &published, &ids, org)
            .await?;

        let now = Timestamp::now();
        set_unit(&transaction, &ids, org, now).await?;
        let paths: HashMap<Uuid, String> =
            published.into_iter().map(|row| (row.entry_id, row.path)).collect();
        for member in &family {
            let event = EntryTransferred {
                entry_id: member.id,
                kind: member.kind.clone(),
                locale: member.locale.clone(),
                status: member.status.clone(),
                previous_org_id: member.org_id,
                org_id: org,
                published_path: paths.get(&member.id).cloned(),
                requested_entry_id: id,
            };
            let subject = crate::events::subject(member.id);
            self.outbox()
                .record(&transaction, tenant, Actor::from(principal), subject, &event)
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(entry_id = %id, org_id = %org, entries = ids.len(), "content entry transferred");
        Ok(Entry { org_id: org, updated_at: now, ..entry })
    }
}

/// Khoá và trả mọi mục đi cùng mục `id` (gồm chính nó): bản dịch của một thành viên, trang con của một thành viên, lặp
/// tới khi hết. Gọi khi đã khoá cây trang.
async fn lock_family(transaction: &TenantTx, id: Uuid) -> Result<Vec<EntryListing>, Error> {
    let mut locked: HashMap<Uuid, EntryListing> = HashMap::new();
    let mut waiting: BTreeSet<Uuid> = BTreeSet::from([id]);
    while !waiting.is_empty() {
        if locked.len() + waiting.len() > FAMILY_MAX {
            return Err(too_large());
        }
        // Khoá dòng TRƯỚC khi hỏi nhóm của nó: lệnh tạo bản dịch đang chạy giữ khoá dòng gốc, nên hỏi sau khi có khoá
        // thì thấy bản dịch vừa tạo.
        let rows = transaction
            .find::<EntryListing>()
            .filter(EntryListing::ID.is_in(waiting.iter().copied()))
            .order_asc(EntryListing::ID)
            .for_update()
            .all()
            .await?;
        let groups: BTreeSet<Uuid> = rows.iter().map(|row| row.translation_group_id).collect();
        let parents: Vec<Option<Uuid>> = rows.iter().map(|row| Some(row.id)).collect();
        // `limit`: đủ để biết là quá nhiều, không đọc cả cây lớn.
        let limit = FAMILY_MAX as u64 + 1;
        let translations: Vec<(Uuid,)> = transaction
            .find::<EntryListing>()
            .filter(EntryListing::TRANSLATION_GROUP_ID.is_in(groups))
            .limit(limit)
            .select((EntryListing::ID,))
            .all()
            .await?;
        let children: Vec<(Uuid,)> = transaction
            .find::<EntryListing>()
            .filter(EntryListing::PARENT_ID.is_in(parents))
            .limit(limit)
            .select((EntryListing::ID,))
            .all()
            .await?;
        locked.extend(rows.into_iter().map(|row| (row.id, row)));
        waiting = translations
            .into_iter()
            .chain(children)
            .map(|(id,)| id)
            .filter(|id| !locked.contains_key(id))
            .collect();
    }
    Ok(connected(locked, id))
}

/// Các dòng thật sự nối với `id` theo dữ liệu ĐÃ KHOÁ: một bản dịch bị gỡ khỏi nhóm giữa lúc hỏi và lúc khoá thì không
/// đi theo. Sắp theo id.
fn connected(rows: HashMap<Uuid, EntryListing>, id: Uuid) -> Vec<EntryListing> {
    let mut inside: HashSet<Uuid> = HashSet::from([id]);
    let mut groups: HashSet<Uuid> = HashSet::new();
    loop {
        let before = (inside.len(), groups.len());
        for row in rows.values() {
            let child = row.parent_id.is_some_and(|parent| inside.contains(&parent));
            if child || groups.contains(&row.translation_group_id) {
                inside.insert(row.id);
            }
            if inside.contains(&row.id) {
                groups.insert(row.translation_group_id);
            }
        }
        if (inside.len(), groups.len()) == before {
            break;
        }
    }
    let mut family: Vec<EntryListing> =
        rows.into_values().filter(|row| inside.contains(&row.id)).collect();
    family.sort_by_key(|row| row.id);
    family
}

/// Trang cha của mỗi trang phải đi cùng: trang cha và trang con luôn ở một website.
fn ensure_tree_moves_whole(family: &[EntryListing]) -> Result<(), Error> {
    let inside: HashSet<Uuid> = family.iter().map(|member| member.id).collect();
    for member in family {
        if let Some(parent) = member.parent_id.filter(|parent| !inside.contains(parent)) {
            return Err(Error::conflict(
                "content.transfer_has_parent",
                "Page `{id}` is under page `{parent_id}`, which stays; move it to the top first.",
            )
            .with_param("id", member.id)
            .with_param("parent_id", parent));
        }
    }
    Ok(())
}

async fn ensure_no_schedule(transaction: &TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    let waiting = transaction
        .find::<Schedule>()
        .filter(Schedule::ENTRY_ID.is_in(ids.to_vec()))
        .filter(Schedule::STATUS.eq(PENDING.to_owned()))
        .order_asc(Schedule::ID)
        .limit(1)
        .one()
        .await?;
    match waiting {
        None => Ok(()),
        Some(schedule) => Err(Error::conflict(
            "content.transfer_has_schedule",
            "Schedule `{schedule_id}` of entry `{id}` is still waiting; cancel it first, then make it again.",
        )
        .with_param("id", schedule.entry_id)
        .with_param("schedule_id", schedule.id)),
    }
}

/// Mọi chuyên mục / thẻ, tác giả gắn với các mục phải ở một nút trong `chain` (nút mới và các nút trên nó) — cùng luật
/// với lúc gắn (`set_entry_terms`, `set_entry_authors`).
async fn ensure_links_visible(
    transaction: &TenantTx,
    ids: &[Uuid],
    chain: &[Uuid],
) -> Result<(), Error> {
    let linked: BTreeSet<Uuid> = transaction
        .find::<EntryTerm>()
        .filter(EntryTerm::ENTRY_ID.is_in(ids.to_vec()))
        .select((EntryTerm::TERM_ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,): (Uuid,)| id)
        .collect();
    let terms: Vec<Uuid> = transaction
        .find::<Term>()
        .filter(Term::ID.is_in(linked))
        .all()
        .await?
        .into_iter()
        .filter(|term| !chain.contains(&term.org_id))
        .map(|term| term.id)
        .collect();
    let linked: BTreeSet<Uuid> = transaction
        .find::<EntryAuthor>()
        .filter(EntryAuthor::ENTRY_ID.is_in(ids.to_vec()))
        .select((EntryAuthor::AUTHOR_ID,))
        .all()
        .await?
        .into_iter()
        .map(|(id,): (Uuid,)| id)
        .collect();
    let authors: Vec<Uuid> = transaction
        .find::<Author>()
        .filter(Author::ID.is_in(linked))
        .all()
        .await?
        .into_iter()
        .filter(|author| !chain.contains(&author.org_id))
        .map(|author| author.id)
        .collect();
    if terms.is_empty() && authors.is_empty() {
        return Ok(());
    }
    Err(Error::conflict(
        "content.transfer_links_not_visible",
        "The other unit cannot use some categories, tags or authors of the entries that move; take them off first \
         (terms: {term_ids}; authors: {author_ids}).",
    )
    .with_param("term_ids", named(terms))
    .with_param("author_ids", named(authors)))
}

/// Danh sách id cho câu lỗi, tối đa [`NAMED_MAX`]; rỗng thì `-`.
fn named(mut ids: Vec<Uuid>) -> String {
    if ids.is_empty() {
        return "-".to_owned();
    }
    ids.sort_unstable();
    ids.iter().take(NAMED_MAX).map(Uuid::to_string).collect::<Vec<_>>().join(", ")
}

/// Địa chỉ đang đăng không trùng chuyển hướng TAY mà một website sẽ thấy mục (nút mới, nút trên, nút dưới nó) đang
/// dùng: mục sẽ che mất chuyển hướng đó. Cùng mã lỗi với khi đăng (`redirects_auto::follow`). Chuyển hướng tay của
/// website cũ không tính: chuyển xong nó mới có tác dụng, dẫn người đọc cũ sang địa chỉ mới.
async fn ensure_addresses_free(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    published: &[PublishedListing],
    org: Uuid,
    chain: &[Uuid],
) -> Result<(), Error> {
    if published.is_empty() {
        return Ok(());
    }
    let found = transaction
        .find::<Redirect>()
        // `locale`, `scope` đứng trước `from_path` trong index unique của nguồn: thiếu chúng thì phải duyệt mọi chuyển
        // hướng của khách trong lúc giữ khoá.
        .filter(
            Redirect::LOCALE
                .is_in(published.iter().map(|row| row.locale.clone()).collect::<BTreeSet<_>>()),
        )
        .filter(Redirect::SCOPE.is_in([redirects::SITE.to_owned(), redirects::POSTS.to_owned()]))
        .filter(Redirect::FROM_PATH.is_in(published.iter().map(|row| row.path.clone())))
        .filter(Redirect::SOURCE.eq(MANUAL.to_owned()))
        .order_asc(Redirect::ID)
        .all()
        .await?;
    for redirect in found {
        let hidden = published.iter().any(|row| {
            row.path == redirect.from_path
                && row.locale == redirect.locale
                && crate::addresses::scope_of(&row.kind) == redirect.scope
        });
        if !hidden {
            continue;
        }
        let on_target = chain.contains(&redirect.org_id)
            || scope::chain(transaction, tenant, redirect.org_id).await?.contains(&org);
        if !on_target {
            continue;
        }
        let readable =
            scope::allows(principal, transaction, &CONTENT_READ, redirect.org_id).await?;
        return Err(if readable {
            redirects_auto::path_has_redirect(&redirect.from_path)
        } else {
            redirects_auto::path_reserved(&redirect.from_path)
        });
    }
    Ok(())
}

/// Đặt nút `org` cho các mục `ids` và mọi bảng chép nút của mục. Phiên bản của mục đổi (nút là một phần của mục); bản đã
/// đăng giữ `updated_at` (nội dung người đọc thấy không đổi).
async fn set_unit(
    transaction: &TenantTx,
    ids: &[Uuid],
    org: Uuid,
    now: Timestamp,
) -> Result<(), Error> {
    transaction
        .update::<Entry>()
        .set(Entry::ORG_ID, org)
        .set(Entry::UPDATED_AT, now)
        .filter(Entry::ID.is_in(ids.to_vec()))
        .exec()
        .await?;
    transaction
        .update::<Published>()
        .set(Published::ORG_ID, org)
        .filter(Published::ENTRY_ID.is_in(ids.to_vec()))
        .exec()
        .await?;
    transaction
        .update::<EntryAi>()
        .set(EntryAi::ORG_ID, org)
        .filter(EntryAi::ENTRY_ID.is_in(ids.to_vec()))
        .exec()
        .await?;
    // Sổ các lệnh ẩn đã gỡ cũng là lịch sử của mục.
    transaction
        .update::<Restriction>()
        .set(Restriction::ORG_ID, org)
        .filter(Restriction::ENTRY_ID.is_in(ids.to_vec()))
        .exec()
        .await?;
    // Lịch đã xong / đã huỷ: lịch sử của mục, đi theo mục (lịch còn chờ đã bị chặn ở trên).
    transaction
        .update::<Schedule>()
        .set(Schedule::ORG_ID, org)
        .filter(Schedule::ENTRY_ID.is_in(ids.to_vec()))
        .exec()
        .await?;
    // Chuyển hướng tự động là địa chỉ cũ của mục: website mới giữ chúng, và người đăng ở nút mới dùng lại được địa chỉ
    // (`redirects_auto::follow` hỏi quyền ở nút của chuyển hướng).
    transaction
        .update::<Redirect>()
        .set(Redirect::ORG_ID, org)
        .set(Redirect::UPDATED_AT, now)
        .filter(Redirect::ENTRY_ID.is_in(ids.iter().map(|id| Some(*id))))
        .filter(Redirect::SOURCE.eq(AUTO.to_owned()))
        .exec()
        .await?;
    Ok(())
}

fn too_large() -> Error {
    Error::conflict(
        "content.transfer_too_large",
        "More than {max} entries (translations and subpages) would move together; move some subpages out first.",
    )
    .with_param("max", FAMILY_MAX)
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) const ENTRY_TRANSFERRED: EventInfo = EventInfo::of::<EntryTransferred>(
    "A post or page was transferred to another unit of the organization tree (website), with its translations and \
     subpages; one event for each entry.",
).about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![ENTRY_TRANSFERRED]
}

/// Payload of `content.entry_transferred`. Its automatic redirects (former addresses) went with it. When
/// `published_path` is set, purge cached pages at that address on the websites of both units.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryTransferred {
    pub entry_id: Uuid,
    /// `post` or `page`.
    pub kind: String,
    pub locale: String,
    /// `draft`, `published` or `archived`: unchanged by the transfer.
    pub status: String,
    /// The unit it left.
    pub previous_org_id: Uuid,
    /// The unit it is in now.
    pub org_id: Uuid,
    /// Address readers use, unchanged; `null` when it is not published. A post's is `/<slug>`, under the website's own
    /// prefix for posts.
    pub published_path: Option<String>,
    /// The entry the transfer was asked for; the others moved with it.
    pub requested_entry_id: Uuid,
}

impl Event for EntryTransferred {
    const NAME: &'static str = "content.entry_transferred";
}
