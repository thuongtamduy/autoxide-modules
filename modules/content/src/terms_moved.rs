//! Địa chỉ của chuyên mục / thẻ đổi thì địa chỉ cũ chuyển hướng như bài viết (`redirects_auto.rs`), cùng transaction với việc
//! đổi:
//! - đổi slug → 301 tới địa chỉ mới (ghi cả khi chuyên mục chưa có bài đăng: `resolve` chỉ đi theo khi trang đích đang hiện,
//!   nên tên của chuyên mục làm sẵn không lộ);
//! - xoá, hay bỏ một ngôn ngữ, khi trang của nó ĐANG hiện → 410 như bài đã xoá; trang chưa hiện (chưa có bài đăng) thì chỉ bỏ
//!   các chuyển hướng cũ, vì 410 sẽ nói ra rằng nó từng có.
//!
//! Tạo chuyên mục ở một địa chỉ cũ KHÔNG bỏ chuyển hướng ở đó: chuyên mục mới chưa có bài thì địa chỉ cũ vẫn phải dẫn tới
//! chuyên mục cũ; có bài rồi thì trang đang hiện thắng chuyển hướng. Chuyên mục chưa có bài đổi slug vào hay ra khỏi địa chỉ đó
//! cũng vậy (`AddressMove::shown`).

use std::collections::HashSet;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::addresses::Mounts;
use crate::canonical::{self, Addresses};
use crate::redirects::{self, AUTO, Redirect, RedirectDeleted};
use crate::redirects_auto::{self, AddressMove, Owner, Writer};
use crate::restrictions_hold;
use crate::terms_model::{EntryTerm, Term, TermText};
use crate::terms_read::{live_posts, subtree};

/// Chữ của `term` vừa đổi từ `before` thành `after`. Gọi sau khi đã ghi chữ mới (khoá chuyển hướng lấy sau cùng).
pub(crate) async fn texts_changed(
    transaction: &TenantTx,
    writer: &Writer<'_>,
    addresses: &Addresses,
    term: &Term,
    before: &[TermText],
    after: &[TermText],
) -> Result<(), Error> {
    let slug_in = |locale: &str| after.iter().find(|new| new.locale == locale).map(|new| &new.slug);
    let touched: Vec<TermText> =
        before.iter().filter(|old| slug_in(&old.locale) != Some(&old.slug)).cloned().collect();
    let live = live_locales(transaction, term.id, &touched).await?;
    let mut removed = Vec::new();
    for old in touched {
        match slug_in(&old.locale) {
            Some(slug) => {
                let shown = live.contains(&old.locale);
                let change = moved(term, &old.slug, Some(slug), shown);
                // Canonical trỏ chính trang này đi theo, như của bài.
                let paths = (format!("/{}", old.slug), format!("/{slug}"));
                let paths = (paths.0.as_str(), paths.1.as_str());
                let (tenant, locale) = (writer.tenant, &old.locale);
                canonical::follow_term(transaction, tenant, addresses, term, locale, paths).await?;
                redirects_auto::follow(transaction, writer, &term.kind, &old.locale, &[change])
                    .await?;
            }
            None => removed.push(old),
        }
    }
    let added = after.iter().filter(|new| before.iter().all(|old| old.locale != new.locale));
    arrived(transaction, writer.tenant, writer.mounts, term, added).await?;
    taken_down(transaction, writer, term, &removed, &live).await
}

/// Chữ `added` vừa được thêm cho `term` (chuyên mục mới, ngôn ngữ mới): không chuyển hướng nào phải ghi, nhưng địa chỉ mới, kể cả dưới tiền tố từng
/// dùng, không được là của mục đang bị ẩn vì lý do pháp lý.
pub(crate) async fn arrived(
    transaction: &TenantTx,
    tenant: &TenantContext,
    mounts: &Mounts,
    term: &Term,
    added: impl Iterator<Item = &TermText>,
) -> Result<(), Error> {
    for text in added {
        let new = AddressMove {
            owner: Owner::Term(term.id),
            org_id: term.org_id,
            old: None,
            new: Some(format!("/{}", text.slug)),
            shown: false,
        };
        let (kind, locale) = (&term.kind, &text.locale);
        restrictions_hold::ensure_moves(transaction, tenant, mounts, kind, locale, &[&new]).await?;
    }
    Ok(())
}

