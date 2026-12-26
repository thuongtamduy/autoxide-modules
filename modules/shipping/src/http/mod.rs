//! Endpoint REST của module, dưới `/api/v1/shipping`. Handler: lấy dữ liệu vào → kiểm quyền sớm → gọi service → trả envelope. Dòng `///` và `description` vào tài liệu OpenAPI, viết
//! cho người gọi API (tiếng Anh). Kiểu vào / ra dùng chung với tool MCP (`tools`).

pub(crate) mod carriers;
pub(crate) mod cash;
pub(crate) mod offers;
pub(crate) mod parcels;
pub(crate) mod public;
pub(crate) mod views;
pub(crate) mod zones;

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Routes;
use autoxide_kernel::time::Timestamp;

use crate::service::ShippingService;

pub(crate) fn routes(service: &Arc<ShippingService>) -> Result<Routes, Error> {
    Ok(offers::routes(service.clone())
        .merge(zones::routes(service.clone()))
        .merge(parcels::routes(service.clone()))
        .merge(cash::routes(service.clone()))
        .merge(carriers::routes(service.clone()))
        .merge(public::routes(service)?))
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
pub(crate) fn version_string(version: Timestamp) -> String {
    autoxide_kernel::version::etag(version).trim_matches('"').to_owned()
}
