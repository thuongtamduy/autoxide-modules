//! Chuyển hướng tự động: máy chủ ghi chuyển hướng khi địa chỉ đã đăng của một mục đổi hay thôi đăng, trong CÙNG
//! transaction với việc đổi đó (không qua event bất đồng bộ: người đọc không bao giờ gặp địa chỉ cũ chưa có chuyển
//! hướng, và lỗi chuyển hướng làm hỏng cả việc đổi chứ không mất lặng lẽ).
//!
//! Luật (ghi ở `docs/DECISIONS.md`):
//! - Mọi chuyển hướng tự động của mục X (`source = auto`, `entry_id = X`) trỏ THẲNG địa chỉ hiện tại của X: X đang
//!   đăng ở P thì là 301 → P; X không đăng (gỡ, lưu trữ, xoá) thì là 410. Địa chỉ của X đổi lần nữa thì viết lại tất cả,
//!   nên chuỗi tự gộp (A → B rồi B → C thành A → C, B → C) và chuyển hướng tự động không bao giờ nối nhau.
//! - Địa chỉ cũ B của X (đổi slug rồi đăng lại, chuyển trang, đổi slug trang cha, hay thôi đăng) nhận một chuyển hướng
//!   tự động của X — trừ khi ở B đã có chuyển hướng tay: tay thắng, máy chủ không đè.
//! - X được đăng vào địa chỉ mới P: chuyển hướng tự động đang ở P (của X hay mục khác) bị xoá — địa chỉ được dùng lại;
//!   chuyển hướng tay ở P thì từ chối (409 `content.path_has_redirect`): người quản trị quyết, xoá / sửa nó trước.
//! - Chuyển hướng tự động không tạo được vòng: nó chỉ trỏ tới địa chỉ đang đăng, nơi bản đăng thắng mọi chuyển hướng,
//!   và chuyển hướng tay đặt sau ở đó bị `redirects_chain.rs` chặn nếu thành vòng. Chuỗi qua nó dài hơn chuỗi tay trỏ
//!   vào nó đúng một bước (không kiểm lại độ dài).
//! - Phạm vi theo loại mục: trang dùng địa chỉ của website (`site`, chung với chuyển hướng tay), bài viết dùng phạm vi
//!   `post`, chuyên mục `category`, thẻ `tag` (website đặt các địa chỉ này dưới tiền tố của từng loại, `addresses.rs`).
//! - Chuyên mục / thẻ đi cùng đường này khi đổi slug hay bị xoá (`terms_moved.rs`), với X là chuyên mục / thẻ.
//!
//! Mọi thay đổi chuyển hướng chạy qua dòng khoá chuyển hướng của khách (`redirects::lock`), lấy SAU khoá cây trang và
//! khoá dòng mục (chuyển hướng tay chỉ lấy khoá này), nên thứ tự khoá cố định, không kẹt nhau.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::addresses::{Mounts, scope_of};
use crate::permissions::{CONTENT_MANAGE, CONTENT_PUBLISH, CONTENT_READ};
use crate::redirects::{
    self, AUTO, GONE, MANUAL, Redirect, RedirectCreated, RedirectDeleted, RedirectUpdated,
};
use crate::redirects_check::{self, PATH_MAX_BYTES};
use crate::restrictions_hold;
use crate::scope;
use crate::terms_moved;
use crate::tree;

/// Mã của chuyển hướng tự động khi mục còn đăng: địa chỉ đã chuyển hẳn.
const MOVED: i32 = 301;

/// Số chuyển hướng tự động cũ tối đa phải viết lại khi nhiều mục cùng đổi địa chỉ (trang và trang con đã đổi địa chỉ nhiều
/// lần): mỗi chuyển hướng một event trong transaction giữ khoá cây. Cùng lý do với `tree::SUBTREE_MAX`.
pub(crate) const REWRITTEN_MAX: usize = 4000;

/// Thứ có địa chỉ: mục, hay chuyên mục / thẻ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Owner {
    Entry(Uuid),
    Term(Uuid),
}

impl Owner {
    pub(crate) fn entry(self) -> Option<Uuid> {
        match self {
            Owner::Entry(id) => Some(id),
            Owner::Term(_) => None,
        }
    }

    pub(crate) fn term(self) -> Option<Uuid> {
        match self {
            Owner::Entry(_) => None,
            Owner::Term(id) => Some(id),
        }
    }

