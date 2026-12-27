//! Đơn cho nhân viên: danh sách, nhập đơn, sửa, giảm tiền, lịch sử.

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
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::buying::DeliverToRequest;
use super::views::{FullOrderResponse, OrderStateResponse, OrderSummaryResponse, staff_view};
use crate::amend::{Correction, Lowering, NewAddress};
use crate::buy::{Entered, asked};
use crate::entity::{History, delivery_status, payment_status, status};
use crate::permissions::{ORDERS_DISCOUNT, ORDERS_READ, ORDERS_WRITE};
use crate::purchase::{ByHand, Choices, HandDiscount};
use crate::read::OrderFilter;
use crate::service::{OrderService, Right, Who};
use crate::text;

pub(super) fn routes(service: Arc<OrderService>) -> Routes {
    routes![
        list_orders,
        create_order,
        get_order,
        update_order,
        lower_order_price,
        list_order_history
    ]
    .with_state(service)
}

/// Which orders to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct OrderListQuery {
    /// Only orders sold by exactly this unit of the organization tree.
    pub(crate) org_id: Option<Uuid>,
    /// `pending`, `confirmed`, `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    pub(crate) status: Option<String>,
    /// `unpaid`, `partially_paid`, `paid`, `partially_refunded` or `refunded`.
    pub(crate) payment_status: Option<String>,
    /// `waiting`, `in_transit`, `delivered`, `undelivered`, `partially_returned` or `returned`.
    pub(crate) delivery_status: Option<String>,
    pub(crate) customer_id: Option<Uuid>,
    /// Exactly this number.
    #[param(example = "DH261226-0042")]
    pub(crate) number: Option<String>,
    /// Placed at this moment or later.
    pub(crate) from: Option<Timestamp>,
    /// Placed before this moment.
    pub(crate) to: Option<Timestamp>,
    /// `true`: only orders whose buyer waits for money back.
    pub(crate) refund_waiting: Option<bool>,
    /// `true`: only orders whose goods are no longer held and not there.
    pub(crate) stock_short: Option<bool>,
}

impl OrderListQuery {
    pub(crate) fn filter(self) -> Result<OrderFilter, Error> {
        Ok(OrderFilter {
            org_id: self.org_id,
            status: text::filter("status", self.status, &status::ALL[1..])?,
            payment_status: text::filter(
                "payment_status",
                self.payment_status,
                payment_status::ALL,
            )?,
            delivery_status: text::filter(
                "delivery_status",
                self.delivery_status,
                delivery_status::ALL,
            )?,
            customer_id: self.customer_id,
            number: self.number,
            from: self.from,
            to: self.to,
            refund_waiting: self.refund_waiting.unwrap_or(false),
            stock_short: self.stock_short.unwrap_or(false),
        })
    }
}

/// How many of a variant.
#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OrderLineRequest {
    variant_id: Uuid,
    #[schema(minimum = 1, example = 2)]
    quantity: i64,
}

/// A discount given by hand: an amount or a share.
#[derive(Debug, Serialize, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandDiscountRequest {
    /// Tax included; more than the goods cost takes them to 0.
    #[schema(minimum = 1, example = 20000)]
    amount_minor: Option<i64>,
    /// Percent of the goods, at most two digits after the point: `10`, `7.5`.
    #[schema(example = "10")]
    percent: Option<String>,
    /// Shown to the buyer.
    #[schema(example = "Loyal customer")]
    label: String,
}

impl From<HandDiscountRequest> for HandDiscount {
    fn from(input: HandDiscountRequest) -> Self {
        let HandDiscountRequest { amount_minor, percent, label } = input;
        HandDiscount { amount_minor, percent, label }
    }
}

/// An order entered by staff: by phone, by chat, at the counter. Prices come from the price list, for the group of the customer.
#[derive(Debug, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateOrderRequest {
    /// Your own key of this order, 1 to 100 letters, digits, `-`, `_`, `.` and `:`. Sending the same again gives the same order, never a second one.
    #[schema(example = "phone-20261226-1")]
    key: String,
    /// Unit that sells; omitted: your only unit.
    org_id: Option<Uuid>,
    /// Omitted: a buyer without a profile.
    customer_id: Option<Uuid>,
    /// 1 to 100 lines, each variant once.
    #[schema(inline, min_items = 1, max_items = 100)]
    lines: Vec<OrderLineRequest>,
    /// Omitted: as in the profile of the customer; so for `email` and `phone`.
    name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    /// Needed when something has to be delivered.
    #[schema(inline)]
    address: Option<DeliverToRequest>,
    /// `id` of a delivery method of the shop. Not needed with `shipping_fee_minor`.
    shipping_method: Option<String>,
    /// Delivery fee set by hand, tax included; needs `orders.discount`.
    shipping_fee_minor: Option<i64>,
    /// `cod`, `bank_transfer` or the name of a payment gateway.
    #[schema(example = "cod")]
    payment_method: String,
    discount_codes: Option<Vec<String>>,
    /// Points of the customer to use for them. Requires `customers.points.redeem` at the unit of the customer; not for AI agents.
    // Vắng mặt thì không vào băm: lệnh gửi lại qua một lần nâng cấp vẫn là chính nó.
    #[serde(skip_serializing_if = "Option::is_none")]
    points: Option<i64>,
    /// Needs `orders.discount`.
    #[schema(inline)]
    discount: Option<HandDiscountRequest>,
    /// What the buyer said, at most 1000 characters. The buyer sees it.
    note: Option<String>,
    /// Only staff sees it.
    staff_note: Option<String>,
    /// `true`: you checked that the buyer is old enough for what they buy.
    confirm_age: Option<bool>,
    /// Language of the buyer, such as `vi`.
    #[validate(length(max = 35))]
    locale: Option<String>,
    /// The total the buyer agreed to. When it is another one by now, nothing is ordered.
    expected_total_minor: Option<i64>,
}

