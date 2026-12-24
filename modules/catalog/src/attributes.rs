//! Thuộc tính sản phẩm: định nghĩa có kiểu, giá trị ở sản phẩm và biến thể, lọc và đếm ở danh sách công khai.
//!
//! - Định nghĩa (`definitions.rs`): mã và kiểu không đổi được, nên bản ghi khác trỏ tới bằng mã vẫn đúng mãi.
//! - Giá trị (`values.rs`) là một phần của khối sản phẩm: sửa qua `ProductService::edit`, cùng phiên bản. Biến thể có giá trị riêng
//!   thì giá trị đó thay giá trị của sản phẩm.
//! - Chỉ mục lọc (`facets.rs`) suy ra từ giá trị và từ tuỳ chọn của biến thể, ghi cùng transaction. Nó không phụ thuộc định nghĩa:
//!   bật / tắt lọc hay thêm lựa chọn không phải tính lại sản phẩm nào.

pub(crate) mod definitions;
pub(crate) mod entity;
mod events;
pub(crate) mod facets;
pub(crate) mod filter;
pub(crate) mod http;
pub(crate) mod public;
#[cfg(test)]
mod tests;
mod tools;
pub(crate) mod values;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, StartContext};

use crate::Core;
use crate::public::PublicService;

/// Khai thêm vào manifest: record, event, permission, cài đặt theo khách, lịch job.
pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest
        .records([
            RecordInfo::of::<entity::Attribute>(),
            RecordInfo::of::<entity::AttributeValue>(),
            RecordInfo::of::<entity::Facet>(),
        ])
        .events(events::all())
}

/// Đăng ký route, tool MCP, job, event nghe.
pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    let service =
        Arc::new(definitions::AttributeService::new(context.kernel()?, core.shops.clone()));
    context.tools(tools::definitions(&service))?;
    context.tools(tools::values(&core.products))?;
    let public = PublicService::new(core.shops.clone(), core.content.clone(), core.images.clone());
    context.routes(public::routes(Arc::new(public)))?;
    context.routes(http::routes(service))?;
    context.routes(http::value_routes(core.products.clone()))
}
