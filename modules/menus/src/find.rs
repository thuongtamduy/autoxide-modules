//! Ô tìm kiếm chung của core (`GET /api/v1/kernel/find`): menu theo tên. Đúng những menu `GET /menus` cho người gọi xem.

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::search::{TextSearch, word_key};
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::entity::Menu;
use crate::permissions::MENUS_READ;

const SEARCH: TextSearch<Menu> = TextSearch::new(Menu::SEARCH_TEXT, Menu::ID);

/// Giá trị của cột `search_text`: ghi cùng câu với `name`.
pub(crate) fn search_text(name: &str) -> String {
    word_key(name)
}

pub(crate) struct Menus;

#[autoxide_kernel::async_trait]
impl FinderSource for Menus {
    fn kind(&self) -> &'static str {
        "menus.menu"
    }

    fn permission(&self) -> Permission {
        MENUS_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        // Không có chữ thì `SEARCH.page` liệt kê mọi menu: đó không phải là tìm.
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let no_owner: Option<Col<Menu, Uuid>> = None;
        let read = scope.tenant().db().read();
        let select = read.find::<Menu>().filter(scope.filter(Menu::ORG_ID, no_owner)?);
        let page = PageRequest::first(u32::from(query.limit), Order::Desc);
        let found = SEARCH.page(select, Some(&query.text), &page).await?;
        let shown = found.data.into_iter().map(|menu| {
            // Mỗi website, mỗi ngôn ngữ một menu nên tên hay trùng: vị trí và ngôn ngữ phân biệt chúng.
            let place = format!("{} · {}", menu.location, menu.locale);
            Found::new(menu.id, menu.name).subtitle(place).screen("menus.menus")
        });
        Ok(shown.collect())
    }
}