impl CreateOrderRequest {
    pub(crate) fn split(self) -> Result<Entered, Error> {
        Ok(Entered {
            asked: asked(&self)?,
            key: self.key,
            org_id: self.org_id,
            customer_id: self.customer_id,
            lines: self.lines.into_iter().map(|line| (line.variant_id, line.quantity)).collect(),
            by_hand: ByHand {
                discount: self.discount.map(Into::into),
                shipping_fee_minor: self.shipping_fee_minor,
            },
            staff_note: self.staff_note,
            expected_total_minor: self.expected_total_minor,
            choices: Choices {
                name: self.name,
                email: self.email,
                phone: self.phone,
                locale: self.locale,
                destination: self.address.map(Into::into),
                shipping: self.shipping_method,
                payment_method: Some(self.payment_method),
                codes: self.discount_codes.unwrap_or_default(),
                points: self.points,
                note: self.note,
                confirm_age: self.confirm_age.unwrap_or(false),
            },
        })
    }
}

/// Who receives the order, all of it.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CorrectAddressRequest {
    #[schema(example = "Ada Example")]
    recipient_name: String,
    /// Needed unless the buyer fetches the goods.
    #[schema(example = "+84912345678")]
    recipient_phone: Option<String>,
    /// Codes of the units in force today, from the `address` endpoints.
    #[schema(example = "01")]
    province_code: String,
    #[schema(example = "00004")]
    commune_code: String,
    /// House number and street, at most 300 characters.
    line: String,
}

/// What to correct; omitted: stays.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateOrderRequest {
    /// Until the goods leave. The delivery fee stays as agreed.
    #[schema(inline)]
    pub(crate) address: Option<CorrectAddressRequest>,
    /// At most 1000 characters; empty: none.
    pub(crate) staff_note: Option<String>,
}

impl From<UpdateOrderRequest> for Correction {
    fn from(input: UpdateOrderRequest) -> Self {
        let address = input.address.map(|to| NewAddress {
            recipient_name: to.recipient_name,
            recipient_phone: to.recipient_phone,
            province_code: to.province_code,
            commune_code: to.commune_code,
            line: to.line,
        });
        Correction { address, staff_note: input.staff_note }
    }
}

/// What the buyer pays less.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LowerOrderPriceRequest {
    /// Taken off what the goods still cost.
    #[schema(inline)]
    pub(crate) discount: Option<HandDiscountRequest>,
    /// New delivery fee, tax included, not above the present one.
    pub(crate) shipping_fee_minor: Option<i64>,
}

impl From<LowerOrderPriceRequest> for Lowering {
    fn from(input: LowerOrderPriceRequest) -> Self {
        Lowering {
            discount: input.discount.map(Into::into),
            shipping_fee_minor: input.shipping_fee_minor,
        }
    }
}

/// One thing that happened to an order. Entries are only ever added.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct OrderHistoryResponse {
    id: Uuid,
    /// `placed`, `confirmed`, `preparing`, `shipped`, `delivered`, `completed`, `cancelled`, `edited`, `stock_short`, `payment`, `refund`,
    /// `payment_reversed`, `return_requested`, `return_answered` or `return_received`.
    action: String,
    /// Status before; empty: the order was just placed.
    status_before: String,
    status_after: String,
    /// `user`, `api_key`, `agent`, `buyer`, `system`…
    created_by_kind: String,
    /// `null`: the system, a buyer without an account, or an account that is gone.
    created_by: Option<Uuid>,
    /// Reason and note.
    note: Option<String>,
    created_at: Timestamp,
}

impl From<History> for OrderHistoryResponse {
    fn from(row: History) -> Self {
        OrderHistoryResponse {
            id: row.id,
            action: row.action,
            status_before: row.status_before,
            status_after: row.status_after,
            created_by_kind: row.created_by_kind,
            created_by: row.created_by,
            note: row.note,
            created_at: row.created_at,
        }
    }
}

/// List orders.
///
/// Requires `orders.read`; its scope decides which units count. Newest first unless `order=asc`. Reading buyers is logged.
#[endpoint(
    get,
    path = "",
    permission = "orders.read",
    params(OrderListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of orders.", body = Page<OrderSummaryResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_orders(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<OrderListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<NoStore<Page<OrderSummaryResponse>>, Error> {
    principal.may_attempt(&ORDERS_READ)?;
    let page = PageRequest::try_from(page)?;
    let filter = query.filter()?;
    let page = service.list_orders(&tenant, &principal, &filter, &page).await?;
    Ok(NoStore(page.map(Into::into)))
}