    /// Chủ của chuyển hướng tự động `row`.
    pub(crate) fn of(row: &Redirect) -> Option<Owner> {
        row.entry_id.map(Owner::Entry).or_else(|| row.term_id.map(Owner::Term))
    }
}

/// Địa chỉ đã đăng của một mục trước và sau một việc (`None`: không đăng).
#[derive(Debug, Clone)]
pub(crate) struct AddressMove {
    pub owner: Owner,
    /// Nút (website) của mục: chuyển hướng tự động mang nút của mục.
    pub org_id: Uuid,
    pub old: Option<String>,
    pub new: Option<String>,
    /// Trang ở các địa chỉ này đang hiện. Chuyên mục chưa có bài thì không: địa chỉ cũ của chuyên mục khác ở đó vẫn đang được
    /// dùng, nên nó đi qua mà không lấy.
    pub shown: bool,
}

impl AddressMove {
    /// `row` là địa chỉ cũ của chuyên mục / thẻ KHÁC. Chỉ chuyên mục / thẻ gặp: tạo chúng ở một địa chỉ cũ không bỏ chuyển hướng
    /// ở đó (`terms_moved.rs`), còn mục thì luôn bỏ khi đăng.
    fn passes(&self, row: &Redirect) -> bool {
        row.source == AUTO
            && self.owner.term().is_some()
            && Owner::of(row).is_some_and(|owner| owner != self.owner)
    }
}

/// Ai làm việc đổi địa chỉ, để ghi event của chuyển hướng.
pub(crate) struct Writer<'a> {
    pub outbox: &'a Outbox,
    pub tenant: &'a TenantContext,
    pub principal: &'a Principal,
    /// Tiền tố ở các website của khách, để so địa chỉ đầy đủ với mục đang bị ẩn (`restrictions_hold.rs`).
    pub mounts: &'a Mounts,
}

