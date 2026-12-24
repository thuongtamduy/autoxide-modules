//! Nhập / xuất file CSV, chạy nền.
//!
//! - **Nhập:** khung nhập hàng loạt của core (`/api/v1/kernel/imports`, hạng thử nghiệm, `docs/DECISIONS.md`): core đọc
//!   file, chạy job, giữ trần dòng / dung lượng, lỗi theo dòng, chạy lại không trùng. Module khai ba importer
//!   (`import.rs`) và ghi từng dòng qua cùng service của REST (`product_line.rs` đọc ô, `product_rows.rs` và `taxonomy_rows.rs` ghi).
//! - **Xuất:** core chưa có khung xuất, nên module giữ file một ngày (`export.rs`, `files.rs`, `http.rs`).
//! - Cột khai một chỗ (`columns.rs`); chữ trong ô và chặn công thức ở `cells.rs`.

mod attribute_cells;
mod cells;
mod columns;
mod entity;
mod errors;
pub(crate) mod export;
mod files;
mod http;
mod import;
mod measure_cells;
mod memory;
mod product_line;
mod product_rows;
mod seo_cells;
mod taxonomy_rows;
mod tools;

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use entity::Export;
pub(crate) use export::delete as delete_exports;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};

use crate::Core;

/// Khai thêm vào manifest: record, event, permission, cài đặt theo khách, lịch job.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([RecordInfo::of::<Export>(), RecordInfo::of::<entity::ExportPart>()])
        .importers([import::PRODUCTS, import::CATEGORIES, import::BRANDS])
        .events(export::events())
        .retention([RetentionPolicy::new(
            "catalog.exports",
            "CSV exports of the catalog: the file and the account that asked for it, deleted after a day.",
            DataCategory::Basic,
            Keep::Days(1),
        )])
}

/// Đăng ký route, tool MCP, job, event nghe.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    let sites = seo_cells::Sites { shops: core.shops.clone(), content: core.content.clone() };
    context.import_handler(
        &import::PRODUCTS,
        Arc::new(import::ProductImport::new(core.products.clone(), sites.clone())),
    )?;
    let categories = import::CategoryImport::new(core.categories.clone(), sites);
    context.import_handler(&import::CATEGORIES, Arc::new(categories))?;
    context.import_handler(&import::BRANDS, Arc::new(import::BrandImport(core.brands.clone())))?;
    let exports = Arc::new(export::ExportService::new(
        context.kernel()?,
        context.kernel::<JobQueue>()?,
        core.shops.clone(),
        context.recheck(),
    ));
    for job in exports.jobs() {
        context.job(job)?;
    }
    context.tools(tools::all(&exports))?;
    context.routes(http::routes(exports))
}
