//! Trả hàng, phía cửa hàng: danh sách, nhập hộ, duyệt, từ chối, nhận hàng về. Địa chỉ ở dưới `/returns`, kèm ID đơn khi tạo.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::own::{RequestReturnRequest, ReturnLineRequest};
use super::views::ReturnResponse;
use crate::entity::return_status;
use crate::permissions::{ORDERS_READ, ORDERS_RETURNS_MANAGE};
use crate::returns::{Arrived, ReturnFilter, Wanted};
use crate::service::{OrderService, Right, Who};
use crate::text;

pub(super) fn routes(service: Arc<OrderService>) -> Routes {
    routes![list_returns, create_return, get_return, approve_return, reject_return, receive_return]
        .with_state(service)
}

/// Which returns to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ReturnListQuery {
    /// Only returns of this order.
    pub(crate) order_id: Option<Uuid>,
    /// Only returns to exactly this unit of the organization tree.
    pub(crate) org_id: Option<Uuid>,
    /// `requested`, `approved`, `rejected`, `withdrawn` or `received`.
    pub(crate) status: Option<String>,
}

impl ReturnListQuery {
    pub(crate) fn filter(self) -> Result<ReturnFilter, Error> {
        let status = text::filter("status", self.status, return_status::ALL)?;
        Ok(ReturnFilter { order_id: self.order_id, org_id: self.org_id, status })
    }
}

/// Goods a buyer gives back, entered by staff.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateReturnRequest {
    pub(crate) order_id: Uuid,
    /// Your own key of this return, 1 to 100 letters, digits, `-`, `_`, `.` and `:`: the same again enters nothing more.
    #[schema(example = "counter-1")]
    pub(crate) key: String,
    /// `wrong_information`, `not_as_described`, `damaged`, `defective`, `wrong_item`, `changed_mind` or `other`. Staff is not bound to the time a
    /// buyer has.
    #[schema(example = "defective")]
    pub(crate) reason: String,
    /// At most 1000 characters. The buyer sees it.
    pub(crate) note: Option<String>,
    /// 1 to 200 lines.
    #[schema(inline, min_items = 1, max_items = 200)]
    pub(crate) lines: Vec<ReturnLineRequest>,
}

impl CreateReturnRequest {
    pub(crate) fn split(self) -> (Uuid, Wanted) {
        let CreateReturnRequest { order_id, key, reason, note, lines } = self;
        (order_id, RequestReturnRequest::new(key, reason, note, lines).into())
    }
}

/// What the shop answers.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApproveReturnRequest {
    /// Where to send the goods, for example; at most 1000 characters. The buyer sees it.
    pub(crate) answer: Option<String>,
}

/// Why the shop refuses.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RejectReturnRequest {
    /// At most 1000 characters. The buyer sees it.
    pub(crate) answer: String,
}

/// How many of a line arrived.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArrivedLineRequest {
    /// `lines[].id` of the return.
    pub(crate) id: Uuid,
    /// 0: nothing of this line came.
    #[schema(minimum = 0)]
    pub(crate) quantity: i64,
    /// `false`: broken, it does not go back on sale. Default `true`.
    pub(crate) restock: Option<bool>,
}

/// The goods that arrived.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiveReturnRequest {
    /// Only the lines that differ; the others arrived in full and can be sold again.
    #[schema(inline)]
    pub(crate) lines: Option<Vec<ArrivedLineRequest>>,
    /// `true`: also give the delivery fee back, once per order. The law asks for it when the goods were not as promised. Default `false`.
    pub(crate) refund_shipping: Option<bool>,
}

impl From<ReceiveReturnRequest> for Arrived {
    fn from(input: ReceiveReturnRequest) -> Self {
        let lines = input.lines.unwrap_or_default().into_iter();
        Arrived {
            lines: lines
                .map(|line| (line.id, line.quantity, line.restock.unwrap_or(true)))
                .collect(),
            refund_shipping: input.refund_shipping.unwrap_or(false),
        }
    }
}

/// List returns.
///
/// Requires `orders.read`; its scope decides which units count. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/returns",
    permission = "orders.read",
    params(ReturnListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of returns.", body = Page<ReturnResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_returns(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ReturnListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<NoStore<Page<ReturnResponse>>, Error> {
    principal.may_attempt(&ORDERS_READ)?;
    let page = PageRequest::try_from(page)?;
    let filter = query.filter()?;
    let page = service.list_returns(&tenant, &principal, &filter, &page).await?;
    Ok(NoStore(page.map(|view| (&view).into())))
}

/// Enter a return for a buyer.
///
/// Requires `orders.returns.manage` at the unit that sold. For a delivered order. Then receive the goods; there is no need to approve it first.
#[endpoint(
    post,
    path = "/returns",
    permission = "orders.returns.manage",
    request_body = CreateReturnRequest,
    responses(
        (status = 200, description = "The return.", body = Data<ReturnResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The order was not delivered (`orders.wrong_status`), the key asked for something else (`orders.return_key_reused`), or there are too many returns (`orders.too_many_returns`).", body = Problem),
        (status = 422, description = "A value is invalid, or more is returned than was delivered; see `errors`.", body = Problem),
    )
)]
async fn create_return(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateReturnRequest>,
) -> Result<NoStore<Data<ReturnResponse>>, Error> {
    principal.may_attempt(&ORDERS_RETURNS_MANAGE)?;
    let (order, wanted) = input.split();
    let who = Who::staff(&principal);
    let right = Right::Staff(&principal, &ORDERS_RETURNS_MANAGE);
    let view = service.ask_return(&tenant, &who, right, order, &wanted).await?;
    Ok(NoStore(Data { data: (&view).into() }))
}

