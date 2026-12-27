//! Các bước của một đơn: mỗi chuyển trạng thái một lệnh, có quyền riêng. Lệnh nào gọi lại khi đơn đã ở trạng thái đó thì không làm gì thêm.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::views::OrderStateResponse;
use crate::lifecycle::Carrier;
use crate::permissions::{ORDERS_CANCEL, ORDERS_FULFIL, ORDERS_WRITE};
use crate::service::{OrderService, Right, Who};

pub(super) fn routes(service: Arc<OrderService>) -> Routes {
    routes![
        confirm_order,
        prepare_order,
        ship_order,
        deliver_order,
        undeliver_order,
        complete_order,
        cancel_order,
        extend_order,
        hold_order_goods
    ]
    .with_state(service)
}

/// The parcel.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShipOrderRequest {
    /// At most 100 characters. The buyer sees it.
    pub(crate) carrier: Option<String>,
    /// At most 100 characters. The buyer sees it.
    pub(crate) tracking_code: Option<String>,
}

/// Goods the buyer received.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliverOrderRequest {
    /// When the buyer got them; default: now. Not in the future, and not before they were handed to the carrier. More than 7 days ago needs
    /// `orders.deliveries.backdate` too.
    pub(crate) delivered_at: Option<Timestamp>,
}

/// Goods that came back without having been received.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UndeliverOrderRequest {
    /// `true`: the goods are here and can be sold again. `false`: lost or broken.
    pub(crate) restock: bool,
    /// At most 1000 characters; only staff sees it.
    pub(crate) note: Option<String>,
}

/// Why the shop cancels.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelOrderRequest {
    /// `buyer_asked`, `out_of_stock`, `cannot_deliver`, `suspicious`, `wrong_price` or `other`. The buyer sees it.
    #[schema(example = "out_of_stock")]
    pub(crate) reason: String,
    /// At most 1000 characters; only staff sees it.
    pub(crate) note: Option<String>,
}

/// Until when to wait.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtendOrderRequest {
    /// In the future, at most 90 days from now.
    pub(crate) until: Timestamp,
}

/// Accept an order.
///
/// Requires `orders.write` at the unit that sells. From now on the shop owes the goods: the contract is made. The buyer is told. Again: nothing
/// more happens.
#[endpoint(
    post,
    path = "/{id}/confirm",
    permission = "orders.write",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "It is not `pending` (`orders.wrong_status`), or its goods are no longer held (`orders.goods_not_held`).", body = Problem),
    )
)]
async fn confirm_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_WRITE)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_WRITE));
    let order = service.confirm(&tenant, &who, right, id).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Start to prepare an order.
///
/// Requires `orders.write` at the unit that sells. The buyer can no longer cancel it alone. An order that is not cash on delivery has to be paid
/// first.
#[endpoint(
    post,
    path = "/{id}/prepare",
    permission = "orders.write",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "It is not `confirmed` (`orders.wrong_status`), or not paid (`orders.not_paid`).", body = Problem),
    )
)]
async fn prepare_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_WRITE)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_WRITE));
    let order = service.prepare(&tenant, &who, right, id).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Hand an order over to the carrier.
///
/// Requires `orders.fulfil` at the unit that sells. Takes the goods out of the warehouse. The whole order leaves at once. The buyer is told.
#[endpoint(
    post,
    path = "/{id}/ship",
    permission = "orders.fulfil",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = ShipOrderRequest,
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "It is not `confirmed` or `preparing` (`orders.wrong_status`), not paid (`orders.not_paid`), fetched at the shop although you name a carrier or tracking code (`orders.nothing_to_deliver`), or its goods are not there (`orders.not_enough_stock`, `orders.goods_not_held`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn ship_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ShipOrderRequest>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_FULFIL)?;
    let parcel = Carrier::checked(input.carrier.as_deref(), input.tracking_code.as_deref())?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_FULFIL));
    let order = service.ship(&tenant, &who, right, id, &parcel).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Record that the buyer received an order.
///
/// Requires `orders.fulfil` at the unit that sells. Tax arises when the buyer gets the goods, so the rates of the day of `delivered_at` become final:
/// send it when you record a delivery late. What the buyer pays stays the same. The history keeps who recorded it, and when.
#[endpoint(
    post,
    path = "/{id}/deliver",
    permission = "orders.fulfil",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = DeliverOrderRequest,
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "It is not `shipped` (`orders.wrong_status`), or already recorded with another `delivered_at` (`orders.already_delivered`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn deliver_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<DeliverOrderRequest>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_FULFIL)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_FULFIL));
    let order = service.deliver(&tenant, &who, right, id, input.delivered_at).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Record that an order came back without having been received.
///
/// Requires `orders.fulfil` at the unit that sells. The order is cancelled, no tax arises, and what the buyer paid has to be given back.
#[endpoint(
    post,
    path = "/{id}/undeliver",
    permission = "orders.fulfil",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = UndeliverOrderRequest,
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "It is not `shipped`; code `orders.wrong_status`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn undeliver_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<UndeliverOrderRequest>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_FULFIL)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_FULFIL));
    let (restock, note) = (input.restock, input.note.as_deref());
    let order = service.undeliver(&tenant, &who, right, id, restock, note).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Close an order.
///
/// Requires `orders.write` at the unit that sells. Delivered, paid, nothing to give back and no open return.
#[endpoint(
    post,
    path = "/{id}/complete",
    permission = "orders.write",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "It is not `delivered` (`orders.wrong_status`), money is still due (`orders.not_paid`) or has to be given back, also when a refund is still `pending` (`orders.refund_due`), or a return is open (`orders.return_open`).", body = Problem),
    )
)]
async fn complete_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_WRITE)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_WRITE));
    let order = service.complete(&tenant, &who, right, id).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Cancel an order for the shop.
///
/// Requires `orders.cancel` at the unit that sells. Until the goods leave. They go back on sale, the buyer is told, and what was paid has to be given
/// back (`refund_due_minor`). Again: nothing more happens.
#[endpoint(
    post,
    path = "/{id}/cancel",
    permission = "orders.cancel",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = CancelOrderRequest,
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The goods already left (`orders.wrong_status`), or are leaving right now (`orders.being_shipped`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn cancel_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CancelOrderRequest>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_CANCEL)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_CANCEL));
    let (reason, note) = (&input.reason, input.note.as_deref());
    let order = service.cancel(&tenant, &who, right, id, reason, note).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Wait longer for an order.
///
/// Requires `orders.write` at the unit that sells. Moves `expires_at`, when an unpaid (or unanswered) order cancels itself; the goods stay held that
/// long.
#[endpoint(
    post,
    path = "/{id}/extend",
    permission = "orders.write",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = ExtendOrderRequest,
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The order waits for nothing; code `orders.wrong_status`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn extend_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ExtendOrderRequest>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_WRITE)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_WRITE));
    let order = service.extend(&tenant, &who, right, id, input.until).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Hold the goods of an order again.
///
/// Requires `orders.write` at the unit that sells. For an order whose `stock` is `short`, once the goods are there. `stock` in the answer says whether
/// it worked.
#[endpoint(
    post,
    path = "/{id}/hold-goods",
    permission = "orders.write",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The order now.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The goods are held, or already left; code `orders.wrong_status`.", body = Problem),
    )
)]
async fn hold_order_goods(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_WRITE)?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_WRITE));
    let order = service.hold_again(&tenant, &who, right, id).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}
