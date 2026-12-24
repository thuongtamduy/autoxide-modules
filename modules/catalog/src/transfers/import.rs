//! Ba importer của module trong khung nhập của core (`/api/v1/kernel/imports`). Core lo: nhận file, đọc CSV (BOM, `,`
//! hay `;`), job nền, trần dòng và dung lượng, lô 200 dòng, chạy lại sau sự cố không ghi trùng, kiểm lại người nhập
//! trước mỗi lô, lỗi theo dòng. Ở đây chỉ kiểm và ghi một dòng.
//!
//! Chạy thử (`dry_run`): mỗi dòng ghi THẬT trong một transaction rồi bỏ, nên bắt đúng mọi điều kiện và quyền của lệnh
//! ghi — trên dữ liệu đang có, không thấy các dòng khác của file. Chạy thật: chỉ đọc ô ở `check`, mọi kiểm còn lại ở
//! `write` (dòng sau thấy dòng trước).

use std::sync::Arc;

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::unstable::imports::{ImportContext, ImportHandler, ImportRow, Importer};

use super::columns;
use super::memory::Memory;
use super::product_line::{self, ProductLine};
use super::product_rows::{self, Writer};
use super::seo_cells::Sites;
use super::taxonomy_rows::{self, BrandLine, CategoryLine, Planned};
use crate::brands::BrandService;
use crate::categories::CategoryService;
use crate::categories::fail_if;
use crate::permissions::{CATALOG_MANAGE, CATALOG_WRITE};
use crate::products::ProductService;

pub(super) const PRODUCTS: Importer = Importer::new(
    "catalog.products",
    "Products and variants with their list prices, one row per variant, matched by SKU. Import brands and categories \
     first.",
    CATALOG_WRITE.permission(),
    &columns::PRODUCT,
);

pub(super) const CATEGORIES: Importer = Importer::new(
    "catalog.categories",
    "Categories, one row per language, matched by their slug; parents before subcategories.",
    CATALOG_MANAGE.permission(),
    &columns::CATEGORY,
);

pub(super) const BRANDS: Importer = Importer::new(
    "catalog.brands",
    "Brands, one per row, matched by slug.",
    CATALOG_MANAGE.permission(),
    &columns::BRAND,
);

pub(super) struct ProductImport {
    products: Arc<ProductService>,
    sites: Sites,
    /// Phiên bản chính lượt này đã ghi (`Writer::written`).
    written: Memory,
    /// Chạy thử: tên của sản phẩm mà dòng phía trên sẽ tạo, theo (slug, ngôn ngữ) — các dòng sau không ghi lại tên.
    planned: Memory,
}

impl ProductImport {
    pub(super) fn new(products: Arc<ProductService>, sites: Sites) -> Self {
        ProductImport { products, sites, written: Memory::default(), planned: Memory::default() }
    }

    /// Như [`Writer::failed`], cho dòng hỏng ngay từ lúc đọc ô.
    fn failed(&self, import: uuid::Uuid, sku: &str, number: u64) {
        let key = product_rows::failed_key(sku);
        if self.written.get(import, &key).is_none() {
            self.written.put(import, key, number.to_string());
        }
    }

    fn writer<'a>(&'a self, context: &'a ImportContext, transaction: &'a TenantTx) -> Writer<'a> {
        Writer {
            products: &self.products,
            transaction,
            tenant: context.tenant(),
            principal: context.principal(),
            import_id: context.import_id(),
            written: &self.written,
        }
    }
}

