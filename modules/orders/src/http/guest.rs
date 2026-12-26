//! Đơn của người không có tài khoản, mở bằng số đơn và mã bí mật họ nhận lúc đặt (`/guest/…`). Sai số hay sai mã: cùng một 404. Mã nằm trong thân request nên không vào nhật ký truy cập.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    ClientInfo, NoStore, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::Shopfront;
use super::own::{
    CancelMyOrderRequest, PayMyOrderRequest, PaymentStartResponse, RequestReturnRequest, shown,
};
use super::views::MyOrderResponse;
use crate::entity::{Order, return_status};
use crate::limits::Limited;
use crate::read::Mine;
use crate::service::{Right, Who};

pub(super) fn routes(state: Arc<Shopfront>) -> Routes {
    routes![
        view_guest_order,
        cancel_guest_order,
        pay_guest_order,
        request_guest_return,
        withdraw_guest_return
    ]
    .with_state(state)
}

/// Names an order and proves it is yours.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuestOrderRequest {
    /// Number of the order.
    #[validate(length(max = 40))]
    #[schema(example = "DH261226-0042")]
    number: String,
    /// The `access_key` you got when you ordered, also in the mail about the order.
    #[validate(length(max = 200))]
    #[schema(write_only)]
    access_key: String,
}

/// Cancels an order placed without an account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelGuestOrderRequest {
    #[schema(inline)]
    order: GuestOrderRequest,
    #[schema(inline)]
    cancel: CancelMyOrderRequest,
}

/// Pays an order placed without an account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PayGuestOrderRequest {
    #[schema(inline)]
    order: GuestOrderRequest,
    #[schema(inline)]
    pay: PayMyOrderRequest,
}

/// Asks to return goods of an order placed without an account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestGuestReturnRequest {
    #[schema(inline)]
    order: GuestOrderRequest,
    #[serde(rename = "return")]
    #[schema(inline)]
    back: RequestReturnRequest,
}

/// Withdraws a return of an order placed without an account.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WithdrawGuestReturnRequest {
    #[schema(inline)]
    order: GuestOrderRequest,
    return_id: Uuid,
}

/// Đơn mà request này mở được, và băm của mã.
async fn opened(
    state: &Shopfront,
    tenant: &TenantContext,
    principal: Option<&Principal>,
    client: &ClientInfo,
    named: &GuestOrderRequest,
) -> Result<(Order, String), Error> {
    state.limits.check(tenant, Limited::Lookup, principal, client).await?;
    let found = state.service.guest_order(tenant, &named.number, &named.access_key).await?;
    match found {
        (order, Mine::Secret(hash)) => Ok((order, hash)),
        (_, Mine::Account(_)) => Err(crate::errors::order_not_found()),
    }
}

/// See an order placed without an account.
///
/// No sign-in needed: the number of the order and its `access_key` open it. A wrong number and a wrong key get the same answer.
#[endpoint(
    post,
    path = "/guest/view",
    public,
    request_body = GuestOrderRequest,
    responses(
        (status = 200, description = "The order.", body = Data<MyOrderResponse>),
        (status = 404, description = "No order with this number and key; code `orders.order_not_found`.", body = Problem),
        (status = 429, description = "Too many requests from this address; code `orders.too_many_requests`.", body = Problem),
    )
)]
async fn view_guest_order(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    ValidJson(input): ValidJson<GuestOrderRequest>,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let (order, _) = opened(&state, &tenant, principal.as_ref(), &client, &input).await?;
    shown(&state.service, &tenant, order).await
}

/// Cancel an order placed without an account.
///
/// Until the shop starts to prepare it (`can_cancel`). Again: nothing more happens.
#[endpoint(
    post,
    path = "/guest/cancel",
    public,
    request_body = CancelGuestOrderRequest,
    responses(
        (status = 200, description = "The cancelled order.", body = Data<MyOrderResponse>),
        (status = 404, description = "No order with this number and key; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "Too late: the shop already prepares it (`orders.wrong_status`, `orders.being_shipped`). Contact the shop.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 429, description = "Too many requests from this address; code `orders.too_many_requests`.", body = Problem),
    )
)]
async fn cancel_guest_order(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    ValidJson(input): ValidJson<CancelGuestOrderRequest>,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let (order, hash) = opened(&state, &tenant, principal.as_ref(), &client, &input.order).await?;
    let (right, who) = (Right::Secret(&hash), Who::buyer(None));
    let (reason, note) = (&input.cancel.reason, input.cancel.note.as_deref());
    let order = state.service.cancel(&tenant, &who, right, order.id, reason, note).await?;
    shown(&state.service, &tenant, order).await
}

