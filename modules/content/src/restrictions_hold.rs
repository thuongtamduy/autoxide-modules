//! Địa chỉ của mục đang bị ẩn vì lý do pháp lý phải tiếp tục trả 451: không nội dung hay chuyển hướng nào khác được chiếm địa chỉ
//! đang đăng và các địa chỉ cũ (chuyển hướng tự động) của nó cho tới khi gỡ ẩn.
//!
//! Tính theo địa chỉ ĐẦY ĐỦ như người đọc gõ: trang, bài viết (dưới tiền tố), chuyển hướng `site` và chuyển hướng `post` là
//! bốn thứ khác nhau trong database nhưng có thể cùng một địa chỉ, và `public.rs::resolve` chỉ trả thứ đứng trước. Xét mọi tiền
//! tố đang dùng ở các website, và cả tiền tố cũ (địa chỉ dưới đó vẫn trả 451).
//!
//! Hai lớp:
//! - **Không ai vào đúng địa chỉ đó** ([`ensure_free`]), kể cả khi mục bị ẩn đang thắng: xét chung mọi website, vì địa chỉ là chung cả khách.
//! - **Không thay đổi nào làm 451 thành thứ khác** ([`ensure_moves`], [`ensure_redirect`], [`ensure_transfer`], [`ensure_mounts`]): chính mục rời đi để
//!   lộ thứ nó đang che, thứ khác vào một tiền tố từng dùng hay sang nút của website khác, website đổi tiền tố. Tính lại câu trả lời của từng website (`restrictions_view.rs`).
//!
//! Chuyên mục / thẻ không cần chặn: `public_resolve.rs` để 451 thắng chúng. Vẫn từ chối việc đưa TRANG của chúng vào địa chỉ đó, để người làm biết.
//!
//! Giới hạn: chuyển hướng tay đặt ở địa chỉ cũ TRƯỚC lúc ẩn vẫn thắng. Không qua đây: người vận hành đổi tiền tố bằng biến môi trường, gộp hai
//! khách, dời nút trong cây tổ chức, website chỉ gắn tên miền mà không khai trong `content.sites`. Đổi ngôn ngữ mặc định thì địa chỉ không có mã
//! ngôn ngữ dẫn tới bản dịch khác, là nội dung không bị ẩn: được phép.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::addresses::{AddressBook, Mounts, scope_of};
use crate::permissions::CONTENT_READ;
use crate::prefix_history::{self, UsedPrefix};
use crate::public::PublishedListing;
use crate::redirects::{AUTO, Redirect};
use crate::redirects_auto::{AddressMove, path_reserved};
use crate::restrictions::{Restriction, entry_restricted};
use crate::restrictions_view::{Answer, Content, Edit, Leaving, Seen, Stored, Website};
use crate::scope;

/// Các mục ở ngôn ngữ `locale` đang bị ẩn: id → nút. Đi trong index một phần của lệnh chưa gỡ, thường không dòng nào.
async fn hidden(transaction: &TenantTx, locale: &str) -> Result<HashMap<Uuid, Uuid>, Error> {
    let rows: Vec<(Uuid, Uuid)> = transaction
        .find::<Restriction>()
        .filter(Restriction::LIFTED_AT.is_null())
        .filter(Restriction::LOCALE.eq(locale.to_owned()))
        .select((Restriction::ENTRY_ID, Restriction::ORG_ID))
        .all()
        .await?;
    Ok(rows.into_iter().collect())
}

/// Một địa chỉ (như ghi trong bảng) mà mục `id` đang bị ẩn phải trả lời 451.
struct Kept {
    id: Uuid,
    scope: String,
    path: String,
}

impl Kept {
    /// Các địa chỉ đầy đủ của nó, kể cả dưới những tiền tố từng dùng.
    fn everywhere(&self, mounts: &Mounts, old: &[UsedPrefix]) -> Vec<String> {
        let mut places = mounts.full(&self.scope, &self.path);
        places.extend(prefix_history::former(old, &self.scope, &self.path));
        places
    }
}

