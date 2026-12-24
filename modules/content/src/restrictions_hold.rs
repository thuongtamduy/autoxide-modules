//! Địa chỉ của mục đang bị ẩn vì lý do pháp lý phải tiếp tục trả 451: không nội dung hay chuyển hướng nào khác được chiếm địa chỉ
//! đang đăng và các địa chỉ cũ (chuyển hướng tự động) của nó cho tới khi gỡ ẩn.
//!
//! Tính theo địa chỉ ĐẦY ĐỦ như người đọc gõ: trang, bài viết (dưới tiền tố), chuyển hướng `site` và chuyển hướng `post` là
//! bốn thứ khác nhau trong database nhưng có thể cùng một địa chỉ, và `public.rs::resolve` chỉ trả thứ đứng trước. Xét mọi tiền
//! tố đang dùng ở các website, và cả tiền tố cũ (địa chỉ dưới đó vẫn trả 451).
//!
//! Giới hạn: chuyển hướng tay đặt ở địa chỉ cũ TRƯỚC lúc ẩn vẫn thắng.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use uuid::Uuid;

use crate::addresses::{Mounts, scope_of};
use crate::permissions::CONTENT_READ;
use crate::prefix_history;
use crate::public::PublishedListing;
use crate::redirects::{AUTO, MANUAL, Redirect};
use crate::redirects_auto::{AddressMove, path_reserved};
use crate::redirects_chain::scopes;
use crate::restrictions::{Restriction, entry_restricted};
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
    let old = prefix_history::all(transaction).await?;
    let places = |scope: &str, path: &str| {
        let mut places = mounts.full(scope, path);
        places.extend(prefix_history::former(&old, scope, path));
        places
    };
    let live = live.into_iter().map(|(id, kind, path)| (id, places(scope_of(&kind), &path)));
    let former =
        former.into_iter().filter_map(|(id, scope, path)| Some((id?, places(&scope, &path))));
    let held = live.chain(former).flat_map(|(id, all)| all.into_iter().map(move |one| (id, one)));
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

/// Mục đang ẩn loại `kind` rời một địa chỉ (gỡ, lưu trữ, chuyển trang) mà ở đó có chuyển hướng tay bị nó che: rời đi là chuyển
/// hướng ấy có tác dụng thay cho 451, nên từ chối.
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
    let left: HashMap<String, Uuid> = leaving
        .into_iter()
        .filter(|(id, _)| hidden.contains_key(id))
        .flat_map(|(id, path)| mounts.full(own, path).into_iter().map(move |one| (one, id)))
        .collect();
    if left.is_empty() {
        return Ok(());
    }
    // Chuyển hướng tay của người quản trị ghi địa chỉ đầy đủ (`site`); một chuyển hướng `post` đã sửa tay thì ghi phần sau
    // tiền tố.
    let stored = left.keys().flat_map(|address| mounts.stored(address));
    let manual: Vec<(String, String)> = transaction
        .find::<Redirect>()
        .filter(Redirect::LOCALE.eq(locale.to_owned()))
        .filter(Redirect::SCOPE.is_in(scopes()))
        .filter(Redirect::FROM_PATH.is_in(stored))
        .filter(Redirect::SOURCE.eq(MANUAL.to_owned()))
        .select((Redirect::SCOPE, Redirect::FROM_PATH))
        .all()
        .await?;
    let covered = manual.iter().flat_map(|(scope, path)| mounts.full(scope, path));
    match covered.into_iter().find_map(|address| left.get(&address).copied()) {
        Some(id) => Err(entry_restricted(id)),
        None => Ok(()),
    }
}
