//! Phần của service kiểm menu và đích của mục trước khi ghi (M9): quyền ở nút của menu, bài / chuyên mục mục trỏ tới
//! phải thuộc nút của menu hay nút trên nó. Tách khỏi `service.rs` cho file dưới 800 dòng; cùng một `MenuService`.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::Menu;
use crate::permissions::MENUS_WRITE;
use crate::rules::{Target, menu_not_found, term_missing};
use crate::scope;
use crate::service::MenuService;

impl MenuService {
    /// Menu `id` cho một lệnh ghi, đọc trước transaction (bản mới nhất) để kiểm sớm `menus.write` ở nút của nó (ngoài
    /// phạm vi đọc: 404; đọc được mà không ghi được: 403) và biết nút / ngôn ngữ của nó khi hỏi `content` về đích của mục.
    pub(super) async fn menu_for_write(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Menu, Error> {
        let read = tenant.db().read_latest();
        let menu = read
            .find::<Menu>()
            .filter(Menu::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| menu_not_found(id))?;
        scope::early(principal, &read, &MENUS_WRITE, &menu).await?;
        Ok(menu)
    }

    /// Mục trỏ tới bài viết / trang thì bài đó phải có (module `content` trả lời, ta không đọc bảng của nó) và thuộc
    /// nút của menu hay nút trên nó (website của menu thấy được); bài của nhánh khác báo như không có.
    pub(super) async fn check_entry_exists(
        &self,
        tenant: &TenantContext,
        menu: &Menu,
        target: &Target,
    ) -> Result<(), Error> {
        let Some(entry_id) = target.entry_id else {
            return Ok(());
        };
        if let Some(unit) = self.content.entry_unit(tenant, entry_id).await?
            && self.visible_from(tenant, menu, unit).await?
        {
            return Ok(());
        }
        Err(Error::validation(vec![
            FieldError::new("entry_id", "not_found", "must be an existing post or page")
                .with_param("id", entry_id),
        ]))
    }

    /// Term phải có, có tên ở ngôn ngữ của menu (công khai chỉ hiện term như vậy) và thuộc nút của menu hay nút trên
    /// nó; term của nhánh khác báo như không có. Module `content` trả lời.
    pub(super) async fn check_term(
        &self,
        tenant: &TenantContext,
        menu: &Menu,
        term_id: Uuid,
    ) -> Result<content::api::TermInfo, Error> {
        let found = self.content.terms(tenant, &[term_id], &menu.locale).await?;
        let term = found
            .into_iter()
            .find(|term| term.id == term_id)
            .ok_or_else(|| term_missing(term_id))?;
        if !self.visible_from(tenant, menu, term.org_id).await? {
            return Err(term_missing(term_id));
        }
        Ok(term)
    }

    /// Dòng ở nút `unit` thấy được từ website của `menu` (nút của menu, các nút trên, gốc).
    async fn visible_from(
        &self,
        tenant: &TenantContext,
        menu: &Menu,
        unit: Uuid,
    ) -> Result<bool, Error> {
        if unit == menu.org_id {
            return Ok(true);
        }
        Ok(scope::chain(&tenant.db().read_latest(), tenant, menu.org_id).await?.contains(&unit))
    }
}