/// Mọi địa chỉ đang và từng đăng của các mục `hidden`.
async fn kept(transaction: &TenantTx, hidden: &HashMap<Uuid, Uuid>) -> Result<Vec<Kept>, Error> {
    let live: Vec<(Uuid, String, String)> = transaction
        .find::<PublishedListing>()
        .filter(PublishedListing::ENTRY_ID.is_in(hidden.keys().copied()))
        .select((PublishedListing::ENTRY_ID, PublishedListing::KIND, PublishedListing::PATH))
        .all()
        .await?;
    let former: Vec<(Option<Uuid>, String, String)> = transaction
        .find::<Redirect>()
        .filter(Redirect::ENTRY_ID.is_in(hidden.keys().map(|id| Some(*id))))
        .filter(Redirect::SOURCE.eq(AUTO.to_owned()))
        .select((Redirect::ENTRY_ID, Redirect::SCOPE, Redirect::FROM_PATH))
        .all()
        .await?;
    let live = live.into_iter().map(|(id, kind, path)| Kept {
        id,
        scope: scope_of(&kind).to_owned(),
        path,
    });
    let former =
        former.into_iter().filter_map(|(id, scope, path)| Some(Kept { id: id?, scope, path }));
    Ok(live.chain(former).collect())
}

/// Các địa chỉ đầy đủ `wanted` (kèm mục sắp dùng nó, `None`: một chuyển hướng tay) không phải của mục khác đang bị ẩn. Người
/// làm đọc được mục đó thì 409 `content.entry_restricted`; không thì `content.path_reserved`, không lộ mục của website khác.
pub(crate) async fn ensure_free(
    transaction: &TenantTx,
    principal: &Principal,
    mounts: &Mounts,
    locale: &str,
    wanted: &HashMap<String, Option<Uuid>>,
) -> Result<(), Error> {
    if wanted.is_empty() {
        return Ok(());
    }
    let hidden = hidden(transaction, locale).await?;
    if hidden.is_empty() {
        return Ok(());
    }
    let old = prefix_history::all(transaction).await?;
    let held = kept(transaction, &hidden).await?;
    let held = held.iter().flat_map(|one| {
        one.everywhere(mounts, &old).into_iter().map(move |address| (one.id, address))
    });
    for (id, address) in held {
        // Chính mục đó quay về địa chỉ của mình thì không ai chiếm chỗ ai.
        if !wanted.get(&address).is_some_and(|taker| *taker != Some(id)) {
            continue;
        }
        let Some(org) = hidden.get(&id) else { continue };
        let readable = scope::allows(principal, transaction, &CONTENT_READ, *org).await?;
        return Err(if readable { entry_restricted(id) } else { path_reserved(&address) });
    }
    Ok(())
}

/// Các thay đổi địa chỉ đã đăng `moves` (chuyển hướng chưa ghi) của các thứ loại `kind` không làm địa chỉ của một mục đang bị ẩn trả thứ khác: chính mục rời
/// đi mà ở đó có thứ bị nó che, hay thứ khác vào một địa chỉ dưới tiền tố từng dùng.
pub(crate) async fn ensure_moves(
    transaction: &TenantTx,
    tenant: &TenantContext,
    mounts: &Mounts,
    kind: &str,
    locale: &str,
    moves: &[&AddressMove],
) -> Result<(), Error> {
    let hidden = hidden(transaction, locale).await?;
    if hidden.is_empty() {
        return Ok(());
    }
    let scope = scope_of(kind);
    let changes: Vec<Leaving<'_>> = moves
        .iter()
        .map(|change| Leaving {
            owner: change.owner,
            org: change.org_id,
            scope,
            old: change.old.as_deref(),
            new: change.new.as_deref(),
        })
        .collect();
    // Địa chỉ cũ hơn của chúng cũng đổi câu trả lời: 410 thành 301, hay ngược lại.
    let owned = Cond::any()
        .with(Redirect::ENTRY_ID.is_in(moves.iter().filter_map(|one| one.owner.entry()).map(Some)))
        .with(Redirect::TERM_ID.is_in(moves.iter().filter_map(|one| one.owner.term()).map(Some)));
    let mut touched: HashSet<Stored> = transaction
        .find::<Redirect>()
        .filter(owned)
        .filter(Redirect::SOURCE.eq(AUTO.to_owned()))
        .filter(Redirect::LOCALE.eq(locale.to_owned()))
        .select((Redirect::SCOPE, Redirect::FROM_PATH))
        .all()
        .await?
        .into_iter()
        .collect();
    let paths = moves.iter().flat_map(|change| [&change.old, &change.new]).flatten();
    touched.extend(paths.map(|path| (scope.to_owned(), path.clone())));
    let edit = Edit::Moves(&changes);
    ensure_answers(transaction, tenant, mounts, (locale, &hidden), &touched, &edit).await
}

