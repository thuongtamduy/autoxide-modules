//! Endpoint REST của module, dưới `/api/v1/inventory`. Handler: lấy dữ liệu vào → kiểm permission → gọi service → trả envelope. Dòng `///` và
//! `description` vào tài liệu OpenAPI, viết cho người gọi API (tiếng Anh). Kiểu vào / ra dùng chung với tool MCP (`tools.rs`).

pub(crate) mod costs;
pub(crate) mod counts;
pub(crate) mod holds;
pub(crate) mod movements;
pub(crate) mod public;
pub(crate) mod purchases;
pub(crate) mod serials;
pub(crate) mod stock;
pub(crate) mod suppliers;
pub(crate) mod transfers;
pub(crate) mod warehouses;

use std::sync::Arc;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Routes, Schema};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::etag;
use modules_money::Money;
use serde::{Deserialize, Serialize};

use crate::movements::LotInput;
use crate::service::InventoryService;

pub(crate) fn routes(service: Arc<InventoryService>) -> Routes {
    warehouses::routes(service.clone())
        .merge(stock::routes(service.clone()))
        .merge(movements::routes(service.clone()))
        .merge(holds::routes(service.clone()))
        .merge(transfers::routes(service.clone()))
        .merge(counts::routes(service.clone()))
        .merge(costs::routes(service.clone()))
        .merge(suppliers::routes(service.clone()))
        .merge(purchases::routes(service.clone()))
        .merge(serials::routes(service))
}

/// Phiên bản dạng chuỗi (`ETag` không dấu ngoặc kép).
pub(crate) fn version(at: Timestamp) -> String {
    etag(at).trim_matches('"').to_owned()
}

/// A lot of goods.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LotRequest {
    /// Number of the lot as printed on the goods, at most 64 characters. Upper and lower case are the same.
    #[schema(example = "L2026-041")]
    code: String,
    /// Date of manufacture. With it, the expiry date of a new lot is worked out from the shelf life the catalog knows.
    manufactured_on: Option<Date>,
    /// Last day the goods may be sold.
    expires_on: Option<Date>,
}

impl From<LotRequest> for LotInput {
    fn from(lot: LotRequest) -> Self {
        let LotRequest { code, manufactured_on, expires_on } = lot;
        LotInput { code, manufactured_on, expires_on }
    }
}

/// What one unit cost, without the tax the shop gets back. The cost of the goods in stock is worked out from it.
#[derive(Debug, Clone, Deserialize, Serialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitCost {
    /// In the smallest unit of the currency (45,000 VND is `45000`).
    #[schema(minimum = 0, example = 45000)]
    amount_minor: i64,
    /// ISO 4217 code.
    #[schema(example = "VND")]
    currency: String,
}

impl UnitCost {
    pub(crate) fn of(minor: Option<i64>, currency: Option<String>) -> Option<Self> {
        Some(UnitCost { amount_minor: minor?, currency: currency? })
    }

    pub(crate) fn money(self, field: &str) -> Result<Money, Error> {
        let currency = Currency::parse(&self.currency).map_err(|_| {
            Error::validation(vec![FieldError::new(
                format!("{field}.currency"),
                "invalid",
                "must be an ISO 4217 currency code such as `VND`",
            )])
        })?;
        Ok(Money::new(self.amount_minor, currency))
    }
}

/// What some goods cost together.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct GoodsCost {
    /// Of how many goods; the cost of the others is not known.
    goods: i64,
    /// All of them together, in the smallest unit of the currency.
    amount_minor: i64,
    /// ISO 4217 code.
    #[schema(example = "VND")]
    currency: String,
}

impl GoodsCost {
    pub(crate) fn of(goods: i64, minor: i64, currency: Option<String>) -> Option<Self> {
        let currency = currency.filter(|_| goods != 0)?;
        Some(GoodsCost { goods, amount_minor: minor, currency })
    }
}

/// Phiên bản phải nêu đúng: `*` thì lệnh nhận hàng gọi lại sẽ nhập hàng lần nữa.
pub(crate) fn exact(expected: Option<Timestamp>) -> Result<Timestamp, Error> {
    expected.ok_or_else(|| {
        Error::validation(vec![FieldError::new(
            "version",
            "exact",
            "must be the `version` you read, not `*`: sending the same delivery twice would take the goods in twice",
        )])
    })
}

/// Giá trị một bộ lọc phải nằm trong danh sách cố định.
pub(crate) fn choice(
    field: &'static str,
    raw: Option<String>,
    all: &[&str],
) -> Result<Option<String>, Error> {
    match raw {
        Some(raw) if !all.contains(&raw.as_str()) => Err(Error::validation(vec![
            FieldError::new(field, "choice", "must be one of: {choices}")
                .with_param("choices", all.join(", ")),
        ])),
        raw => Ok(raw),
    }
}
