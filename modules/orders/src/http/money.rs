//! Tiền của một đơn, phía cửa hàng: ghi tiền đã nhận, hoàn tiền. Hai quyền khác nhau.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::views::PaymentResponse;
use crate::payments::Received;
use crate::permissions::{ORDERS_PAYMENTS_REVERSE, ORDERS_PAYMENTS_WRITE, ORDERS_REFUND};
use crate::refunds::{GivenBack, Settled};
use crate::service::{OrderService, Right, Who};

pub(super) fn routes(service: Arc<OrderService>) -> Routes {
    routes![record_payment, reverse_payment, refund_order, settle_refund].with_state(service)
}

/// Money that arrived. Never write card data anywhere here.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordPaymentRequest {
    /// Your own key of this payment, 1 to 100 letters, digits, `-`, `_`, `.` and `:`. The same again records nothing more.
    #[schema(example = "transfer-1")]
    pub(crate) key: String,
    /// `cod` (cash, also collected by the carrier) or `bank_transfer`. `cod` is refused when the order has `no_cash`.
    #[schema(example = "bank_transfer")]
    pub(crate) method: String,
    /// At most what the buyer agreed to pay less what was already paid: money can arrive after a discount, after goods came back or the order was
    /// cancelled, and what is too much then has to be given back.
    #[schema(minimum = 1, example = 555500)]
    pub(crate) amount_minor: i64,
    /// Number of the transaction at the bank, at most 100 characters. The same number is never recorded twice for an order,
    /// also when a gateway reported it: capitals and spaces do not count.
    pub(crate) reference: Option<String>,
    /// At most 500 characters; only staff sees it.
    pub(crate) note: Option<String>,
}

impl From<RecordPaymentRequest> for Received {
    fn from(input: RecordPaymentRequest) -> Self {
        let RecordPaymentRequest { key, method, amount_minor, reference, note } = input;
        Received { key, method, amount_minor, reference, note }
    }
}

/// A payment or refund that was recorded by mistake.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReversePaymentRequest {
    /// What was wrong. 1 to 500 characters; only staff sees it.
    #[schema(example = "138.000 typed instead of 13.800")]
    pub(crate) note: String,
}

/// Money to give back.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RefundOrderRequest {
    /// Your own key of this refund, 1 to 100 letters, digits, `-`, `_`, `.` and `:`. The same again gives nothing more back.
    #[schema(example = "refund-1")]
    pub(crate) key: String,
    /// At most `refund_due_minor` of the order.
    #[schema(minimum = 1, example = 185000)]
    pub(crate) amount_minor: i64,
    /// `cod` (cash) or `bank_transfer`: you already gave the money back, this records it. Omitted: the gateway of `payment_id` sends it back.
    pub(crate) method: Option<String>,
    /// The payment it comes from; needed without `method`.
    pub(crate) payment_id: Option<Uuid>,
    /// The return it is for.
    pub(crate) return_id: Option<Uuid>,
    /// Number of the transaction at the bank, at most 100 characters. The same number is never recorded twice for an order.
    pub(crate) reference: Option<String>,
    /// At most 500 characters; only staff sees it.
    pub(crate) note: Option<String>,
}

/// What became of a refund, as the payment partner says.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettleRefundRequest {
    /// `true`: the partner gave the money to the buyer. `false`: it did not and will not; the money can be given back another way.
    pub(crate) refunded: bool,
    /// Number of the transaction at the partner, at most 100 characters; needed when `refunded`.
    pub(crate) reference: Option<String>,
    /// At most 500 characters; only staff sees it.
    pub(crate) note: Option<String>,
}

impl From<SettleRefundRequest> for Settled {
    fn from(input: SettleRefundRequest) -> Self {
        let SettleRefundRequest { refunded, reference, note } = input;
        Settled { refunded, reference, note }
    }
}

impl From<RefundOrderRequest> for GivenBack {
    fn from(input: RefundOrderRequest) -> Self {
        let RefundOrderRequest {
            key,
            amount_minor,
            method,
            payment_id,
            return_id,
            reference,
            note,
        } = input;
        GivenBack { key, amount_minor, method, payment_id, return_id, reference, note }
    }
}

