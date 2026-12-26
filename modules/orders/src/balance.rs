//! Còn nợ bao nhiêu, hoàn được bao nhiêu: MỘT công thức cho mọi chỗ hỏi, từ những con số đã lưu ở đơn.
//!
//! `phải trả` = 0 nếu đơn đã huỷ, không thì tổng đơn − giá trị hàng đã nhận lại. `giữ` = đã trả − đã hoàn. Giữ ít hơn phải trả: còn nợ. Giữ nhiều hơn:
//! phải hoàn phần dư, và chỉ được hoàn đúng phần dư đó.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use modules_money::Money;

use crate::entity::{Order, payment_status, status};
use crate::totals::unexpected;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Balance {
    /// Người mua còn phải trả.
    pub due: i64,
    /// Cửa hàng còn phải hoàn.
    pub refundable: i64,
}

pub(crate) fn currency(order: &Order) -> Result<Currency, Error> {
    Currency::parse(&order.currency).map_err(Error::internal)
}

pub(crate) fn of(order: &Order) -> Result<Balance, Error> {
    let currency = currency(order)?;
    let money = |minor| Money::new(minor, currency);
    let owed = if order.status == status::CANCELLED {
        Money::zero(currency)
    } else {
        money(order.total_minor).minus(money(order.returned_minor)).map_err(unexpected)?
    };
    let kept = money(order.paid_minor).minus(money(order.refunded_minor)).map_err(unexpected)?;
    let left = kept.minus(owed).map_err(unexpected)?.minor();
    Ok(Balance { due: left.min(0).saturating_neg(), refundable: left.max(0) })
}

/// Trạng thái thanh toán ứng với các con số của `order`.
pub(crate) fn payment_status_of(order: &Order) -> Result<&'static str, Error> {
    Ok(if order.paid_minor == 0 {
        // Đơn 0 đồng thì không có gì phải trả.
        if order.total_minor == 0 { payment_status::PAID } else { payment_status::UNPAID }
    } else if order.refunded_minor >= order.paid_minor {
        payment_status::REFUNDED
    } else if order.refunded_minor > 0 {
        payment_status::PARTLY_REFUNDED
    } else if of(order)?.due > 0 {
        payment_status::PARTLY_PAID
    } else {
        payment_status::PAID
    })
}

/// Cập nhật trạng thái thanh toán và mốc nợ tiền hoàn sau khi các con số của `order` đổi.
pub(crate) fn refresh(order: &mut Order) -> Result<(), Error> {
    order.payment_status = payment_status_of(order)?.to_owned();
    // Khoản đang nhờ cổng hoàn thì người mua chưa nhận được gì: hạn phải hoàn vẫn chạy từ mốc cũ.
    let owes = of(order)?.refundable > 0 || order.refunding_minor > 0;
    order.refund_since = match (owes, order.refund_since) {
        (true, None) => Some(autoxide_kernel::time::Timestamp::now()),
        (true, since) => since,
        (false, _) => None,
    };
    Ok(())
}