/// Theo các thay đổi địa chỉ đã đăng `moves` của các mục loại `kind`, ngôn ngữ `locale` (trong transaction của việc
/// đổi): xoá chuyển hướng tự động ở địa chỉ mới, ghi chuyển hướng tự động ở địa chỉ cũ, viết lại mọi chuyển hướng tự
/// động của mục cho trỏ địa chỉ hiện tại. Địa chỉ mới có chuyển hướng tay: 409 `content.path_has_redirect`. Nhiều mục
/// cùng đổi (trang và trang con) mà có hơn [`REWRITTEN_MAX`] chuyển hướng cũ: 409 `content.subtree_too_large`.
///
/// Số câu ĐỌC không tăng theo số mục (cả cây trang con đi qua đây một lần, trong lúc giữ khoá cây).
pub(crate) async fn follow(
    transaction: &TenantTx,
    writer: &Writer<'_>,
    kind: &str,
    locale: &str,
    moves: &[AddressMove],
) -> Result<(), Error> {
    let moves: Vec<&AddressMove> = moves.iter().filter(|change| change.old != change.new).collect();
    if moves.is_empty() {
        return Ok(());
    }
    redirects::lock(transaction, writer.tenant).await?;
    let place = Place { transaction, scope: scope_of(kind), locale };
    // Địa chỉ của mục đang bị ẩn vì lý do pháp lý phải tiếp tục trả 451: mục khác không vào được, và chính nó không rời đi để
    // lộ một chuyển hướng tay.
    let mounts = writer.mounts;
    let wanted: HashMap<String, Option<Uuid>> = moves
        .iter()
        .filter_map(|change| Some((change.new.as_deref()?, change.owner.entry())))
        .flat_map(|(path, entry)| {
            mounts.full(place.scope, path).into_iter().map(move |address| (address, entry))
        })
        .collect();
    restrictions_hold::ensure_free(transaction, writer.principal, mounts, locale, &wanted).await?;
    restrictions_hold::ensure_moves(transaction, writer.tenant, mounts, kind, locale, &moves)
        .await?;
    // Bước 1, cho mọi địa chỉ mới trước: địa chỉ mới của mục này không bao giờ là địa chỉ cũ của mục khác trong cùng
    // việc (phần cuối địa chỉ là slug đã đăng, duy nhất), nhưng làm hai bước thì không phụ thuộc điều đó.
    free_new_addresses(&place, writer, &moves).await?;
    // Bước 2: đích hiện tại của từng mục, chuyển hướng ở địa chỉ cũ, viết lại chuyển hướng tự động cũ hơn.
    let now = Timestamp::now();
    let mut at_old = place.at(moves.iter().filter_map(|change| change.old.as_deref())).await?;
    let mut mine = rewritten_of(transaction, locale, &moves).await?;
    // Chuyển hướng tự động sót lại ở một địa chỉ cũ (không xảy ra khi luật trên được giữ: địa chỉ đang đăng không có
    // chuyển hướng) được nhận về mục vừa rời địa chỉ đó, dù đang của mục nào.
    let left: HashSet<Uuid> =
        at_old.values().filter(|row| row.source == AUTO).map(|row| row.id).collect();
    let mut chains: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut created = Vec::new();
    for change in &moves {
        let target = match change.new.as_deref() {
            // Địa chỉ đã đăng ghép từ slug (chữ thường, số, `-`): không tới nhánh lỗi. Có tới thì dừng cả việc đổi
            // (lỗi máy chủ), không để chuyển hướng cũ trỏ vào địa chỉ mục vừa rời.
            Some(path) => Some(redirects_check::check_target(path).map_err(|problem| {
                Error::internal(format!("published address is not a redirect target: {problem:?}"))
            })?),
            None => None,
        };
        let (status, to_url, to_path) = match target {
            Some(target) => (MOVED, Some(target.url), target.path),
            None => (GONE, None, None),
        };
        let mut stale = mine.remove(&change.owner).unwrap_or_default();
        stale.retain(|row| {
            !left.contains(&row.id) && (row.status_code != status || row.to_url != to_url)
        });
        if let Some(old) = change.old.as_deref().and_then(source_key) {
            match at_old.remove(&old) {
                // Chuyên mục chưa hiện rời đi: địa chỉ vẫn dẫn tới chuyên mục cũ.
                Some(found) if !change.shown && change.passes(&found) => {}
                // Người quản trị đã quyết cho địa chỉ này: giữ. Nhưng chuyển hướng tay của website KHÁC thì website của
                // mục không thấy: mục đổi địa chỉ mà ở địa chỉ cũ không ghi được 301 là người đọc của nó gặp 404 lặng
                // lẽ, nên từ chối để người quản lý cả khách gỡ trước. Mục thôi đăng thì cho qua (404 thay cho 410, không
                // mất người đọc).
                Some(found) if found.source == MANUAL => {
                    if change.new.is_some() && found.org_id != change.org_id {
                        let chain = match chains.entry(change.org_id) {
                            Entry::Occupied(known) => known.into_mut(),
                            Entry::Vacant(slot) => slot.insert(
                                scope::chain(transaction, writer.tenant, change.org_id).await?,
                            ),
                        };
                        if !chain.contains(&found.org_id) {
                            return Err(old_path_reserved(&old));
                        }
                    }
                }
                // Địa chỉ cũ của chuyên mục đang hiện ở nút khác: người đọc ở đó đang dùng, mà mỗi địa chỉ chỉ có một chuyển
                // hướng. Kể cả nút trên: website này theo dòng đó cũng không tới được địa chỉ mới của chuyên mục vừa rời đi.
                // Dòng không còn dẫn tới đâu (410, chuyên mục chưa có bài) thì nhường, ở nhánh dưới.
                Some(found)
                    if change.passes(&found)
                        && found.org_id != change.org_id
                        && in_use(transaction, &found).await? =>
                {
                    if change.new.is_some() {
                        return Err(old_path_reserved(&old));
                    }
                }
                Some(found) => stale.push(found),
                None => created.push(Redirect {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(writer.tenant.id()),
                    org_id: change.org_id,
                    locale: locale.to_owned(),
                    from_path: old,
                    to_url: to_url.clone(),
                    to_path: to_path.clone(),
                    status_code: status,
                    created_at: now,
                    updated_at: now,
                    source: AUTO.to_owned(),
                    scope: place.scope.to_owned(),
                    entry_id: change.owner.entry(),
                    term_id: change.owner.term(),
                }),
            }
        }
        if stale.is_empty() {
            continue;
        }
        transaction
            .update::<Redirect>()
            .set(Redirect::ENTRY_ID, change.owner.entry())
            .set(Redirect::TERM_ID, change.owner.term())
            .set(Redirect::ORG_ID, change.org_id)
            .set(Redirect::STATUS_CODE, status)
            .set(Redirect::TO_URL, to_url.clone())
            .set(Redirect::TO_PATH, to_path.clone())
            .set(Redirect::UPDATED_AT, now)
            .filter(Redirect::ID.is_in(stale.iter().map(|row| row.id)))
            .exec()
            .await?;
        for row in stale {
            let after = Redirect {
                entry_id: change.owner.entry(),
                term_id: change.owner.term(),
                org_id: change.org_id,
                status_code: status,
                to_url: to_url.clone(),
                to_path: to_path.clone(),
                updated_at: now,
                ..row.clone()
            };
            let event = RedirectUpdated(Change::updated(
                redirects::snapshot(&row),
                redirects::snapshot(&after),
            ));
            record(transaction, writer, row.id, &event).await?;
        }
    }
    transaction.insert_many(created.iter().cloned()).exec().await?;
    for row in &created {
        let event = RedirectCreated(Change::created(redirects::snapshot(row)));
        record(transaction, writer, row.id, &event).await?;
    }
    Ok(())
}

