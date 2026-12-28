//! Địa chỉ của mục đang bị ẩn vì lý do pháp lý phải tiếp tục trả 451: không nội dung hay chuyển hướng nào khác được chiếm địa chỉ
//! đang đăng và các địa chỉ cũ (chuyển hướng tự động) của nó cho tới khi gỡ ẩn.
//!
//! Tính theo địa chỉ ĐẦY ĐỦ như người đọc gõ: trang, bài viết (dưới tiền tố), chuyển hướng `site` và chuyển hướng `post` là
//! bốn thứ khác nhau trong database nhưng có thể cùng một địa chỉ, và `public.rs::resolve` chỉ trả thứ đứng trước. Xét mọi tiền
//! tố đang dùng ở các website, và cả tiền tố cũ (địa chỉ dưới đó vẫn trả 451).
//!
//! Ba việc có thể để thứ khác hiện ra thay 451, mỗi việc một cửa: thứ khác vào địa chỉ đó ([`ensure_free`]), chính mục rời đi để lộ thứ nó đang
//! che ([`ensure_kept`]), và đổi tiền tố của website ([`ensure_mounts`]). Hai cửa sau so bậc của `resolve` ([`Rank`]).
//!
//! Giới hạn: chuyển hướng tay đặt ở địa chỉ cũ TRƯỚC lúc ẩn vẫn thắng; người vận hành đổi tiền tố bằng biến môi trường, hay gộp hai khách,
//! thì không qua đây.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::addresses::{AddressBook, Mounts, scope_of};
use crate::permissions::CONTENT_READ;
use crate::prefix_history::{self, UsedPrefix};
use crate::public::PublishedListing;
use crate::redirects::{AUTO, GONE, MANUAL, Redirect, SITE};
use crate::redirects_auto::{AddressMove, path_reserved};
use crate::redirects_chain::scopes;
use crate::restrictions::{Restriction, entry_restricted};
use crate::scope;
use crate::service::EntryKind;
use crate::terms_model::TermText;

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
    /// Đang đăng ở đó; không thì là địa chỉ cũ (chuyển hướng tự động).
    live: bool,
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
        live: true,
    });
    let former = former
        .into_iter()
        .filter_map(|(id, scope, path)| Some(Kept { id: id?, scope, path, live: false }));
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

/// Mục đang ẩn loại `kind` rời một địa chỉ (gỡ, lưu trữ, chuyển trang) mà ở đó có thứ khác bị nó che: bài viết cùng địa chỉ, chuyển hướng của
/// người quản trị hay của trang khác. Rời đi là thứ ấy hiện ra thay cho 451, nên từ chối.
pub(crate) async fn ensure_kept(
    transaction: &TenantTx,
    mounts: &Mounts,
    kind: &str,
    locale: &str,
    moves: &[&AddressMove],
) -> Result<(), Error> {
    let leaving: Vec<(Uuid, &str)> =
        // Chỉ mục mới bị ẩn được; chuyên mục / thẻ thì không.
        moves
            .iter()
            .filter_map(|change| Some((change.owner.entry()?, change.old.as_deref()?)))
            .collect();
    if leaving.is_empty() {
        return Ok(());
    }
    let hidden = hidden(transaction, locale).await?;
    let own = scope_of(kind);
    // Rời đi thì mục còn trả lời ở đó bằng chuyển hướng tự động của nó.
    let left: HashMap<String, Rank> = leaving
        .into_iter()
        .filter(|(id, _)| hidden.contains_key(id))
        .flat_map(|(_, path)| mounts.full(own, path))
        .map(|address| (address, Rank::redirect(own)))
        .collect();
    match covered(transaction, mounts, locale, &hidden, &left).await?.pop_first() {
        Some(address) => Err(address_used(&address)),
        None => Ok(()),
    }
}

/// Đổi tiền tố website từ `old` sang `new` làm thứ khác hiện ra ở một địa chỉ của mục đang bị ẩn (chuyên mục nhận tiền tố cũ của bài viết, bài
/// viết dời lên gốc…): từ chối. Chỗ đã bị che từ trước thì không tính.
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
    let mut by_locale: HashMap<String, HashMap<Uuid, Uuid>> = HashMap::new();
    for (locale, id, org) in rows {
        by_locale.entry(locale).or_default().insert(id, org);
    }
    let (old, new) = (old.mounts(tenant).await?, new.mounts(tenant).await?);
    let history = prefix_history::all(transaction).await?;
    for (locale, hidden) in &by_locale {
        let kept = kept(transaction, hidden).await?;
        // Bậc mà mục trả lời ở từng địa chỉ của nó, theo tiền tố của `mounts`.
        let ranks = |mounts: &Mounts| -> HashMap<String, Rank> {
            let mut ranks: HashMap<String, Rank> = HashMap::new();
            for one in &kept {
                let now = mounts.full(&one.scope, &one.path);
                for address in one.everywhere(&old, &history) {
                    let rank = match (now.contains(&address), one.live) {
                        (true, true) => Rank::live(&one.scope),
                        (true, false) => Rank::redirect(&one.scope),
                        (false, _) => Rank::FORMER,
                    };
                    let known = ranks.entry(address).or_insert(rank);
                    *known = rank.min(*known);
                }
            }
            ranks
        };
        let after = covered(transaction, &new, locale, hidden, &ranks(&new)).await?;
        if after.is_empty() {
            continue;
        }
        let before = covered(transaction, &old, locale, hidden, &ranks(&old)).await?;
        if let Some(address) = after.difference(&before).next() {
            return Err(address_used(address));
        }
    }
    Ok(())
}