/// Pay an order placed without an account.
///
/// Answers where to go: a page of a licensed payment partner, or a QR code. Never send card data here.
#[endpoint(
    post,
    path = "/guest/pay",
    public,
    request_body = PayGuestOrderRequest,
    responses(
        (status = 200, description = "Where to pay.", body = Data<PaymentStartResponse>),
        (status = 404, description = "No order with this number and key; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "This shop does not take payments that way (`orders.gateway_not_offered`), or nothing is due (`orders.wrong_status`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 429, description = "Too many requests from this address; code `orders.too_many_requests`.", body = Problem),
    )
)]
async fn pay_guest_order(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    ValidJson(input): ValidJson<PayGuestOrderRequest>,
) -> Result<NoStore<Data<PaymentStartResponse>>, Error> {
    let (order, hash) = opened(&state, &tenant, principal.as_ref(), &client, &input.order).await?;
    let (right, who) = (Right::Secret(&hash), Who::buyer(None));
    let (gateway, back) = (input.pay.gateway.as_deref(), input.pay.return_url.as_deref());
    let start = state.service.start_payment(&tenant, &who, right, order.id, gateway, back);
    let (_, start) = start.await?;
    Ok(NoStore(Data { data: start.into() }))
}

/// Ask to return goods of an order placed without an account.
///
/// For the reasons and until the moments in `return_windows`.
#[endpoint(
    post,
    path = "/guest/returns",
    public,
    request_body = RequestGuestReturnRequest,
    responses(
        (status = 200, description = "The order with the return.", body = Data<MyOrderResponse>),
        (status = 404, description = "No order with this number and key; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The order was not delivered yet (`orders.wrong_status`), it is too late for this reason (`orders.return_too_late`), the key asked for something else (`orders.return_key_reused`), or there are too many returns (`orders.too_many_returns`).", body = Problem),
        (status = 422, description = "A value is invalid, or more is returned than was delivered; see `errors`.", body = Problem),
        (status = 429, description = "Too many requests from this address; code `orders.too_many_requests`.", body = Problem),
    )
)]
async fn request_guest_return(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    ValidJson(input): ValidJson<RequestGuestReturnRequest>,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let (order, hash) = opened(&state, &tenant, principal.as_ref(), &client, &input.order).await?;
    let (right, who) = (Right::Secret(&hash), Who::buyer(None));
    state.service.ask_return(&tenant, &who, right, order.id, &input.back.into()).await?;
    let order = state.service.placed_order(&tenant, order.id).await?;
    shown(&state.service, &tenant, order).await
}

/// Withdraw a return of an order placed without an account.
///
/// Until the shop has the goods. Again: nothing more happens.
#[endpoint(
    post,
    path = "/guest/returns/withdraw",
    public,
    request_body = WithdrawGuestReturnRequest,
    responses(
        (status = 200, description = "The order.", body = Data<MyOrderResponse>),
        (status = 404, description = "No order with this number and key (`orders.order_not_found`), or no such return (`orders.return_not_found`).", body = Problem),
        (status = 409, description = "The return is over; code `orders.return_closed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 429, description = "Too many requests from this address; code `orders.too_many_requests`.", body = Problem),
    )
)]
async fn withdraw_guest_return(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    ValidJson(input): ValidJson<WithdrawGuestReturnRequest>,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let (order, hash) = opened(&state, &tenant, principal.as_ref(), &client, &input.order).await?;
    let (right, who) = (Right::Secret(&hash), Who::buyer(None));
    let (id, to) = (input.return_id, return_status::WITHDRAWN);
    state.service.answer_return(&tenant, &who, right, order.id, id, to, None).await?;
    let order = state.service.placed_order(&tenant, order.id).await?;
    shown(&state.service, &tenant, order).await
}