/// Chuyển hướng tự động `row` của một chuyên mục / thẻ còn dẫn người đọc tới đâu đó: chuyên mục đang hiện ở ngôn ngữ của dòng.
async fn in_use(transaction: &TenantTx, row: &Redirect) -> Result<bool, Error> {
    match row.term_id.filter(|_| row.status_code != GONE) {
        Some(term) => terms_moved::is_live(transaction, term, &row.locale).await,
        None => Ok(false),
    }
}

/// Xoá chuyển hướng tự động ở các địa chỉ mới của `moves`; chuyển hướng tay, hay của website người làm không với tới, thì
/// từ chối.
async fn free_new_addresses(
    place: &Place<'_>,
    writer: &Writer<'_>,
    moves: &[&AddressMove],
) -> Result<(), Error> {
    let transaction = place.transaction;
    let mut at_new = place.at(moves.iter().filter_map(|change| change.new.as_deref())).await?;
    if at_new.is_empty() {
        return Ok(());
    }
    // Quyền của người làm ở nút của chuyển hướng: (đăng, đọc). Thường cả cây một nút.
    let mut rights: HashMap<Uuid, (bool, bool)> = HashMap::new();
    let mut removed = Vec::new();
    for change in moves {
        let Some(path) = change.new.as_deref().and_then(source_key) else { continue };
        let Some(found) = at_new.remove(&path) else { continue };
        let (publishes, readable) = match rights.entry(found.org_id) {
            Entry::Occupied(known) => *known.get(),
            Entry::Vacant(slot) => {
                let (principal, org) = (writer.principal, found.org_id);
                // Quyền của chính việc đang làm: đăng mục, hay quản lý chuyên mục / thẻ.
                let writes =
                    if change.owner.term().is_some() { &CONTENT_MANAGE } else { &CONTENT_PUBLISH };
                *slot.insert((
                    scope::allows(principal, transaction, writes, org).await?,
                    scope::allows(principal, transaction, &CONTENT_READ, org).await?,
                ))
            }
        };
        // Địa chỉ là chung cả khách: chuyển hướng của nút người làm không với tới (website khác) không bị xoá hay ghi
        // đè ngầm; báo địa chỉ đã có website khác dùng (không nói chi tiết chuyển hướng họ không xem được).
        let reachable = found.org_id == change.org_id || publishes;
        match (found.source == MANUAL, reachable, readable) {
            (true, _, true) => return Err(path_has_redirect(&path)),
            (true, _, false) | (false, false, _) => return Err(path_reserved(&path)),
            // Chuyên mục chưa có bài vào địa chỉ cũ của chuyên mục khác với tới được: địa chỉ vẫn dẫn tới chuyên mục cũ.
            (false, true, _) if !change.shown && change.passes(&found) => {}
            (false, true, _) => removed.push(found),
        }
    }
    let ids = removed.iter().map(|row| row.id);
    transaction.delete::<Redirect>().filter(Redirect::ID.is_in(ids)).exec().await?;
    for row in &removed {
        let event = RedirectDeleted(Change::deleted(redirects::snapshot(row)));
        record(transaction, writer, row.id, &event).await?;
    }
    Ok(())
}