/// Record money that arrived for an order.
///
/// Requires `orders.payments.write` at the unit that sells: cash, or a bank transfer you see on the account of the shop. Sent again with the same
/// `key` or `reference`: nothing more is recorded.
#[endpoint(
    post,
    path = "/{id}/payments",
    permission = "orders.payments.write",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = RecordPaymentRequest,
    responses(
        (status = 200, description = "The payment.", body = Data<PaymentResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "More than the order costs (`orders.more_than_due`), cash for goods that may not be paid in cash (`orders.cash_not_allowed`), or the key or reference already recorded another amount (`orders.payment_conflict`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn record_payment(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RecordPaymentRequest>,
) -> Result<Data<PaymentResponse>, Error> {
    principal.may_attempt(&ORDERS_PAYMENTS_WRITE)?;
    let who = Who::staff(&principal);
    let right = Right::Staff(&principal, &ORDERS_PAYMENTS_WRITE);
    let row = service.receive_money(&tenant, &who, right, id, &input.into()).await?;
    Ok(Data { data: (&row).into() })
}

/// Reverse a payment recorded by mistake.
///
/// Requires `orders.payments.reverse` at the unit that sells. For a payment or refund that staff recorded by hand with a wrong amount, or twice. The
/// wrong entry stays, a `reversal` is added, and both no longer count; then record the right one, with a new `key` and the same `reference` if you
/// like. An order that is no longer paid waits for its money again (`expires_at`). Again: nothing more happens.
#[endpoint(
    post,
    path = "/{id}/payments/{payment_id}/reverse",
    permission = "orders.payments.reverse",
    approval = "agent",
    params(
        ("id" = Uuid, Path, description = "Id of the order."),
        ("payment_id" = Uuid, Path, description = "Id of the payment or refund."),
    ),
    request_body = ReversePaymentRequest,
    responses(
        (status = 200, description = "The reversal.", body = Data<PaymentResponse>),
        (status = 404, description = "No order (`orders.order_not_found`) or payment (`orders.payment_not_found`) with this id.", body = Problem),
        (status = 409, description = "Not recorded by hand, or a gateway confirmed it (`orders.payment_not_reversible`); the money was given back since (`orders.payment_given_back`); or the goods are leaving right now (`orders.being_shipped`).", body = Problem),
        (status = 422, description = "A value is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn reverse_payment(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, payment_id)): Path<(Uuid, Uuid)>,
    ValidJson(input): ValidJson<ReversePaymentRequest>,
) -> Result<Data<PaymentResponse>, Error> {
    principal.may_attempt(&ORDERS_PAYMENTS_REVERSE)?;
    let who = Who::staff(&principal);
    let right = Right::Staff(&principal, &ORDERS_PAYMENTS_REVERSE);
    let row = service.reverse_payment(&tenant, &who, right, id, payment_id, &input.note).await?;
    Ok(Data { data: (&row).into() })
}

/// Give money of an order back.
///
/// Requires `orders.refund` at the unit that sells. Only what is owed: what was paid for a cancelled order, or for goods that came back. Never more
/// than was paid. Sent again with the same `key`: nothing more is given back.
#[endpoint(
    post,
    path = "/{id}/refunds",
    permission = "orders.refund",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = RefundOrderRequest,
    responses(
        (status = 200, description = "The refund. `pending`: the gateway has not answered yet; it is asked again.", body = Data<PaymentResponse>),
        (status = 404, description = "No order (`orders.order_not_found`), payment (`orders.payment_not_found`) or return (`orders.return_not_found`) with this id.", body = Problem),
        (status = 409, description = "More than is owed (`orders.more_than_refundable`), the key or reference already gave back something else (`orders.payment_conflict`), or the gateway is gone (`orders.gateway_not_offered`).", body = Problem),
        (status = 422, description = "A value is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn refund_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RefundOrderRequest>,
) -> Result<Data<PaymentResponse>, Error> {
    principal.may_attempt(&ORDERS_REFUND)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_REFUND));
    let row = service.refund(&tenant, &who, right, id, &input.into()).await?;
    Ok(Data { data: (&row).into() })
}

/// Record what became of a refund.
///
/// Requires `orders.refund` at the unit that sells. For a refund that stays `pending` because the payment gateway is gone or never answers: look it up
/// at the payment partner first, because money given back another way cannot be taken from the buyer again. Again with the same answer: nothing more
/// happens.
#[endpoint(
    post,
    path = "/{id}/refunds/{refund_id}/settle",
    permission = "orders.refund",
    approval = "agent",
    params(
        ("id" = Uuid, Path, description = "Id of the order."),
        ("refund_id" = Uuid, Path, description = "Id of the refund."),
    ),
    request_body = SettleRefundRequest,
    responses(
        (status = 200, description = "The refund.", body = Data<PaymentResponse>),
        (status = 404, description = "No order (`orders.order_not_found`), or no refund of a gateway (`orders.payment_not_found`) with this id.", body = Problem),
        (status = 409, description = "It was already given back, or the money went back another way since; code `orders.payment_conflict`.", body = Problem),
        (status = 422, description = "A value is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn settle_refund(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, refund_id)): Path<(Uuid, Uuid)>,
    ValidJson(input): ValidJson<SettleRefundRequest>,
) -> Result<Data<PaymentResponse>, Error> {
    principal.may_attempt(&ORDERS_REFUND)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_REFUND));
    let row = service.settle_refund(&tenant, &who, right, id, refund_id, &input.into()).await?;
    Ok(Data { data: (&row).into() })
}
