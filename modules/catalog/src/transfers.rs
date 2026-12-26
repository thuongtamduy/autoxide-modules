//! Nhập / xuất file CSV, chạy nền.
//!
//! - **Nhập:** khung nhập hàng loạt của core (`/api/v1/kernel/imports`): core đọc
//!   file, chạy job, giữ trần dòng / dung lượng, lỗi theo dòng, chạy lại không trùng. Module khai ba importer
//!   (`import.rs`) và ghi từng dòng qua cùng service của REST (`product_line.rs` đọc ô, `product_rows.rs` và `taxonomy_rows.rs` ghi).
//! - **Xuất:** khung xuất của core (`/api/v1/kernel/exports`), kèm bộ lọc. Module khai ba exporter và dựng dòng (`export.rs`).
//! - Cột khai một chỗ (`columns.rs`); đọc chữ trong ô ở `cells.rs`.

mod attribute_cells;
mod cells;
mod columns;
mod errors;
mod export;
mod import;
mod measure_cells;
mod memory;
mod product_line;
mod product_rows;
mod seo_cells;
mod taxonomy_rows;

#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, StartContext};

use crate::Core;

/// Khai thêm vào manifest: importer, exporter.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.importers([import::PRODUCTS, import::CATEGORIES, import::BRANDS]).exporters([
        export::PRODUCTS,
        export::CATEGORIES,
        export::BRANDS,
    ])
}

/// Đăng ký phần xử lý của từng importer, exporter.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    let sites = seo_cells::Sites { shops: core.shops.clone(), content: core.content.clone() };
    context.import_handler(
        &import::PRODUCTS,
        Arc::new(import::ProductImport::new(core.products.clone(), sites.clone())),
    )?;
    let categories = import::CategoryImport::new(core.categories.clone(), sites);
    context.import_handler(&import::CATEGORIES, Arc::new(categories))?;
    context.import_handler(&import::BRANDS, Arc::new(import::BrandImport(core.brands.clone())))?;
    let shops = &core.shops;
    context.export_handler(&export::PRODUCTS, Arc::new(export::ProductExport(shops.clone())))?;
    context.export_handler(&export::CATEGORIES, Arc::new(export::CategoryExport(shops.clone())))?;
    context.export_handler(&export::BRANDS, Arc::new(export::BrandExport))
}
