//! Endpoint REST của module, dưới `/api/v1/customers`. Handler: lấy dữ liệu vào → kiểm quyền sớm → gọi service → trả envelope. Mỗi file một phần:
//! `customers.rs` (hồ sơ, gộp), `addresses.rs`, `groups.rs`, `labels.rs`, `notes.rs`, `files.rs` (CSV), `own.rs` (chính người mua),
//! `loyalty.rs` (quy tắc của chương trình khách hàng thường xuyên), `members.rs` (hội viên, điểm, hạng).
//!
//! Chữ tìm khách (tên, email, số điện thoại) không bao giờ nằm trong địa chỉ request: tìm là `POST /search` với thân JSON, vì địa chỉ vào nhật ký
//! truy cập của proxy.

pub(crate) mod addresses;
pub(crate) mod customers;
pub(crate) mod files;
pub(crate) mod groups;
pub(crate) mod labels;
pub(crate) mod loyalty;
pub(crate) mod members;
pub(crate) mod notes;
mod own;

use std::sync::Arc;

use autoxide_kernel::http::Routes;
use autoxide_kernel::time::Timestamp;

use crate::service::CustomerService;

pub(crate) fn routes(service: &Arc<CustomerService>) -> Routes {
    // Phần của người mua đứng trước: địa chỉ cố định (`/me`, `/groups`…) thắng `/{id}` dù thứ tự nào, đây chỉ là thứ tự đọc.
    own::routes(service.clone())
        .merge(customers::routes(service.clone()))
        .merge(addresses::routes(service.clone()))
        .merge(groups::routes(service.clone()))
        .merge(labels::routes(service.clone()))
        .merge(notes::routes(service.clone()))
        .merge(files::routes(service.clone()))
        .merge(loyalty::routes(service.clone()))
        .merge(members::routes(service.clone()))
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
pub(crate) fn version_string(version: Timestamp) -> String {
    autoxide_kernel::version::etag(version).trim_matches('"').to_owned()
}
