//! Hàng đang bán sắp bị ngừng, hay đã bị ngừng, vì không đạt quy tắc.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::{Date, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Đang bán, sẽ bị ngừng vào `stop_on`.
pub(crate) const WARNED: &str = "warned";
/// Đã bị ngừng vào `stop_on`. Mở bán lại thì dòng này mất.
pub(crate) const STOPPED: &str = "stopped";

/// Không còn gì để báo, nhưng còn nhớ thứ đã từng thiếu mà quy tắc thôi đòi trước khi được bổ sung. Không ai thấy dòng này.
pub(crate) const PAUSED: &str = "paused";

/// `notice_id` của dòng đang chờ báo (`notice.rs`).
pub(crate) const WAITING: Uuid = Uuid::nil();

/// Một dòng mỗi sản phẩm.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_sale_issue", scope = tenant)]
pub(crate) struct SaleIssue {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub product_id: Uuid,
    pub state: String,
    pub stop_on: Date,
    /// Danh sách [`IssueProblem`] dạng JSON.
    pub problems: String,
    /// Mã của lý do chính (`notice::leading`); `None`: dòng [`PAUSED`], hay dòng có trước cột này.
    pub reason: Option<String>,
    /// Đã báo cho người của cửa hàng chưa: [`WAITING`] là chưa, mã khác là lượt báo đã tính dòng này. `None`: không có gì để báo.
    pub notice_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một thứ còn thiếu, như job đầu ngày thấy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IssueProblem {
    /// Khoá của `evaluate::Problem`.
    pub key: String,
    pub code: String,
    /// Mã các quy tắc đòi nó.
    pub rules: Vec<String>,
    /// Ngày job thấy lần đầu.
    pub since: Date,
    /// Ngày ngừng bán nếu vẫn thiếu.
    pub stop_on: Date,
    /// Ngày quy tắc thôi đòi nó (đổi nhóm, xoá quy tắc, đổi danh mục) mà nó vẫn chưa có. Bị đòi lại thì chỉ còn phần ngày chưa dùng: rút
    /// quy tắc ra rồi đặt lại không cho thêm một hạn bổ sung nữa.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone_on: Option<Date>,
}
