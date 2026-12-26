//! Tool của các bước một đơn, của tiền và của trả hàng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, newest_first};
use crate::entity::return_status;
use crate::http::money::{RecordPaymentRequest, RefundOrderRequest, SettleRefundRequest};
use crate::http::returns::{
    ArrivedLineRequest, CreateReturnRequest, ReceiveReturnRequest, ReturnListQuery,
};
use crate::http::views::{OrderStateResponse, PaymentResponse, ReturnResponse};
use crate::lifecycle::Carrier;
use crate::permissions::{
    ORDERS_CANCEL, ORDERS_FULFIL, ORDERS_PAYMENTS_REVERSE, ORDERS_PAYMENTS_WRITE, ORDERS_READ,
    ORDERS_REFUND, ORDERS_RETURNS_MANAGE, ORDERS_WRITE,
};
use crate::service::{OrderService, Right, Who};

/// The parcel.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShipOrderInput {
    /// Id of the order.
    id: Uuid,
    /// At most 100 characters. The buyer sees it.
    carrier: Option<String>,
    /// At most 100 characters. The buyer sees it.
    tracking_code: Option<String>,
}

/// Goods the buyer received.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliverOrderInput {
    /// Id of the order.
    id: Uuid,
    /// When the buyer got them; default: now. Not in the future, and not before they were handed to the carrier. More than 7 days ago needs
    /// `orders.deliveries.backdate` too.
    delivered_at: Option<Timestamp>,
}

/// Goods that came back without having been received.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UndeliverOrderInput {
    /// Id of the order.
    id: Uuid,
    /// `true`: the goods are here and can be sold again. `false`: lost or broken.
    restock: bool,
    /// At most 1000 characters; only staff sees it.
    note: Option<String>,
}

/// Why the shop cancels.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelOrderInput {
    /// Id of the order.
    id: Uuid,
    /// `buyer_asked`, `out_of_stock`, `cannot_deliver`, `suspicious`, `wrong_price` or `other`. The buyer sees it.
    reason: String,
    /// At most 1000 characters; only staff sees it.
    note: Option<String>,
}

/// Until when to wait.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtendOrderInput {
    /// Id of the order.
    id: Uuid,
    /// In the future, at most 90 days from now.
    until: Timestamp,
}

/// Money that arrived. Never card data.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordPaymentInput {
    /// Id of the order.
    id: Uuid,
    #[schema(inline)]
    payment: RecordPaymentRequest,
}

/// A payment or refund that was recorded by mistake.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReversePaymentInput {
    /// Id of the order.
    id: Uuid,
    /// Id of the payment or refund.
    payment_id: Uuid,
    /// What was wrong. 1 to 500 characters; only staff sees it.
    note: String,
}

/// Money to give back.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RefundOrderInput {
    /// Id of the order.
    id: Uuid,
    #[schema(inline)]
    refund: RefundOrderRequest,
}

/// What became of a refund, as the payment partner says.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettleRefundInput {
    /// Id of the order.
    id: Uuid,
    /// Id of the refund.
    refund_id: Uuid,
    #[schema(inline)]
    outcome: SettleRefundRequest,
}

/// Which returns to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListReturnsInput {
    /// Only returns of this order.
    order_id: Option<Uuid>,
    /// Only returns to exactly this unit of the organization tree.
    org_id: Option<Uuid>,
    /// `requested`, `approved`, `rejected`, `withdrawn` or `received`.
    status: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// What the shop answers.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApproveReturnInput {
    /// Id of the return.
    id: Uuid,
    /// Where to send the goods, for example. The buyer sees it.
    answer: Option<String>,
}

/// Why the shop refuses.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RejectReturnInput {
    /// Id of the return.
    id: Uuid,
    /// The buyer sees it.
    answer: String,
}

/// The goods that arrived.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiveReturnInput {
    /// Id of the return.
    id: Uuid,
    /// Only the lines that differ; the others arrived in full and can be sold again.
    #[schema(inline)]
    lines: Option<Vec<ArrivedLineRequest>>,
    /// `true`: also give the delivery fee back. Default `false`.
    refund_shipping: Option<bool>,
}