/// Mọi chuyển hướng tự động của các mục trong `moves`, theo mục. Chuyên mục / thẻ có địa chỉ ở nhiều ngôn ngữ nên chỉ lấy
/// ngôn ngữ `locale` của việc này.
async fn rewritten_of(
    transaction: &TenantTx,
    locale: &str,
    moves: &[&AddressMove],
) -> Result<HashMap<Owner, Vec<Redirect>>, Error> {
    // Một việc đổi địa chỉ chỉ của mục, hay chỉ của chuyên mục / thẻ: câu lọc đi đúng một index.
    let entries: Vec<_> = moves.iter().map(|change| change.owner.entry()).collect();
    let terms: Vec<_> = moves.iter().map(|change| change.owner.term()).collect();
    let owned = match terms.iter().any(Option::is_some) {
        true => Cond::all()
            .with(Redirect::TERM_ID.is_in(terms))
            .with(Redirect::LOCALE.eq(locale.to_owned())),
        false => Redirect::ENTRY_ID.is_in(entries),
    };
    let mut find =
        transaction.find::<Redirect>().filter(owned).filter(Redirect::SOURCE.eq(AUTO.to_owned()));
    // Một mục đứng một mình không bị chặn: số địa chỉ cũ của nó là số lần người ta đổi địa chỉ nó, và chặn thì nó không
    // còn cách nào đổi được nữa.
    let capped = moves.len() > 1;
    if capped {
        find = find.limit(REWRITTEN_MAX as u64 + 1);
    }
    let rows = find.all().await?;
    if capped && rows.len() > REWRITTEN_MAX {
        return Err(tree::subtree_too_large(REWRITTEN_MAX));
    }
    let mut by_owner: HashMap<Owner, Vec<Redirect>> = HashMap::new();
    for row in rows {
        if let Some(owner) = Owner::of(&row) {
            by_owner.entry(owner).or_default().push(row);
        }
    }
    Ok(by_owner)
}

/// Nơi các chuyển hướng của một việc nằm: phạm vi và ngôn ngữ của mục.
struct Place<'a> {
    transaction: &'a TenantTx,
    scope: &'static str,
    locale: &'a str,
}

impl Place<'_> {
    /// Chuyển hướng đang có ở các địa chỉ `paths`, theo nguồn.
    async fn at(
        &self,
        paths: impl Iterator<Item = &str>,
    ) -> Result<HashMap<String, Redirect>, Error> {
        let paths: Vec<String> = paths.filter_map(source_key).collect();
        if paths.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = self
            .transaction
            .find::<Redirect>()
            .filter(Redirect::LOCALE.eq(self.locale.to_owned()))
            .filter(Redirect::SCOPE.eq(self.scope.to_owned()))
            .filter(Redirect::FROM_PATH.is_in(paths))
            .all()
            .await?;
        Ok(rows.into_iter().map(|row| (row.from_path.clone(), row)).collect())
    }
}

/// Khoá nguồn của địa chỉ đã đăng `path`. Địa chỉ ghép từ slug đã ở dạng chuẩn; `None` (không xảy ra) thì bỏ qua.
fn source_key(path: &str) -> Option<String> {
    redirects_check::normalize_path(path).filter(|path| path.len() <= PATH_MAX_BYTES)
}

pub(crate) async fn record<E: autoxide_kernel::event::Event>(
    transaction: &TenantTx,
    writer: &Writer<'_>,
    id: Uuid,
    event: &E,
) -> Result<(), Error> {
    writer
        .outbox
        .record(
            transaction,
            writer.tenant,
            Actor::from(writer.principal),
            redirects::subject(id),
            event,
        )
        .await?;
    Ok(())
}

pub(crate) fn path_reserved(path: &str) -> Error {
    Error::conflict(
        "content.path_reserved",
        "Another website of this tenant uses the address `{path}`; choose another slug, or ask an editor of the whole tenant.",
    )
    .with_param("path", path)
}

fn old_path_reserved(path: &str) -> Error {
    Error::conflict(
        "content.old_path_reserved",
        "The entry would leave the address `{path}`, where another website of this tenant has a redirect, so its readers would get \"not found\" instead of being sent on. Keep the address, or ask an editor of the whole tenant to delete that redirect first.",
    )
    .with_param("path", path)
}

pub(crate) fn path_has_redirect(path: &str) -> Error {
    Error::conflict(
        "content.path_has_redirect",
        "An editor made a redirect from `{path}`; delete or change that redirect before publishing an entry at this address.",
    )
    .with_param("path", path)
}
