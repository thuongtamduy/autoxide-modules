//! Giá nâng cao: lịch sử giá, giá hẹn giờ và tạm thời, giá riêng của cửa hàng, bảng giá theo nhóm khách, đổi giá hàng loạt.
//!
//! - **Người mua trả giá nào** là hàm thuần của các giá đang có và LÚC HỎI: thứ tự ở `priority.rs`, đọc ở `resolve.rs`. Website và
//!   `api::Catalog::list_prices` dùng chung nó. Không job nào quyết giá.
//! - **Ghi giá** đi qua `ledger.rs` (sổ lịch sử, event), trong transaction khoá dòng sản phẩm. `changes.rs`: đặt, dừng. `job.rs`: ghi
//!   sổ lúc một giá bắt đầu hay kết thúc.
//! - **Giá gạch** quyết ở `compare_at.rs`.
//!
//! Giá đặt riêng không thuộc khối sản phẩm: cửa hàng đổi giá của mình không đổi phiên bản của sản phẩm chung.

mod changes;
mod checks;
pub(crate) mod compare_at;
mod dto;
pub(crate) mod entity;
mod events;
mod http;
pub(crate) mod job;
pub(crate) mod ledger;
mod lists;
pub(crate) mod priority;
pub(crate) mod resolve;
mod settle;
mod tools;

#[cfg(test)]
pub(crate) mod tests;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::module::{Manifest, StartContext};

use crate::{Core, relocation};

/// Khai thêm vào manifest: record, event, permission, cài đặt theo khách, lịch job.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([
            RecordInfo::of::<entity::PriceHistory>(),
            RecordInfo::of::<entity::PriceList>(),
            RecordInfo::of::<entity::PricePlan>(),
        ])
        .events(events::all())
}

/// Đăng ký route, tool MCP, job, event nghe.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    let (outbox, jobs) = (context.kernel()?, context.kernel()?);
    let service = Arc::new(changes::PriceService::new(outbox, jobs, core.shops.clone()));
    context.tools(tools::all(&service))?;
    context.tools(tools::lists(&service))?;
    context.routes(http::routes(service.clone()))?;
    context.job(job::registration(service.clone()))?;
    context.subscribe(
        // Cả khi gói của khách đang chỉ đọc: event bị bỏ qua thì không giao lại, sổ giá không bao giờ ghi tiếp.
        Subscription::new(relocation::FINISHED, Arc::new(job::Requeue(service)))
            .allowed_while_read_only(),
    )
}