pub(super) fn steps(service: &Arc<OrderService>) -> Vec<Tool> {
    let (confirm, prepare, ship) = (service.clone(), service.clone(), service.clone());
    let (deliver, undeliver, complete) = (service.clone(), service.clone(), service.clone());
    let (cancel, extend, hold) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "confirm_order",
            "Accept an order: from now on the shop owes the goods, and the buyer is told.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = confirm.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_WRITE);
                    let order = service.confirm(&tenant, &who, right, input.id).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_WRITE)
        .idempotent(),
        Tool::new(
            "prepare_order",
            "Start to prepare a confirmed order. The buyer can no longer cancel it alone.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = prepare.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_WRITE);
                    let order = service.prepare(&tenant, &who, right, input.id).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_WRITE)
        .idempotent(),
        Tool::new(
            "ship_order",
            "Hand an order over to the carrier: takes its goods out of the warehouse and tells the buyer.",
            move |tenant: TenantContext, principal: Principal, input: ShipOrderInput| {
                let service = ship.clone();
                async move {
                    let (carrier, code) = (input.carrier.as_deref(), input.tracking_code.as_deref());
                    let parcel = Carrier::checked(carrier, code)?;
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_FULFIL);
                    let order = service.ship(&tenant, &who, right, input.id, &parcel).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_FULFIL)
        .idempotent(),
        Tool::new(
            "deliver_order",
            "Record that the buyer received an order. The tax rates of the day of `delivered_at` (default: now) become final: send it when you record late.",
            move |tenant: TenantContext, principal: Principal, input: DeliverOrderInput| {
                let service = deliver.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_FULFIL);
                    let DeliverOrderInput { id, delivered_at } = input;
                    let order =
                        service.deliver(&tenant, &who, right, id, delivered_at).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_FULFIL)
        .idempotent(),
        Tool::new(
            "undeliver_order",
            "Record that a shipped order came back without having been received. The order is cancelled.",
            move |tenant: TenantContext, principal: Principal, input: UndeliverOrderInput| {
                let service = undeliver.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_FULFIL);
                    let UndeliverOrderInput { id, restock, note } = input;
                    let note = note.as_deref();
                    let order = service.undeliver(&tenant, &who, right, id, restock, note).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_FULFIL)
        .idempotent(),
        Tool::new(
            "complete_order",
            "Close an order that is delivered and paid, with no open return.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = complete.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_WRITE);
                    let order = service.complete(&tenant, &who, right, input.id).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_WRITE)
        .idempotent(),
        Tool::new(
            "cancel_order",
            "Cancel an order for the shop, until its goods leave. They go back on sale and the buyer is told. An agent needs a person to approve it.",
            move |tenant: TenantContext, principal: Principal, input: CancelOrderInput| {
                let service = cancel.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_CANCEL);
                    let (reason, note) = (&input.reason, input.note.as_deref());
                    let order =
                        service.cancel(&tenant, &who, right, input.id, reason, note).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_CANCEL)
        .destructive()
        .idempotent()
        .requires_approval_for_agent(),
        Tool::new(
            "extend_order",
            "Move the moment an unpaid or unanswered order cancels itself.",
            move |tenant: TenantContext, principal: Principal, input: ExtendOrderInput| {
                let service = extend.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_WRITE);
                    let order = service.extend(&tenant, &who, right, input.id, input.until).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_WRITE)
        .idempotent(),
        Tool::new(
            "hold_order_goods",
            "Hold the goods of an order whose `stock` is `short` again. `stock` in the answer says whether it worked.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = hold.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_WRITE);
                    let order = service.hold_again(&tenant, &who, right, input.id).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_WRITE),
    ]
}

pub(super) fn money(service: &Arc<OrderService>) -> Vec<Tool> {
    let (record, refund, settle) = (service.clone(), service.clone(), service.clone());
    let reverse = service.clone();
    vec![
        Tool::new(
            "record_payment",
            "Record money that arrived for an order: cash or a bank transfer someone saw on the account of the shop. The same `key` or \
             `reference` again records nothing more.",
            move |tenant: TenantContext, principal: Principal, input: RecordPaymentInput| {
                let service = record.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_PAYMENTS_WRITE);
                    let payment = input.payment.into();
                    let row = service.receive_money(&tenant, &who, right, input.id, &payment);
                    Ok::<PaymentResponse, Error>((&row.await?).into())
                }
            },
        )
        .requires(ORDERS_PAYMENTS_WRITE)
        .idempotent(),
        Tool::new(
            "reverse_payment",
            "Take back a payment or refund that was recorded by hand by mistake: it stays visible and no longer counts. An agent needs a person to approve it.",
            move |tenant: TenantContext, principal: Principal, input: ReversePaymentInput| {
                let service = reverse.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_PAYMENTS_REVERSE);
                    let ReversePaymentInput { id, payment_id, note } = input;
                    let row = service
                        .reverse_payment(&tenant, &who, right, id, payment_id, &note)
                        .await?;
                    Ok::<PaymentResponse, Error>((&row).into())
                }
            },
        )
        .requires(ORDERS_PAYMENTS_REVERSE)
        .destructive()
        .idempotent()
        .requires_approval_for_agent(),
        Tool::new(
            "refund_order",
            "Give money of an order back: at most `refund_due_minor`. The same `key` again gives nothing more back. An agent needs a person to \
             approve it.",
            move |tenant: TenantContext, principal: Principal, input: RefundOrderInput| {
                let service = refund.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_REFUND);
                    let back = input.refund.into();
                    let row = service.refund(&tenant, &who, right, input.id, &back).await?;
                    Ok::<PaymentResponse, Error>((&row).into())
                }
            },
        )
        .requires(ORDERS_REFUND)
        .destructive()
        .idempotent()
        .requires_approval_for_agent(),
        Tool::new(
            "settle_refund",
            "Record what became of a refund that stays `pending` because its payment gateway never answers. Look it up at the payment partner first. An \
             agent needs a person to approve it.",
            move |tenant: TenantContext, principal: Principal, input: SettleRefundInput| {
                let service = settle.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_REFUND);
                    let SettleRefundInput { id, refund_id, outcome } = input;
                    let outcome = outcome.into();
                    let row = service
                        .settle_refund(&tenant, &who, right, id, refund_id, &outcome)
                        .await?;
                    Ok::<PaymentResponse, Error>((&row).into())
                }
            },
        )
        .requires(ORDERS_REFUND)
        .destructive()
        .idempotent()
        .requires_approval_for_agent(),
    ]
}

