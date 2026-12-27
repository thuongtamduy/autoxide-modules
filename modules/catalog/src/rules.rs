//! Quy tắc bán hàng: hàng nào được bán, phải cho người mua biết gì, phải có giấy tờ gì.
//!
//! - **Gói luật** (`pack.rs`, dữ liệu ở `pack/*.json`): đi kèm chương trình, có nguồn, ngày hiệu lực, phiên bản. Không ai nới được.
//! - **Danh mục → nhóm hàng của gói** và **quy tắc riêng của cửa hàng** (`service.rs`): do một người đặt, chỉ siết thêm.
//! - `applied.rs`: gom mọi quy tắc áp dụng cho một sản phẩm. `shown.rs`: phần người mua và `orders` cần biết.
//!
//! Đạt hay chưa: `readiness.rs`. Giấy tờ: `documents.rs`.

pub(crate) mod applied;
pub(crate) mod display;
pub(crate) mod dto;
pub(crate) mod entity;
mod events;
mod http;
pub(crate) mod leaving;
pub(crate) mod pack;
pub(crate) mod public;
mod review;
pub(crate) mod service;
pub(crate) mod shown;
#[cfg(test)]
pub(crate) mod tests;
mod tools;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::FigureSource;
use autoxide_kernel::module::{Manifest, StartContext};

use crate::Core;
use crate::attributes::definitions::AttributeService;

/// Khai thêm vào manifest: record, event.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([RecordInfo::of::<entity::CategoryGroup>(), RecordInfo::of::<entity::Rule>()])
        .events(events::all())
}

/// Đăng ký route, tool MCP. Gói luật hỏng thì chương trình không khởi động.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    let law = pack::law()?;
    tracing::info!(version = law.version, "law pack for products read");
    let attributes = AttributeService::new(context.kernel()?, core.shops.clone());
    let (outbox, jobs) = (context.kernel()?, context.kernel()?);
    let service = service::RuleService::new(outbox, jobs, core.shops.clone(), attributes);
    let service = Arc::new(service);
    context.tools(tools::all(&service, &core.shops))?;
    context.contribute::<dyn FigureSource>(Arc::new(review::ToReview(core.shops.clone())))?;
    context.routes(http::pack_routes(core.shops.clone()))?;
    context.routes(http::routes(service))
}
