//! Money arithmetic shared by the commerce modules: every module adds, rounds, splits, taxes and discounts the same way.
//!
//! Pure functions on whole numbers: no database, no network, no clock, no float. An amount is an `i64` count of the
//! smallest unit of its currency (dong, cents). A result that does not fit is an error, never a wrapped number, and
//! nothing rounds unless the caller passes the rounding. How to use it, with worked examples: `docs/MONEY.md`.
//!
//! Vietnamese defaults (tax rates by day, rounding) are data in `rules/vn.json`, read by [`RuleBook::vietnam`].

// Vì sao có kiểu lỗi riêng thay vì `kernel::error::Error`: mã lỗi gửi client phải mang tên module và bản dịch nằm trong
// `locales/vi.json` của module (luật `i18n` của core chỉ đọc mã nguồn module). Bên gọi đổi `MoneyError` sang lỗi của mình.
// Từ kernel chỉ lấy `Currency` và `time`, nên chuyển thư viện này lên core chỉ là đổi hai dòng `use`.

mod allocate;
mod discount;
mod error;
mod exchange;
mod money;
mod order;
mod ratio;
mod rounding;
mod rules;
mod tax;
mod unit_price;

pub use allocate::MAX_PARTS;
pub use discount::{Discount, DiscountTiming};
pub use error::MoneyError;
pub use exchange::ExchangeRate;
pub use money::Money;
pub use order::{
    CashDue, Line, LineTotals, OrderTotals, Policy, PriceBasis, RateTotals, TaxMethod,
};
pub use ratio::Ratio;
pub use rounding::{Rounding, RoundingMode};
pub use rules::{PolicyRule, RateRule, RuleBook};
pub use tax::{TaxTreatment, Taxed};
pub use unit_price::{price_of_quantity, unit_price};

#[cfg(test)]
mod tests;
