//! Đơn của chính người đang đăng nhập (`/me…`). Không nhận ID tài khoản hay khách nào từ ngoài; đơn của người khác trả lời như không có. Không có tool MCP: chỉ phiên của chính họ được vào.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoStore, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::views::{MyOrderResponse, MyOrderSummaryResponse, my_view};
use crate::api::PaymentStart;
use crate::entity::{Order, return_status};
use crate::read::{Mine, account};
use crate::returns::Wanted;
use crate::service::{OrderService, Right, Who};

pub(super) fn routes(service: Arc<OrderService>) -> Routes {
    routes![
        list_my_orders,
        get_my_order,
        cancel_my_order,
        pay_my_order,
        request_my_return,
        withdraw_my_return
    ]
    .with_state(service)
}

/// Why you cancel.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelMyOrderRequest {
    /// `changed_mind`, `wrong_information`, `too_slow`, `found_better_price` or `other`.
    #[schema(example = "changed_mind")]
    pub(crate) reason: String,
    /// At most 1000 characters.
    pub(crate) note: Option<String>,
}

/// How to pay.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PayMyOrderRequest {
    /// Name of the payment gateway; omitted: the one chosen when ordering.
    pub(crate) gateway: Option<String>,
    /// Page of the website to come back to.
    #[validate(length(max = 2000))]
    pub(crate) return_url: Option<String>,
}

/// Where to pay.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PaymentStartResponse {
    /// Page of the payment partner.
    url: Option<String>,
    /// Text of a QR code to show.
    qr: Option<String>,
}

impl From<PaymentStart> for PaymentStartResponse {
    fn from(start: PaymentStart) -> Self {
        PaymentStartResponse { url: start.url, qr: start.qr }
    }
}

/// How many of a part of the order come back.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReturnLineRequest {
    /// `lines[].parts[].id` of the order.
    pub(crate) part_id: Uuid,
    #[schema(minimum = 1, example = 1)]
    pub(crate) quantity: i64,
}

/// Goods to give back.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestReturnRequest {
    /// Your own key of this request, 1 to 100 letters, digits, `-`, `_`, `.` and `:`: sending it again asks for nothing more.
    #[schema(example = "return-1")]
    key: String,
    /// `wrong_information`, `not_as_described`, `damaged`, `defective`, `wrong_item`, `changed_mind` or `other`.
    #[schema(example = "damaged")]
    reason: String,
    /// At most 1000 characters.
    note: Option<String>,
    /// 1 to 200 lines.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<ReturnLineRequest>,
}

impl RequestReturnRequest {
    pub(crate) fn new(
        key: String,
        reason: String,
        note: Option<String>,
        lines: Vec<ReturnLineRequest>,
    ) -> Self {
        RequestReturnRequest { key, reason, note, lines }
    }
}

impl From<RequestReturnRequest> for Wanted {
    fn from(input: RequestReturnRequest) -> Self {
        Wanted {
            key: input.key,
            reason: input.reason,
            note: input.note,
            lines: input.lines.into_iter().map(|line| (line.part_id, line.quantity)).collect(),
        }
    }
}

/// Đơn cho người mua, kèm các bước của nó.
pub(crate) async fn shown(
    service: &OrderService,
    tenant: &TenantContext,
    order: Order,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let steps = service.steps(tenant, order.id).await?;
    let view = service.view(tenant, order).await?;
    Ok(NoStore(Data { data: my_view(view, steps)? }))
}

/// List your orders.
///
/// Only the signed-in person themselves: an API key, app, AI agent or support staff is refused. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/me",
    signed_in,
    params(PageQuery),
    responses(
        (status = 200, description = "One page of your orders.", body = Page<MyOrderSummaryResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `orders.own_session_required`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_my_orders(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<NoStore<Page<MyOrderSummaryResponse>>, Error> {
    let user = account(&principal)?;
    let page = PageRequest::try_from(query)?;
    Ok(NoStore(service.my_orders(&tenant, user, &page).await?.map(Into::into)))
}

/// Get one of your orders.
///
/// Only the signed-in person themselves.
#[endpoint(
    get,
    path = "/me/{id}",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The order.", body = Data<MyOrderResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `orders.own_session_required`.", body = Problem),
        (status = 404, description = "You have no such order; code `orders.order_not_found`.", body = Problem),
    )
)]
async fn get_my_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let mine = Mine::Account(account(&principal)?);
    let order = service.my_order(&tenant, &mine, id).await?;
    shown(&service, &tenant, order).await
}

