//! Endpoint REST của module, dưới `/api/v1/promotions`. Handler: lấy dữ liệu vào → kiểm quyền sớm → gọi service → trả envelope. Dòng `///` và `description` vào tài liệu OpenAPI, viết cho
//! người gọi API (tiếng Anh). Kiểu vào / ra dùng chung với tool MCP (`tools`).
//!
//! Mã giảm giá luôn nằm trong THÂN request, không ở địa chỉ: địa chỉ vào nhật ký truy cập.

pub(crate) mod codes;
pub(crate) mod programs;
pub(crate) mod public;
pub(crate) mod reports;
pub(crate) mod running;
pub(crate) mod settings;
pub(crate) mod trial;
pub(crate) mod views;

use std::sync::Arc;

use autoxide_kernel::http::Routes;
use autoxide_kernel::time::Timestamp;

use crate::service::PromotionService;

pub(crate) fn routes(service: &Arc<PromotionService>) -> Routes {
    programs::routes(service.clone())
        .merge(running::routes(service.clone()))
        .merge(codes::routes(service.clone()))
        .merge(reports::routes(service.clone()))
        .merge(settings::routes(service.clone()))
        .merge(trial::routes(service.clone()))
        .merge(public::routes(service.clone()))
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
pub(crate) fn version_string(version: Timestamp) -> String {
    autoxide_kernel::version::etag(version).trim_matches('"').to_owned()
}
