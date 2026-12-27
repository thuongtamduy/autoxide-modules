//! Tool MCP cho AI agent: cùng service, cùng permission, cùng mã lỗi, cùng dấu "chờ người duyệt" với REST. Mỗi file một phần.
//!
//! Tool đọc không khai `.read_only()`: quyền đọc của chúng là dữ liệu nhạy cảm, và core không nhận hai thứ đó cùng nhau.
//!
//! CỐ Ý không có tool cho: phần của chính người mua (`/me…`: chỉ phiên đăng nhập của họ được vào), và file CSV (`http/files.rs`, `loyalty.rs` nói vì sao).

mod customers;
mod groups;
mod loyalty;
mod notes;

use std::sync::Arc;

use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use serde::Deserialize;
use uuid::Uuid;

use crate::service::CustomerService;

pub(crate) fn all(service: &Arc<CustomerService>) -> Vec<Tool> {
    let mut tools = customers::records(service);
    tools.extend(customers::cleaning(service));
    tools.extend(customers::addresses(service));
    tools.extend(groups::groups(service));
    tools.extend(groups::labels(service));
    tools.extend(notes::all(service));
    tools.extend(loyalty::rules(service));
    tools.extend(loyalty::members(service));
    tools
}

/// The record to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct IdInput {
    /// Its id.
    id: Uuid,
}

/// The record to delete, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct VersionInput {
    /// Its id.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the record since: `precondition_failed`.
    version: String,
}

/// What belongs to a customer, page by page.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct OfCustomerInput {
    /// Id of the customer.
    customer_id: Uuid,
    /// How many to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// One item of a customer.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct ItemInput {
    /// Id of the customer.
    customer_id: Uuid,
    /// Id of the item.
    id: Uuid,
}

/// One item of a customer to delete, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct ItemVersionInput {
    /// Id of the customer.
    customer_id: Uuid,
    /// Id of the item.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the item since: `precondition_failed`.
    version: String,
}
