//! Ô tìm kiếm chung của core (`GET /api/v1/kernel/find`): form, danh sách bản tin, đợt gửi. Đúng những dòng danh sách quản trị của module cho
//! người gọi xem.
//!
//! CỐ Ý không có: bài gửi form, người đăng ký, bình luận. Đó là dữ liệu cá nhân: mỗi lần đọc phải ghi nhật ký kèm lý do công việc, còn ô tìm chung hỏi
//! mọi module mỗi lần gõ (`docs/DECISIONS.md`).

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{AcceptedBy, Col, HasId, InTenant, Queries as _, Record};
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::search::{TextSearch, word_key};
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::forms::FormRow;
use crate::newsletter::entity::{Campaign, List};
use crate::permissions::{FORMS_READ, NEWSLETTER_READ};

const FORMS: TextSearch<FormRow> = TextSearch::new(FormRow::SEARCH_TEXT, FormRow::ID);
const LISTS: TextSearch<List> = TextSearch::new(List::SEARCH_TEXT, List::ID);
const CAMPAIGNS: TextSearch<Campaign> = TextSearch::new(Campaign::SEARCH_TEXT, Campaign::ID);

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.contribute::<dyn FinderSource>(Arc::new(Forms))?;
    context.contribute::<dyn FinderSource>(Arc::new(Lists))?;
    context.contribute::<dyn FinderSource>(Arc::new(Campaigns))
}

/// Giá trị của cột `search_text`: ghi cùng câu với các trường `parts`.
pub(crate) fn search_text(parts: &[&str]) -> String {
    word_key(&parts.join(" "))
}

/// Dòng khớp nhất với chữ tìm, trong nút người gọi đọc được. `org`: cột nút của bảng.
async fn best<R>(
    search: TextSearch<R>,
    org: Col<R, Uuid>,
    scope: &CallerScope<'_>,
    query: &SearchQuery,
) -> Result<Vec<R>, Error>
where
    R: Record + HasId,
    R::Scope: AcceptedBy<InTenant>,
{
    // Không có chữ thì `TextSearch::page` liệt kê cả bảng: đó không phải là tìm.
    if query.text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let no_owner: Option<Col<R, Uuid>> = None;
    let read = scope.tenant().db().read();
    let select = read.find::<R>().filter(scope.filter(org, no_owner)?);
    let page = PageRequest::first(u32::from(query.limit), Order::Desc);
    Ok(search.page(select, Some(&query.text), &page).await?.data)
}

struct Forms;

#[autoxide_kernel::async_trait]
impl FinderSource for Forms {
    fn kind(&self) -> &'static str {
        "engage.form"
    }

    fn permission(&self) -> Permission {
        FORMS_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let rows = best(FORMS, FormRow::ORG_ID, scope, query).await?.into_iter();
        let shown = rows
            .map(|form| Found::new(form.id, form.name).subtitle(form.key).screen("engage.forms"));
        Ok(shown.collect())
    }
}

struct Lists;

#[autoxide_kernel::async_trait]
impl FinderSource for Lists {
    fn kind(&self) -> &'static str {
        "engage.newsletter_list"
    }

    fn permission(&self) -> Permission {
        NEWSLETTER_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let rows = best(LISTS, List::ORG_ID, scope, query).await?.into_iter();
        let shown = rows.map(|list| {
            let more = format!("{} · {}", list.key, list.locale);
            Found::new(list.id, list.name).subtitle(more).screen("engage.newsletter_lists")
        });
        Ok(shown.collect())
    }
}

struct Campaigns;

#[autoxide_kernel::async_trait]
impl FinderSource for Campaigns {
    fn kind(&self) -> &'static str {
        "engage.newsletter_campaign"
    }

    fn permission(&self) -> Permission {
        NEWSLETTER_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let rows = best(CAMPAIGNS, Campaign::ORG_ID, scope, query).await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        // Hai đợt cùng chủ đề phân biệt bằng tên danh sách (cùng nút, cùng quyền đọc). Danh sách đã xoá thì không có dòng phụ.
        let read = scope.tenant().db().read();
        let lists = read.find::<List>().filter(List::ID.is_in(rows.iter().map(|row| row.list_id)));
        let names: HashMap<Uuid, String> =
            lists.select((List::ID, List::NAME)).all().await?.into_iter().collect();
        let shown = rows.into_iter().map(|row| {
            let list = names.get(&row.list_id).cloned().unwrap_or_default();
            Found::new(row.id, row.subject).subtitle(list).screen("engage.newsletter_campaigns")
        });
        Ok(shown.collect())
    }
}