/// Bậc của một thứ khi `PublicService::resolve` tra địa chỉ; nhỏ thì trả trước.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank(usize);

impl Rank {
    /// Thứ ở dưới tiền tố từng dùng: tra sau cùng.
    const FORMER: Rank = Rank(usize::MAX);

    /// Đang hiện: trang, rồi bài viết, chuyên mục, thẻ.
    fn live(scope: &str) -> Rank {
        let scopes = scopes();
        Rank(scopes.iter().position(|one| one == scope).unwrap_or(scopes.len()))
    }

    /// Chuyển hướng, cùng thứ tự đó, sau mọi thứ đang hiện.
    fn redirect(scope: &str) -> Rank {
        Rank(scopes().len() + 1 + Rank::live(scope).0)
    }
}

/// Trong các địa chỉ đầy đủ `held` (kèm bậc mà mục đang bị ẩn trả lời ở đó), những địa chỉ mà một thứ KHÔNG bị ẩn được trả trước. Chuyên mục
/// chưa có bài cũng tính: có bài là nó hiện.
async fn covered(
    transaction: &TenantTx,
    mounts: &Mounts,
    locale: &str,
    hidden: &HashMap<Uuid, Uuid>,
    held: &HashMap<String, Rank>,
) -> Result<BTreeSet<String>, Error> {
    let mut found = BTreeSet::new();
    if held.is_empty() {
        return Ok(found);
    }
    let mut meet = |scope: &str, path: &str, before: &dyn Fn(Rank) -> bool| {
        let places = mounts.full(scope, path).into_iter();
        found.extend(places.filter(|address| held.get(address).is_some_and(|own| before(*own))));
    };
    let stored: BTreeSet<String> = held.keys().flat_map(|address| mounts.stored(address)).collect();
    let live: Vec<(Uuid, String, String)> = transaction
        .find::<PublishedListing>()
        .filter(
            PublishedListing::KIND
                .is_in([EntryKind::Page, EntryKind::Post].map(|kind| kind.as_str().to_owned())),
        )
        .filter(PublishedListing::LOCALE.eq(locale.to_owned()))
        .filter(PublishedListing::PATH.is_in(stored.iter().cloned()))
        .select((PublishedListing::ENTRY_ID, PublishedListing::KIND, PublishedListing::PATH))
        .all()
        .await?;
    for (_, kind, path) in live.iter().filter(|(id, ..)| !hidden.contains_key(id)) {
        let scope = scope_of(kind);
        meet(scope, path, &|own| Rank::live(scope) < own);
    }
    let slugs = stored.iter().filter_map(|path| path.strip_prefix('/')).map(str::to_owned);
    let terms: Vec<(String, String)> = transaction
        .find::<TermText>()
        .filter(TermText::LOCALE.eq(locale.to_owned()))
        .filter(TermText::KIND.is_in(["category", "tag"].map(str::to_owned)))
        .filter(TermText::SLUG.is_in(slugs))
        .select((TermText::KIND, TermText::SLUG))
        .all()
        .await?;
    for (kind, slug) in &terms {
        let scope = scope_of(kind);
        meet(scope, &format!("/{slug}"), &|own| Rank::live(scope) < own);
    }
    // Chuyển hướng tay của người quản trị ghi địa chỉ đầy đủ (`site`); một chuyển hướng `post` đã sửa tay thì ghi phần sau
    // tiền tố.
    let redirects: Vec<Redirect> = transaction
        .find::<Redirect>()
        .filter(Redirect::LOCALE.eq(locale.to_owned()))
        .filter(Redirect::SCOPE.is_in(scopes()))
        .filter(Redirect::FROM_PATH.is_in(stored))
        .all()
        .await?;
    for row in &redirects {
        let auto = row.source == AUTO;
        // Địa chỉ cũ của một mục cũng đang bị ẩn: vẫn là 451. 410 tự động của một trang thì nhường mọi thứ sau nó.
        let same = auto && row.entry_id.is_some_and(|id| hidden.contains_key(&id));
        if same || (auto && row.scope == SITE && row.status_code == GONE) {
            continue;
        }
        let rank = Rank::redirect(&row.scope);
        // Cùng bậc là cùng một chỗ trong bảng: chuyển hướng tự động ở đó về tay mục vừa rời đi, chuyển hướng tay thì không.
        meet(&row.scope, &row.from_path, &|own| {
            rank < own || (rank == own && row.source == MANUAL)
        });
    }
    Ok(found)
}

fn address_used(path: &str) -> Error {
    Error::conflict(
        "content.restricted_address_used",
        "Content at the address `{path}` is hidden for legal reasons, and this change would let something else of this tenant \
         show there. Change the address of the other one, or delete it, first.",
    )
    .with_param("path", path)
}