/// Như [`ensure_moves`], cho chuyển hướng tay `row` sắp ghi.
pub(crate) async fn ensure_redirect(
    transaction: &TenantTx,
    tenant: &TenantContext,
    mounts: &Mounts,
    row: &Redirect,
) -> Result<(), Error> {
    let hidden = hidden(transaction, &row.locale).await?;
    if hidden.is_empty() {
        return Ok(());
    }
    let touched = HashSet::from([(row.scope.clone(), row.from_path.clone())]);
    let of = (row.locale.as_str(), &hidden);
    ensure_answers(transaction, tenant, mounts, of, &touched, &Edit::Redirect(row)).await
}

/// Như [`ensure_moves`], cho các mục `ids` sắp sang nút `org`: địa chỉ của chúng giữ nguyên, nhưng website của nút đó bắt đầu thấy chúng. `published`:
/// bản đăng của chúng.
pub(crate) async fn ensure_transfer(
    transaction: &TenantTx,
    tenant: &TenantContext,
    mounts: &Mounts,
    published: &[PublishedListing],
    ids: &[Uuid],
    org: Uuid,
) -> Result<(), Error> {
    let former: Vec<(String, String, String)> = transaction
        .find::<Redirect>()
        .filter(Redirect::ENTRY_ID.is_in(ids.iter().map(|id| Some(*id))))
        .filter(Redirect::SOURCE.eq(AUTO.to_owned()))
        .select((Redirect::LOCALE, Redirect::SCOPE, Redirect::FROM_PATH))
        .all()
        .await?;
    let live = published
        .iter()
        .map(|row| (row.locale.clone(), scope_of(&row.kind).to_owned(), row.path.clone()));
    let mut touched: BTreeMap<String, HashSet<Stored>> = BTreeMap::new();
    for (locale, scope, path) in live.chain(former) {
        touched.entry(locale).or_default().insert((scope, path));
    }
    for (locale, touched) in &touched {
        let hidden = hidden(transaction, locale).await?;
        if !hidden.is_empty() {
            let edit = Edit::Transfer { ids, org };
            ensure_answers(transaction, tenant, mounts, (locale, &hidden), touched, &edit).await?;
        }
    }
    Ok(())
}

/// `edit` sửa nội dung ở các chỗ `touched` mà không website nào thôi trả 451 để hiện thứ khác.
async fn ensure_answers(
    transaction: &TenantTx,
    tenant: &TenantContext,
    mounts: &Mounts,
    (locale, hidden): (&str, &HashMap<Uuid, Uuid>),
    touched: &HashSet<Stored>,
    edit: &Edit<'_>,
) -> Result<(), Error> {
    let history = prefix_history::all(transaction).await?;
    let used = prefix_history::used(mounts, tenant);
    let websites = Website::all(transaction, tenant, mounts, &history, &[&used]).await?;
    let mut kept = kept(transaction, hidden).await?;
    if let Edit::Moves(changes) = edit {
        // Bản đăng đã được ghi rồi: địa chỉ mà mục bị ẩn vừa rời không còn trong bảng.
        kept.extend(changes.iter().filter_map(|change| {
            let id = change.owner.entry().filter(|id| hidden.contains_key(id))?;
            Some(Kept { id, scope: change.scope.to_owned(), path: change.old?.to_owned() })
        }));
    }
    let mut places: HashSet<Stored> = HashSet::new();
    let mut asked: Vec<(&Website, String)> = Vec::new();
    for website in &websites {
        for address in addresses(website, &kept) {
            let own = website.places(&address);
            if own.iter().any(|place| touched.contains(place)) {
                places.extend(own);
                asked.push((website, address));
            }
        }
    }
    if asked.is_empty() {
        return Ok(());
    }
    let mut before = Content::read(transaction, locale, &places).await?;
    let mut after = before.clone();
    match edit {
        Edit::Moves(changes) => {
            before.undo(changes);
            after.follow(changes);
        }
        Edit::Redirect(row) => after.redirect(row),
        Edit::Transfer { ids, org } => after.transfer(ids, *org),
    }
    for (website, address) in asked {
        let now = before.answer(website, locale, hidden, &address);
        if uncovers(now, after.answer(website, locale, hidden, &address)) {
            return Err(address_used(&address));
        }
    }
    Ok(())
}

