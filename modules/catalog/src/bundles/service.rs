//! Danh sách combo cho trang quản trị: combo nào chứa món này, combo nào đang mở bán mà không mua được.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use super::{BundleItem, has_broken_part};
use crate::entity::{Product, Variant};
use crate::permissions::CATALOG_READ;
use crate::products::{Kind, ProductFull, ProductService, Status, assemble_page};
use crate::restrictions::Hidden;

const NO_OWNER: Option<Col<Product, Uuid>> = None;

#[derive(Debug, Clone, Default)]
pub(crate) struct BundleFilter {
    /// Chỉ combo chứa một biến thể của sản phẩm này.
    pub product_id: Option<Uuid>,
    /// Chỉ combo đang mở bán mà một biến thể đang bật của nó có thành phần không bán được.
    pub unavailable: bool,
}

impl ProductService {
    /// Một trang combo trong phạm vi đọc của người gọi, mới tạo trước.
    pub(crate) async fn list_bundles(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &BundleFilter,
        page: &PageRequest,
    ) -> Result<Page<ProductFull>, Error> {
        let scope = principal.scope(&CATALOG_READ, Product::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<Product>().filter(scope);
        find = find.filter(Product::KIND.eq(Kind::Bundle.as_str().to_owned()));
        if let Some(product) = filter.product_id {
            let own = read.sub(Variant::ID).filter(Variant::PRODUCT_ID.eq(product));
            let holding = read.sub(BundleItem::PRODUCT_ID);
            let holding = holding.filter(BundleItem::COMPONENT_ID.in_sub(own));
            find = find.filter(Product::ID.in_sub(holding));
        }
        if filter.unavailable {
            let broken = read.sub(Variant::ID).filter(Variant::ACTIVE.eq(true));
            let hidden = Hidden::at(&read, tenant.id(), None).await?;
            let broken = broken.filter(has_broken_part(&read, None, &hidden));
            find = find
                .filter(Product::STATUS.eq(Status::Active.as_str().to_owned()))
                .filter(Product::ID.exists_in(broken, Variant::PRODUCT_ID));
        }
        assemble_page(&read, find.page(Product::ID, page).await?).await
    }
}
