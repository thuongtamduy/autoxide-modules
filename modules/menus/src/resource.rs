//! Loại bản ghi `menus.menu` cho phần còn lại của chương trình (`StartContext::resource_type`): `GET /files/{id}/usages` nêu được menu
//! đang dùng ảnh, `GET /files?attached_to=menus.menu:<id>` trả ảnh của menu, và menu có trang hoạt động.
//!
//! Core không kiểm lại sau câu trả lời ở đây, nên lọc đúng như `GET /menus`: phạm vi `menus.read` của người gọi, kể cả đơn vị mà API
//! key bị gắn. Không được xem, không có, đã xoá, ID sai dạng: vắng như nhau, không bao giờ là lỗi.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::Menu;
use crate::permissions::MENUS_READ;

pub(crate) struct Menus;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Menus {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<HashMap<String, Resource>, Error> {
        let no_owner: Option<Col<Menu, Uuid>> = None;
        let Ok(allowed) = caller.scope(&MENUS_READ, Menu::ORG_ID, no_owner) else {
            return Ok(HashMap::new());
        };
        // ID do người gọi gõ: sai dạng thì bỏ qua như menu không có.
        let ids: Vec<Uuid> = ids.iter().filter_map(|id| id.parse().ok()).collect();
        // `read_latest`: menu vừa xoá hay vừa đổi tên thì câu trả lời đã theo.
        let read = tenant.db().read_latest();
        let found = read.find::<Menu>().filter(allowed).filter(Menu::ID.is_in(ids));
        let menus = found.select((Menu::ID, Menu::NAME)).all().await?;
        Ok(menus
            .into_iter()
            .map(|(id, name): (Uuid, String)| (id.to_string(), Resource::new(name)))
            .collect())
    }
}
