//! Mục trỏ tới trang của module `catalog` (sản phẩm, danh mục, thương hiệu, bộ sưu tập), qua `catalog::api`, theo lô.
//!
//! `catalog` dùng "nếu có": không cài thì không tạo được mục như vậy, mục có sẵn không hiện trên website, mọi thứ khác chạy như thường.
//! Tên và địa chỉ hỏi lại mỗi lần dựng menu, không lưu; thứ `catalog` không trả về (ẩn, ngừng bán, xoá, ngoài khung giờ, của nhánh khác) thì
//! mục biến mất kèm các mục con, và không để lại dấu gì trong câu trả lời.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use catalog::api::{PageKind, PageRef};
use content::api::SiteChoice;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Item, Menu};
use crate::public::{Live, LiveEntry};
use crate::service::MenuService;

/// Something of the `catalog` module an item points to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogTargetBody {
    /// `product`, `category`, `brand` or `collection`.
    #[schema(example = "product")]
    pub kind: String,
    /// Id of it.
    pub id: Uuid,
}

impl From<PageRef> for CatalogTargetBody {
    fn from(page: PageRef) -> Self {
        CatalogTargetBody { kind: page.kind.as_str().to_owned(), id: page.id }
    }
}

/// `kind` là một loại đã biết; không thì lỗi vào `problems`.
pub(crate) fn check(
    body: Option<&CatalogTargetBody>,
    problems: &mut Vec<FieldError>,
) -> Option<PageRef> {
    let body = body?;
    let kind = PageKind::parse(body.kind.trim());
    if kind.is_none() {
        problems.push(FieldError::new(
            "catalog.kind",
            "choice",
            "must be `product`, `category`, `brand` or `collection`",
        ));
    }
    Some(PageRef { kind: kind?, id: body.id })
}

impl Item {
    /// Trang của `catalog` mục trỏ tới. `None` cả khi loại ghi trong database không đọc được: mục đó không hiện.
    pub(crate) fn catalog_page(&self) -> Option<PageRef> {
        let kind = PageKind::parse(self.catalog_kind.as_deref()?)?;
        Some(PageRef { kind, id: self.catalog_id? })
    }

    /// Mục trỏ tới một thứ có tên (bài, chuyên mục, hàng hoá): nhãn được để trống.
    pub(crate) fn points_to_object(&self) -> bool {
        self.entry_id.is_some() || self.term_id.is_some() || self.catalog_id.is_some()
    }

    /// Mục nhóm: không trỏ tới đâu.
    pub(crate) fn is_heading(&self) -> bool {
        self.url.is_none() && !self.points_to_object()
    }
}

impl MenuService {
    /// `page` phải có, ở nút của menu hay nút trên nó, và người sửa xem được (`catalog` trả lời). Mọi trường hợp khác báo cùng một câu như
    /// không có: người sửa menu không dò được hàng của nhánh khác hay hàng chưa mở bán mình không được xem.
    pub(super) async fn check_catalog(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        menu: &Menu,
        page: Option<PageRef>,
    ) -> Result<(), Error> {
        let Some(page) = page else { return Ok(()) };
        let Some(catalog) = &self.catalog else {
            return Err(Error::validation(vec![FieldError::new(
                "catalog",
                "unsupported",
                "needs the module `catalog`, which this server does not have",
            )]));
        };
        let unit = OrgId::from_uuid(menu.org_id);
        let found = catalog.linkable_pages(tenant, principal, unit, &menu.locale, &[page]).await?;
        if found.contains(&page) {
            return Ok(());
        }
        Err(Error::validation(vec![
            FieldError::new(
                "catalog",
                "not_found",
                "must be an existing product, category, brand or collection that you may see",
            )
            .with_param("id", page.id),
        ]))
    }

    /// Hỏi `catalog` về mọi trang mà `items` trỏ tới, ghi thứ đang hiện vào `live`. Một menu hỏi MỘT lần; nhiều menu cộng lại (`shown_now`) thì mỗi
    /// lần tối đa số ID mà `catalog` nhận.
    pub(super) async fn load_catalog(
        &self,
        live: &mut Live,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        items: &[Item],
        locale: &str,
    ) -> Result<(), Error> {
        let Some(catalog) = &self.catalog else { return Ok(()) };
        let mut wanted: Vec<PageRef> = items.iter().filter_map(Item::catalog_page).collect();
        wanted.sort_unstable();
        wanted.dedup();
        if wanted.is_empty() {
            return Ok(());
        }
        let mut pages = Vec::new();
        for some in wanted.chunks(::catalog::api::MAX_IDS) {
            pages.extend(catalog.public_pages(tenant, site, locale, some).await?);
        }
        for found in pages {
            // Bộ sưu tập hết giờ: menu đang giữ trong bộ nhớ đệm phải bỏ nó đúng lúc.
            live.changes_at = [live.changes_at, found.until].into_iter().flatten().min();
            if crate::link::check(&found.href).is_ok() {
                let page = LiveEntry { title: found.name, href: found.href };
                live.pages.insert(found.page, page);
            }
        }
        Ok(())
    }
}
