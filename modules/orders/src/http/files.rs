//! Xuất đơn, dòng đơn ra CSV. Không có tool MCP: cả danh sách người mua nằm trong lịch sử của agent là một bản sao không lệnh xoá nào chạm tới; agent đọc từng trang bằng
//! `list_orders`. Không có nhập: đơn là chứng từ, ra đời từ một lần bán có giữ hàng và tính thuế, không từ một dòng trong file.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Download, NoStore, Query, Routes, State, endpoint};
use autoxide_kernel::response::Problem;
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;

use super::orders::OrderListQuery;
use crate::files::Sheet;
use crate::permissions::ORDERS_EXPORT;
use crate::service::OrderService;

pub(super) fn routes(service: Arc<OrderService>) -> Routes {
    routes![export_orders, export_order_lines].with_state(service)
}

const CSV: &str = "text/csv; charset=utf-8";

/// Download orders as a CSV file, one row for each.
///
/// Requires `orders.export` (personal data; logged); its scope decides which orders are in the file. Same filters as the list. The server keeps no
/// copy: once downloaded, the file is yours to protect and delete.
#[endpoint(
    get,
    path = "/export/orders",
    permission = "orders.export",
    params(OrderListQuery),
    responses(
        (status = 200, description = "The file, UTF-8; the first row names the columns. Amounts are in the smallest unit of `currency`.", body = String, content_type = "text/csv"),
        (status = 409, description = "Too many orders for one file: export them in parts; code `orders.export_too_large`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn export_orders(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<OrderListQuery>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&ORDERS_EXPORT)?;
    let filter = query.filter()?;
    let file = service.export(&tenant, &principal, &filter, Sheet::Orders).await?;
    Ok(NoStore(Download::new(file, CSV, "orders.csv")))
}

/// Download what was ordered as a CSV file, one row for each line.
///
/// Requires `orders.export`; its scope decides which orders are in the file. Same filters as the list. It has no names or addresses. The delivery
/// fee is a line of its own (`kind` is `shipping`), so the lines of an order add up to its total.
#[endpoint(
    get,
    path = "/export/lines",
    permission = "orders.export",
    params(OrderListQuery),
    responses(
        (status = 200, description = "The file, UTF-8; the first row names the columns. Amounts are in the smallest unit of `currency`.", body = String, content_type = "text/csv"),
        (status = 409, description = "Too many orders for one file: export them in parts; code `orders.export_too_large`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn export_order_lines(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<OrderListQuery>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&ORDERS_EXPORT)?;
    let filter = query.filter()?;
    let file = service.export(&tenant, &principal, &filter, Sheet::Lines).await?;
    Ok(NoStore(Download::new(file, CSV, "order-lines.csv")))
}