/// Get a return.
///
/// Requires `orders.read` at the unit that sold.
#[endpoint(
    get,
    path = "/returns/{id}",
    permission = "orders.read",
    params(("id" = Uuid, Path, description = "Id of the return.")),
    responses(
        (status = 200, description = "The return.", body = Data<ReturnResponse>),
        (status = 404, description = "No return with this id; code `orders.return_not_found`.", body = Problem),
    )
)]
async fn get_return(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Data<ReturnResponse>>, Error> {
    principal.may_attempt(&ORDERS_READ)?;
    let view = service.return_to_read(&tenant, &principal, id).await?;
    Ok(NoStore(Data { data: (&view).into() }))
}

/// Approve a return.
///
/// Requires `orders.returns.manage` at the unit that sold. The buyer sends the goods back; money is owed once they are received. Again: nothing more
/// happens.
#[endpoint(
    post,
    path = "/returns/{id}/approve",
    permission = "orders.returns.manage",
    params(("id" = Uuid, Path, description = "Id of the return.")),
    request_body = ApproveReturnRequest,
    responses(
        (status = 200, description = "The return.", body = Data<ReturnResponse>),
        (status = 404, description = "No return with this id; code `orders.return_not_found`.", body = Problem),
        (status = 409, description = "The return is over; code `orders.return_closed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn approve_return(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ApproveReturnRequest>,
) -> Result<NoStore<Data<ReturnResponse>>, Error> {
    principal.may_attempt(&ORDERS_RETURNS_MANAGE)?;
    let who = Who::staff(&principal);
    let right = Right::Staff(&principal, &ORDERS_RETURNS_MANAGE);
    let (to, answer) = (return_status::APPROVED, input.answer.as_deref());
    let order = service.order_of_return(&tenant, &principal, id).await?;
    let view = service.answer_return(&tenant, &who, right, order, id, to, answer).await?;
    Ok(NoStore(Data { data: (&view).into() }))
}

/// Refuse a return.
///
/// Requires `orders.returns.manage` at the unit that sold. The buyer sees the answer. Goods that are not as promised have to be taken back by law.
#[endpoint(
    post,
    path = "/returns/{id}/reject",
    permission = "orders.returns.manage",
    params(("id" = Uuid, Path, description = "Id of the return.")),
    request_body = RejectReturnRequest,
    responses(
        (status = 200, description = "The return.", body = Data<ReturnResponse>),
        (status = 404, description = "No return with this id; code `orders.return_not_found`.", body = Problem),
        (status = 409, description = "The return is over; code `orders.return_closed`.", body = Problem),
        (status = 422, description = "A value is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn reject_return(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<RejectReturnRequest>,
) -> Result<NoStore<Data<ReturnResponse>>, Error> {
    principal.may_attempt(&ORDERS_RETURNS_MANAGE)?;
    let who = Who::staff(&principal);
    let right = Right::Staff(&principal, &ORDERS_RETURNS_MANAGE);
    let (to, answer) = (return_status::REJECTED, Some(input.answer.as_str()));
    let order = service.order_of_return(&tenant, &principal, id).await?;
    let view = service.answer_return(&tenant, &who, right, order, id, to, answer).await?;
    Ok(NoStore(Data { data: (&view).into() }))
}

/// Record that returned goods arrived.
///
/// Requires `orders.returns.manage` at the unit that sold. What can be sold again goes back to stock, and what the goods were sold for is owed to the
/// buyer (`refund_due_minor` of the order). Again: nothing more happens.
#[endpoint(
    post,
    path = "/returns/{id}/receive",
    permission = "orders.returns.manage",
    params(("id" = Uuid, Path, description = "Id of the return.")),
    request_body = ReceiveReturnRequest,
    responses(
        (status = 200, description = "The return.", body = Data<ReturnResponse>),
        (status = 404, description = "No return with this id; code `orders.return_not_found`.", body = Problem),
        (status = 409, description = "The return is over; code `orders.return_closed`.", body = Problem),
        (status = 422, description = "A value is invalid, or nothing arrived; see `errors`.", body = Problem),
    )
)]
async fn receive_return(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<ReceiveReturnRequest>,
) -> Result<NoStore<Data<ReturnResponse>>, Error> {
    principal.may_attempt(&ORDERS_RETURNS_MANAGE)?;
    let who = Who::staff(&principal);
    let right = Right::Staff(&principal, &ORDERS_RETURNS_MANAGE);
    let order = service.order_of_return(&tenant, &principal, id).await?;
    let view = service.receive_return(&tenant, &who, right, order, id, &input.into()).await?;
    Ok(NoStore(Data { data: (&view).into() }))
}