/// Enter an order for a buyer.
///
/// Requires `orders.write` at the unit that sells, and `orders.discount` there for `discount` and `shipping_fee_minor`. The goods are held at once.
/// Sent again with the same `key`: the same order.
#[endpoint(
    post,
    path = "",
    permission = "orders.write",
    request_body = CreateOrderRequest,
    responses(
        (status = 200, description = "The order. For a repeated request: as it is now.", body = Data<OrderStateResponse>),
        (status = 403, description = "You may not give discounts, or the shop does not sell to this customer (`orders.not_accepted`).", body = Problem),
        (status = 409, description = "Nothing was ordered: a line cannot be bought (`orders.lines_not_sellable`), there is not enough stock (`orders.not_enough_stock`), the total is another one (`orders.total_changed`), the age is not confirmed (`orders.age_not_confirmed`), there is no way to deliver (`orders.no_shipping_method`), there are no discount codes (`orders.no_discount_codes`), the order is too large (`orders.too_many_goods`, `orders.amount_too_large`), the points cannot be used (`orders.no_points`, `customers.points_not_usable`, `customers.points_changed`), the key placed another order (`orders.checkout_key_reused`), or it was interrupted (`orders.checkout_interrupted`: send it again).", body = Problem),
        (status = 422, description = "A value is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn create_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateOrderRequest>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_WRITE)?;
    let placed = service.enter_order(&tenant, &principal, &input.split()?).await?;
    Ok(Data { data: OrderStateResponse::new(&placed.order)? })
}

/// Get an order.
///
/// Requires `orders.read` at the unit that sells. Reading the buyer is logged. `version` is what `If-Match` takes.
#[endpoint(
    get,
    path = "/{id}",
    permission = "orders.read",
    params(("id" = Uuid, Path, description = "Id of the order.")),
    responses(
        (status = 200, description = "The order.", body = Data<FullOrderResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
    )
)]
async fn get_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Data<FullOrderResponse>>, Error> {
    principal.may_attempt(&ORDERS_READ)?;
    let view = service.order_to_read(&tenant, &principal, id).await?;
    Ok(NoStore(Data { data: staff_view(view)? }))
}

/// Correct who receives an order, or its internal note.
///
/// Requires `orders.write` at the unit that sells and the `If-Match` header. The address can change until the goods leave; goods and prices cannot:
/// cancel the order and enter a new one.
#[endpoint(
    patch,
    path = "/{id}",
    permission = "orders.write",
    params(("id" = Uuid, Path, description = "Id of the order."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateOrderRequest,
    responses(
        (status = 200, description = "The order after the change.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The goods already left (`orders.wrong_status`, `orders.being_shipped`), the order is not delivered to an address (`orders.nothing_to_deliver`), or the new address is in another province, which the delivery fee was not worked out for (`orders.other_province`).", body = Problem),
        (status = 412, description = "The order changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_order(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateOrderRequest>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_WRITE)?;
    let expected = if_match.required()?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_WRITE));
    let order = service.correct(&tenant, &who, right, id, input.into(), expected).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// Lower what the buyer pays.
///
/// Requires `orders.discount` at the unit that sells and the `If-Match` header. Until the goods leave. The total can never go up: the buyer agreed
/// to it. Tax is worked out again.
#[endpoint(
    post,
    path = "/{id}/lower-price",
    permission = "orders.discount",
    params(("id" = Uuid, Path, description = "Id of the order."), ("If-Match" = String, Header, description = "The `version` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = LowerOrderPriceRequest,
    responses(
        (status = 200, description = "The order after the change.", body = Data<OrderStateResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 409, description = "The goods already left; code `orders.wrong_status` or `orders.being_shipped`.", body = Problem),
        (status = 412, description = "The order changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is missing or invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn lower_order_price(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<LowerOrderPriceRequest>,
) -> Result<Data<OrderStateResponse>, Error> {
    principal.may_attempt(&ORDERS_DISCOUNT)?;
    let expected = if_match.required()?;
    let (who, right) = (Who::staff(&principal), Right::Staff(&principal, &ORDERS_DISCOUNT));
    let order = service.lower(&tenant, &who, right, id, &input.into(), expected).await?;
    Ok(Data { data: OrderStateResponse::new(&order)? })
}

/// List what happened to an order.
///
/// Requires `orders.read` at the unit that sells. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/{id}/history",
    permission = "orders.read",
    params(("id" = Uuid, Path, description = "Id of the order."), PageQuery),
    responses(
        (status = 200, description = "One page of the history.", body = Page<OrderHistoryResponse>),
        (status = 404, description = "No order with this id; code `orders.order_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_order_history(
    State(service): State<Arc<OrderService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(page): Query<PageQuery>,
) -> Result<Page<OrderHistoryResponse>, Error> {
    principal.may_attempt(&ORDERS_READ)?;
    let page = PageRequest::try_from(page)?;
    Ok(service.list_history(&tenant, &principal, id, &page).await?.map(Into::into))
}