/// Các chữ `removed` của `term` vừa bị bỏ. `live`: ngôn ngữ mà trang của nó đang hiện TRƯỚC khi bỏ ([`live_locales`]).
pub(crate) async fn taken_down(
    transaction: &TenantTx,
    writer: &Writer<'_>,
    term: &Term,
    removed: &[TermText],
    live: &HashSet<String>,
) -> Result<(), Error> {
    for old in removed.iter().filter(|old| live.contains(&old.locale)) {
        let change = moved(term, &old.slug, None, true);
        redirects_auto::follow(transaction, writer, &term.kind, &old.locale, &[change]).await?;
    }
    let hidden: Vec<String> = removed
        .iter()
        .filter(|old| !live.contains(&old.locale))
        .map(|old| old.locale.clone())
        .collect();
    if hidden.is_empty() {
        return Ok(());
    }
    redirects::lock(transaction, writer.tenant).await?;
    let stale: Vec<Redirect> = transaction
        .find::<Redirect>()
        .filter(Redirect::TERM_ID.eq(Some(term.id)))
        .filter(Redirect::SOURCE.eq(AUTO.to_owned()))
        .filter(Redirect::LOCALE.is_in(hidden))
        .all()
        .await?;
    if stale.is_empty() {
        return Ok(());
    }
    let ids = stale.iter().map(|row| row.id);
    transaction.delete::<Redirect>().filter(Redirect::ID.is_in(ids)).exec().await?;
    for row in &stale {
        let event = RedirectDeleted(Change::deleted(redirects::snapshot(row)));
        redirects_auto::record(transaction, writer, row.id, &event).await?;
    }
    Ok(())
}

/// Các ngôn ngữ của `texts` mà trang của `term` đang hiện: cây con của nó có bài đang đăng ở ngôn ngữ đó.
pub(crate) async fn live_locales(
    transaction: &TenantTx,
    term: Uuid,
    texts: &[TermText],
) -> Result<HashSet<String>, Error> {
    let mut live = HashSet::new();
    if texts.is_empty() {
        return Ok(live);
    }
    let terms = subtree(transaction, term).await?;
    // Một câu mỗi ngôn ngữ (tối đa vài chục), dừng ở bài đầu tiên: rẻ hơn gom mọi bài của cây để lấy danh sách ngôn ngữ.
    for text in texts {
        if carries(transaction, &terms, &text.locale).await? {
            live.insert(text.locale.clone());
        }
    }
    Ok(live)
}

/// Trang của `term` đang hiện ở ngôn ngữ `locale` trên một website nào đó của khách.
pub(crate) async fn is_live(
    transaction: &TenantTx,
    term: Uuid,
    locale: &str,
) -> Result<bool, Error> {
    let terms = subtree(transaction, term).await?;
    carries(transaction, &terms, locale).await
}

/// Có bài đang đăng ở `locale` mang một trong các `terms`.
async fn carries(transaction: &TenantTx, terms: &[Uuid], locale: &str) -> Result<bool, Error> {
    let posts = live_posts(transaction, &[locale.to_owned()], None);
    transaction
        .find::<EntryTerm>()
        .filter(EntryTerm::TERM_ID.is_in(terms.to_vec()))
        .filter(EntryTerm::ENTRY_ID.in_sub(posts))
        .exists()
        .await
}

fn moved(term: &Term, old: &str, new: Option<&str>, shown: bool) -> AddressMove {
    AddressMove {
        owner: Owner::Term(term.id),
        org_id: term.org_id,
        old: Some(format!("/{old}")),
        new: new.map(|slug| format!("/{slug}")),
        shown,
    }
}
