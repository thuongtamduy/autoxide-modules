//! Tool MCP: mỗi tool cùng tên với handler REST tương ứng, có đúng permission của nó và gọi đúng một hàm service, nên không làm được gì mà REST cùng permission không làm
//! được. Core đặt tên `promotions.<tool>`. Không có tool cho phần công khai của website: `list_programs`, `evaluate_basket` nói nhiều hơn cho người có quyền.
//!
//! Việc cho đi tiền (bật chương trình, thêm hay nới mã) mà AI agent gọi thì phải có người duyệt.

mod codes;
mod programs;

use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::PageRequest;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use crate::service::PromotionService;

pub(crate) fn all(service: &Arc<PromotionService>) -> Vec<Tool> {
    let mut tools = programs::drafting(service);
    tools.extend(programs::running(service));
    tools.extend(codes::codes(service));
    tools.extend(codes::reports(service));
    tools
}

fn newest_first(limit: Option<u32>, cursor: Option<String>) -> Result<PageRequest, Error> {
    PageInput::new(limit, cursor, None).page()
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
