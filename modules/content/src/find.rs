//! Ô tìm chung của core (`GET /kernel/find`): bài, trang, chuyên mục, thẻ. Đúng những gì `GET /content/entries` và `GET /content/terms` trả
//! cho cùng người gọi, kể cả bản nháp của người khác và bài đang bị ẩn vì lý do pháp lý.

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::pagination::{Order, PageQuery, PageRequest};
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::entity::EntryListing;
use crate::permissions::CONTENT_READ;
use crate::search;
use crate::service::{EntryKind, NO_OWNER};
use crate::terms::TermKind;
use crate::terms_model::{TEXTS_MAX, Term, TermName};

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    for kind in [EntryKind::Post, EntryKind::Page] {
        context.contribute::<dyn FinderSource>(Arc::new(Entries(kind)))?;
    }
    for kind in [TermKind::Category, TermKind::Tag] {
        context.contribute::<dyn FinderSource>(Arc::new(Terms(kind)))?;
    }
    Ok(())
}

/// Dòng phụ: ngôn ngữ và địa chỉ, để phân biệt hai thứ cùng tên.
fn place(locale: &str, path: &str) -> String {
    format!("{locale} · {path}")
}

struct Entries(EntryKind);

#[autoxide_kernel::async_trait]
impl FinderSource for Entries {
    fn kind(&self) -> &'static str {
        match self.0 {
            EntryKind::Post => "content.post",
            EntryKind::Page => "content.page",
        }
    }

    fn permission(&self) -> Permission {
        CONTENT_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        // Không có chữ thì bộ tìm liệt kê mọi thứ.
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let read = scope.tenant().db().read();
        let entries = read
            .find::<EntryListing>()
            .filter(scope.filter(EntryListing::ORG_ID, NO_OWNER)?)
            .filter(EntryListing::KIND.eq(self.0.as_str().to_owned()));
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let found = search::ENTRIES.page(entries, Some(&query.text), &page).await?;
        let found = found.data.into_iter().map(|entry| {
            Found::new(entry.id, entry.title).subtitle(place(&entry.locale, &entry.path))
        });
        Ok(found.collect())
    }
}

struct Terms(TermKind);

#[autoxide_kernel::async_trait]
impl FinderSource for Terms {
    fn kind(&self) -> &'static str {
        match self.0 {
            TermKind::Category => "content.category",
            TermKind::Tag => "content.tag",
        }
    }

    fn permission(&self) -> Permission {
        CONTENT_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        const NO_OWNER: Option<Col<Term, Uuid>> = None;
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let read = scope.tenant().db().read();
        let allowed = scope.filter(Term::ORG_ID, NO_OWNER)?;
        let limit = usize::from(query.limit);
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        let mut cursor = None;
        // Tên ở nhiều ngôn ngữ của một chuyên mục cùng khớp thì hiện một lần, với tên khớp nhất. Mỗi trang có ít nhất một chuyên mục mới
        // trong `TEXTS_MAX` dòng, nên số lượt có trần.
        for _ in 0..TEXTS_MAX {
            let names = read
                .find::<TermName>()
                .filter(TermName::KIND.eq(self.0.as_str().to_owned()))
                .filter(
                    TermName::TERM_ID
                        .exists_in(read.sub(Term::ID).filter(allowed.clone()), Term::ID),
                );
            let size = (limit * 4).to_string();
            let page = PageQuery::new(Some(size), cursor, Some("desc".to_owned()));
            let page = PageRequest::try_from(page)?;
            let page = search::TERMS.page(names, Some(&query.text), &page).await?;
            for name in page.data {
                if found.len() < limit && seen.insert(name.term_id) {
                    let place = place(&name.locale, &name.slug);
                    found.push(Found::new(name.term_id, name.name).subtitle(place));
                }
            }
            cursor = page.pagination.next_cursor;
            if cursor.is_none() || found.len() == limit {
                break;
            }
        }
        Ok(found)
    }
}