#[autoxide_kernel::async_trait]
impl ImportHandler for ProductImport {
    type Row = ProductLine;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<ProductLine, Error> {
        let shop = self.sites.shops.of(context.tenant()).await?;
        let mut problems = Vec::new();
        let seo = self.sites.read(context.tenant(), row, &mut problems).await;
        let parsed = seo.and_then(|seo| {
            fail_if(problems)?;
            product_line::parse(row, shop, seo)
        });
        let line = match parsed {
            Ok(line) => line,
            Err(error) => {
                if let Some(sku) = product_line::cell(row, "sku") {
                    self.failed(context.import_id(), &sku, row.number());
                }
                return Err(error);
            }
        };
        if context.dry_run() {
            let import = context.import_id();
            let product = line.slug.as_ref().map(|slug| format!("{}/{slug}", line.locale));
            let mut tried_line = line.clone();
            if tried_line.name.is_none() {
                tried_line.name = product.as_ref().and_then(|key| self.planned.get(import, key));
            }
            let transaction = context.tenant().db().begin_write().await?;
            let tried = self.writer(context, &transaction).apply(&tried_line).await;
            transaction.rollback().await?;
            tried?;
            if let (Some(key), Some(name)) = (product, tried_line.name) {
                self.planned.put(import, key, name);
            }
        }
        Ok(line)
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<ProductLine>,
    ) -> Result<(), Error> {
        let writer = self.writer(context, transaction);
        for line in &rows {
            writer.apply(line).await?;
        }
        Ok(())
    }
}

pub(super) struct CategoryImport {
    categories: Arc<CategoryService>,
    sites: Sites,
    /// Khoá của các danh mục mà dòng phía trên của một lượt CHẠY THỬ sẽ tạo, để dòng con không bị báo thiếu cha.
    planned: Memory,
}

impl CategoryImport {
    pub(super) fn new(categories: Arc<CategoryService>, sites: Sites) -> Self {
        CategoryImport { categories, sites, planned: Memory::default() }
    }
}

#[autoxide_kernel::async_trait]
impl ImportHandler for CategoryImport {
    type Row = CategoryLine;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<CategoryLine, Error> {
        let shop = self.sites.shops.of(context.tenant()).await?;
        // Trước `read`: nó đọc ô.
        product_line::plain_cells(row, &columns::CATEGORY)?;
        let mut problems = Vec::new();
        let seo = self.sites.read(context.tenant(), row, &mut problems).await?;
        fail_if(problems)?;
        let line = taxonomy_rows::parse_category(row, shop, seo)?;
        if context.dry_run() {
            let import = context.import_id();
            let planned = Planned {
                itself: self.planned.get(import, &line.key).is_some(),
                parent: line
                    .parent
                    .as_ref()
                    .is_some_and(|parent| self.planned.get(import, parent).is_some()),
            };
            let transaction = context.tenant().db().begin_write().await?;
            let tried = taxonomy_rows::apply_category(
                &self.categories,
                &transaction,
                context.tenant(),
                context.principal(),
                &line,
                planned,
            )
            .await;
            transaction.rollback().await?;
            tried?;
            self.planned.put(import, line.key.clone(), String::new());
        }
        Ok(line)
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<CategoryLine>,
    ) -> Result<(), Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        for line in &rows {
            taxonomy_rows::apply_category(
                &self.categories,
                transaction,
                tenant,
                principal,
                line,
                Planned::default(),
            )
            .await?;
        }
        self.categories.recheck(transaction, tenant).await
    }
}

pub(super) struct BrandImport(pub(super) Arc<BrandService>);

#[autoxide_kernel::async_trait]
impl ImportHandler for BrandImport {
    type Row = BrandLine;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<BrandLine, Error> {
        let line = taxonomy_rows::parse_brand(row)?;
        if context.dry_run() {
            let (tenant, principal) = (context.tenant(), context.principal());
            let transaction = tenant.db().begin_write().await?;
            let tried =
                taxonomy_rows::apply_brand(&self.0, &transaction, tenant, principal, &line).await;
            transaction.rollback().await?;
            tried?;
        }
        Ok(line)
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<BrandLine>,
    ) -> Result<(), Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        for line in &rows {
            taxonomy_rows::apply_brand(&self.0, transaction, tenant, principal, line).await?;
        }
        Ok(())
    }
}