pub(super) fn returns(service: &Arc<OrderService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (approve, reject, receive) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_returns",
            "List goods buyers give back, newest first. `status: requested` gives those waiting for an answer.",
            move |tenant: TenantContext, principal: Principal, input: ListReturnsInput| {
                let service = list.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let ListReturnsInput { order_id, org_id, status, .. } = input;
                    let filter = ReturnListQuery { order_id, org_id, status }.filter()?;
                    let page = service.list_returns(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<ReturnResponse>, Error>(page.map(|view| (&view).into()))
                }
            },
        )
        .requires(ORDERS_READ),
        Tool::new(
            "get_return",
            "Get a return.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let view = service.return_to_read(&tenant, &principal, input.id).await?;
                    Ok::<ReturnResponse, Error>((&view).into())
                }
            },
        )
        .requires(ORDERS_READ),
        Tool::new(
            "create_return",
            "Enter a return for a buyer. The same `key` again enters nothing more.",
            move |tenant: TenantContext, principal: Principal, input: CreateReturnRequest| {
                let service = create.clone();
                async move {
                    let (order, wanted) = input.split();
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_RETURNS_MANAGE);
                    let view = service.ask_return(&tenant, &who, right, order, &wanted).await?;
                    Ok::<ReturnResponse, Error>((&view).into())
                }
            },
        )
        .requires(ORDERS_RETURNS_MANAGE)
        .idempotent(),
        Tool::new(
            "approve_return",
            "Approve a return: the buyer may send the goods back.",
            move |tenant: TenantContext, principal: Principal, input: ApproveReturnInput| {
                let service = approve.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_RETURNS_MANAGE);
                    let order = service.order_of_return(&tenant, &principal, input.id).await?;
                    let (to, answer) = (return_status::APPROVED, input.answer.as_deref());
                    let view = service
                        .answer_return(&tenant, &who, right, order, input.id, to, answer)
                        .await?;
                    Ok::<ReturnResponse, Error>((&view).into())
                }
            },
        )
        .requires(ORDERS_RETURNS_MANAGE)
        .idempotent(),
        Tool::new(
            "reject_return",
            "Refuse a return and say why. Goods that are not as promised have to be taken back by law.",
            move |tenant: TenantContext, principal: Principal, input: RejectReturnInput| {
                let service = reject.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_RETURNS_MANAGE);
                    let order = service.order_of_return(&tenant, &principal, input.id).await?;
                    let (to, answer) = (return_status::REJECTED, Some(input.answer.as_str()));
                    let view = service
                        .answer_return(&tenant, &who, right, order, input.id, to, answer)
                        .await?;
                    Ok::<ReturnResponse, Error>((&view).into())
                }
            },
        )
        .requires(ORDERS_RETURNS_MANAGE)
        .idempotent(),
        Tool::new(
            "receive_return",
            "Record that returned goods arrived: what can be sold again goes back to stock, and the money is owed to the buyer.",
            move |tenant: TenantContext, principal: Principal, input: ReceiveReturnInput| {
                let service = receive.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_RETURNS_MANAGE);
                    let ReceiveReturnInput { id, lines, refund_shipping } = input;
                    let order = service.order_of_return(&tenant, &principal, id).await?;
                    let arrived = ReceiveReturnRequest { lines, refund_shipping }.into();
                    let view =
                        service.receive_return(&tenant, &who, right, order, id, &arrived).await?;
                    Ok::<ReturnResponse, Error>((&view).into())
                }
            },
        )
        .requires(ORDERS_RETURNS_MANAGE)
        .idempotent(),
    ]
}