/// Cancel one of your orders.
///
/// Until the shop starts to prepare it (`can_cancel`). What you paid is given back. Again: nothing more happens.
#[endpoint(
    post,
    path = "/me/{id}/cancel",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = CancelMyOrderRequest,
    responses(
        (status = 200, description = "The cancelled order.", body = Data<MyOrderResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `orders.own_session_required`.", body = Problem),
        (status = 404, description = "You have no such order; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "Too late: the shop already prepares it (`orders.wrong_status`, `orders.being_shipped`). Contact the shop.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn cancel_my_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<CancelMyOrderRequest>,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let right = Right::Account(account(&principal)?);
    let who = Who::buyer(Some(&principal));
    let (reason, note) = (&input.reason, input.note.as_deref());
    let order = service.cancel(&tenant, &who, right, id, reason, note).await?;
    shown(&service, &tenant, order).await
}

/// Pay one of your orders online.
///
/// Answers where to go: a page of a licensed payment partner, or a QR code. Never send card data here. Again while a payment is waiting: the same
/// payment.
#[endpoint(
    post,
    path = "/me/{id}/pay",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = PayMyOrderRequest,
    responses(
        (status = 200, description = "Where to pay.", body = Data<PaymentStartResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `orders.own_session_required`.", body = Problem),
        (status = 404, description = "You have no such order; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "This shop does not take payments that way (`orders.gateway_not_offered`), or nothing is due (`orders.wrong_status`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn pay_my_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<PayMyOrderRequest>,
) -> Result<NoStore<Data<PaymentStartResponse>>, Error> {
    let user = account(&principal)?;
    service.my_order(&tenant, &Mine::Account(user), id).await?;
    let (right, who) = (Right::Account(user), Who::buyer(Some(&principal)));
    let (gateway, back) = (input.gateway.as_deref(), input.return_url.as_deref());
    let (_, start) = service.start_payment(&tenant, &who, right, id, gateway, back).await?;
    Ok(NoStore(Data { data: start.into() }))
}

/// Ask to return goods of one of your orders.
///
/// For the reasons and until the moments in `return_windows`. The shop answers; the money is given back once the goods arrived.
#[endpoint(
    post,
    path = "/me/{id}/returns",
    signed_in,
    params(("id" = Uuid, Path, description = "Id of the order.")),
    request_body = RequestReturnRequest,
    responses(
        (status = 200, description = "The order with the return.", body = Data<MyOrderResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `orders.own_session_required`.", body = Problem),
        (status = 404, description = "You have no such order; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The order was not delivered yet (`orders.wrong_status`), it is too late for this reason (`orders.return_too_late`), the key asked for something else (`orders.return_key_reused`), or there are too many returns (`orders.too_many_returns`).", body = Problem),
        (status = 422, description = "A value is invalid, or more is returned than was delivered; see `errors`.", body = Problem),
    )
)]
async fn request_my_return(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RequestReturnRequest>,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let user = account(&principal)?;
    let (right, who) = (Right::Account(user), Who::buyer(Some(&principal)));
    service.ask_return(&tenant, &who, right, id, &input.into()).await?;
    let order = service.my_order(&tenant, &Mine::Account(user), id).await?;
    shown(&service, &tenant, order).await
}

/// Withdraw a return you asked for.
///
/// Until the shop has the goods. Again: nothing more happens.
#[endpoint(
    post,
    path = "/me/{id}/returns/{return_id}/withdraw",
    signed_in,
    params(
        ("id" = Uuid, Path, description = "Id of the order."),
        ("return_id" = Uuid, Path, description = "Id of the return."),
    ),
    responses(
        (status = 200, description = "The order.", body = Data<MyOrderResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `orders.own_session_required`.", body = Problem),
        (status = 404, description = "You have no such order (`orders.order_not_found`) or return (`orders.return_not_found`).", body = Problem),
        (status = 409, description = "The return is over; code `orders.return_closed`.", body = Problem),
    )
)]
async fn withdraw_my_return(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, return_id)): Path<(Uuid, Uuid)>,
) -> Result<NoStore<Data<MyOrderResponse>>, Error> {
    let user = account(&principal)?;
    let (right, who) = (Right::Account(user), Who::buyer(Some(&principal)));
    let to = return_status::WITHDRAWN;
    service.answer_return(&tenant, &who, right, id, return_id, to, None).await?;
    let order = service.my_order(&tenant, &Mine::Account(user), id).await?;
    shown(&service, &tenant, order).await
}
