//! Tool MCP: mỗi tool cùng tên với handler REST tương ứng, có đúng permission của nó và gọi đúng một hàm service, nên không làm được gì mà REST cùng permission không làm được.
//! Core đặt tên `shipping.<tool>`. Không có tool cho phần của người mua, cho hãng, và cho nhãn (nhãn có tên, địa chỉ người mua).

mod offers;
mod parcels;

use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::PageRequest;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use crate::service::ShippingService;

pub(crate) fn all(service: &Arc<ShippingService>) -> Vec<Tool> {
    let mut tools = offers::services(service);
    tools.extend(offers::tariffs(service));
    tools.extend(offers::zones(service));
    tools.extend(offers::shops(service));
    tools.extend(parcels::parcels(service));
    tools.extend(parcels::steps(service));
    tools.extend(parcels::cash(service));
    tools
}

fn newest_first(limit: Option<u32>, cursor: Option<String>) -> Result<PageRequest, Error> {
    PageInput::new(limit, cursor, None).page()
}

/// Danh sách có thứ tự tự nhiên: nhỏ trước.
fn natural(limit: Option<u32>, cursor: Option<String>) -> Result<PageRequest, Error> {
    PageInput::new(limit, cursor, Some("asc".to_owned())).page()
}

/// `version` của tool ghi thành phiên bản mong đợi, cùng cách đọc như `If-Match`; rỗng là lỗi đầu vào.
fn expected(version: &str) -> Result<Option<Timestamp>, Error> {
    if version.trim().is_empty() {
        return Err(Error::validation(vec![FieldError::new(
            "version",
            "required",
            "must be the `version` you read, or `*`",
        )]));
    }
    IfMatch::from_value(version).expected()
}

/// The thing to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdInput {
    id: Uuid,
}

/// The thing to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VersionedInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
}

/// Which page to list, of one unit or of all.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitPageInput {
    /// Only those of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Which page to list, of the thing with this id.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdPageInput {
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// What was done.
#[derive(Debug, serde::Serialize, Deserialize, Schema)]
pub(crate) struct DoneOutput {
    done: bool,
}
