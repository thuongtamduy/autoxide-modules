//! Endpoint REST của module, dưới `/api/v1/orders`. Handler: lấy dữ liệu vào → kiểm quyền sớm → gọi service → trả envelope. Dòng `///` và `description` vào tài liệu OpenAPI, viết cho
//! người gọi API (tiếng Anh). Kiểu vào / ra dùng chung với tool MCP (`tools`).
//!
//! Khoá giỏ và mã mở đơn luôn nằm trong THÂN request, không ở địa chỉ (địa chỉ vào nhật ký truy cập của proxy) và không ở header riêng (trình duyệt gọi từ tên miền khác bị chặn).

pub(crate) mod buying;
pub(crate) mod files;
pub(crate) mod guest;
pub(crate) mod money;
pub(crate) mod orders;
pub(crate) mod own;
pub(crate) mod returns;
pub(crate) mod settings;
pub(crate) mod steps;
pub(crate) mod views;

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Routes;
use autoxide_kernel::time::Timestamp;

use crate::limits::Limits;
use crate::service::OrderService;

/// Phần của người mua: service, và giới hạn số lần.
pub(crate) struct Shopfront {
    pub(crate) service: Arc<OrderService>,
    pub(crate) limits: Limits,
}

pub(crate) fn routes(service: &Arc<OrderService>) -> Result<Routes, Error> {
    let front = Arc::new(Shopfront { service: service.clone(), limits: Limits::new()? });
    // Địa chỉ cố định (`/me`, `/cart`…) thắng `/{id}` dù thứ tự nào; đây chỉ là thứ tự đọc.
    Ok(buying::routes(front.clone())
        .merge(own::routes(service.clone()))
        .merge(guest::routes(front))
        .merge(settings::routes(service.clone()))
        .merge(returns::routes(service.clone()))
        .merge(files::routes(service.clone()))
        .merge(orders::routes(service.clone()))
        .merge(steps::routes(service.clone()))
        .merge(money::routes(service.clone())))
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
pub(crate) fn version_string(version: Timestamp) -> String {
    autoxide_kernel::version::etag(version).trim_matches('"').to_owned()
}