/// Mọi địa chỉ của các mục `kept` ở `website`, mỗi cái một lần, thứ tự cố định.
fn addresses(website: &Website, kept: &[Kept]) -> BTreeSet<String> {
    kept.iter().flat_map(|one| website.addresses(&one.scope, &one.path)).collect()
}

/// Thay đổi làm một địa chỉ đang trả 451 trả thứ khác, hay đưa trang của một chuyên mục / thẻ vào một địa chỉ phải trả 451 (người đọc mất trang
/// đó mà không ai biết). Trang đã ở đó từ trước thì không phải do thay đổi này.
fn uncovers(now: Seen, after: Seen) -> bool {
    now.answer == Answer::Hidden
        && match after.answer {
            Answer::Shown => true,
            Answer::Nothing => after.term,
            Answer::Hidden => after.page.is_some() && after.page != now.page,
        }
}

/// Đổi cài đặt website từ `old` sang `new` làm thứ khác hiện ra ở một địa chỉ của mục đang bị ẩn (chuyên mục nhận tiền tố cũ của bài viết, bài
/// viết dời lên gốc…): từ chối.
pub(crate) async fn ensure_mounts(
    transaction: &TenantTx,
    tenant: &TenantContext,
    old: &AddressBook,
    new: &AddressBook,
) -> Result<(), Error> {
    let rows: Vec<(String, Uuid, Uuid)> = transaction
        .find::<Restriction>()
        .filter(Restriction::LIFTED_AT.is_null())
        .select((Restriction::LOCALE, Restriction::ENTRY_ID, Restriction::ORG_ID))
        .all()
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut by_locale: BTreeMap<String, HashMap<Uuid, Uuid>> = BTreeMap::new();
    for (locale, id, org) in rows {
        by_locale.entry(locale).or_default().insert(id, org);
    }
    let (old, new) = (old.mounts(tenant).await?, new.mounts(tenant).await?);
    let history = prefix_history::all(transaction).await?;
    let (used, coming) = (prefix_history::used(&old, tenant), prefix_history::used(&new, tenant));
    let old = Website::all(transaction, tenant, &old, &history, &[&used]).await?;
    // Tiền tố mới cũng vào sổ ngay sau khi lưu, và website khác thấy nó như một tiền tố từng dùng.
    let new = Website::all(transaction, tenant, &new, &history, &[&used, &coming]).await?;
    let Some(whole) = old.first() else { return Ok(()) };
    let pairs: Vec<(Website, &Website)> = new
        .iter()
        .map(|after| {
            let known = old.iter().find(|before| before.key() == after.key()).cloned();
            // Website khai lần đầu: người đọc của nút đó tới giờ vào theo quy ước của cả khách.
            (known.unwrap_or_else(|| after.seen_as(whole)), after)
        })
        .collect();
    for (locale, hidden) in &by_locale {
        let kept = kept(transaction, hidden).await?;
        let mut places: HashSet<Stored> = HashSet::new();
        for (before, after) in &pairs {
            for address in addresses(before, &kept) {
                places.extend(before.places(&address));
                places.extend(after.places(&address));
            }
        }
        let content = Content::read(transaction, locale, &places).await?;
        for (before, after) in &pairs {
            for address in addresses(before, &kept) {
                let now = content.answer(before, locale, hidden, &address);
                if uncovers(now, content.answer(after, locale, hidden, &address)) {
                    return Err(address_used(&address));
                }
            }
        }
    }
    Ok(())
}

fn address_used(path: &str) -> Error {
    Error::conflict(
        "content.restricted_address_used",
        "Content at the address `{path}` is hidden for legal reasons, and this change would let something else of this tenant \
         show there. Change the address of the other one, or delete it, first.",
    )
    .with_param("path", path)
}
