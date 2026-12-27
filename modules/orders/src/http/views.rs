//! Đơn như API trả ra. Hai kiểu tách hẳn: của nhân viên và của người mua, để thêm một trường nội bộ không bao giờ tự lộ ra cho người mua.

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::{Date, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::version_string;
use crate::entity::{
    History, Line, Order, OrderDiscount, Part, Payment, ReturnLine, line_kind, payment_kind,
};
use crate::history::Action;
use crate::lifecycle::buyer_may_cancel;
use crate::read::OrderView;
use crate::returns::{self, ReturnView};
use crate::{balance, totals};

/// One thing sold at one tax rate: a line, or what a bundle contains.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderPartResponse {
    /// Name it to return it.
    id: Uuid,
    variant_id: Option<Uuid>,
    /// `physical`, `service` or `shipping`.
    kind: String,
    sku: String,
    #[schema(example = "Steel flask")]
    name: String,
    label: String,
    unit: String,
    quantity: i64,
    returned_quantity: i64,
    /// `8%`, `not_subject`, `not_declared`; empty: the goods have no tax category, so no tax was worked out.
    #[schema(example = "8%")]
    tax_rate: String,
    amount_minor: i64,
    discount_minor: i64,
    net_minor: i64,
    tax_minor: i64,
    total_minor: i64,
}

impl From<&Part> for OrderPartResponse {
    fn from(part: &Part) -> Self {
        OrderPartResponse {
            id: part.id,
            variant_id: part.variant_id,
            kind: part.kind.clone(),
            sku: part.sku.clone(),
            name: part.name.clone(),
            label: part.label.clone(),
            unit: part.unit.clone(),
            quantity: part.quantity,
            returned_quantity: part.returned_quantity,
            tax_rate: part.tax_rate.clone(),
            amount_minor: part.amount_minor,
            discount_minor: part.discount_minor,
            net_minor: part.net_minor,
            tax_minor: part.tax_minor,
            total_minor: part.total_minor,
        }
    }
}

/// What the buyer ordered, as it was when they ordered it. Amounts are for the whole line.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderLineResponse {
    id: Uuid,
    variant_id: Option<Uuid>,
    product_id: Option<Uuid>,
    /// `physical`, `service` or `bundle`.
    kind: String,
    sku: String,
    #[schema(example = "Steel flask")]
    name: String,
    /// The options, such as `Red / M`.
    label: String,
    unit: String,
    image_file_id: Option<Uuid>,
    quantity: i64,
    /// The price of one, as in the price list; see `price_includes_tax`.
    #[schema(example = 185000)]
    unit_price_minor: i64,
    price_includes_tax: bool,
    /// Before discounts, tax included.
    amount_minor: i64,
    discount_minor: i64,
    net_minor: i64,
    tax_minor: i64,
    /// `net_minor + tax_minor`, also `amount_minor - discount_minor`.
    total_minor: i64,
    /// One entry; for a bundle, one for each thing in it.
    parts: Vec<OrderPartResponse>,
}

fn lines(view: &OrderView) -> Vec<OrderLineResponse> {
    let goods = view.lines.iter().filter(|line| line.kind != line_kind::SHIPPING);
    goods.map(|line| line_response(line, &view.parts)).collect()
}

fn line_response(line: &Line, parts: &[Part]) -> OrderLineResponse {
    OrderLineResponse {
        id: line.id,
        variant_id: line.variant_id,
        product_id: line.product_id,
        kind: line.kind.clone(),
        sku: line.sku.clone(),
        name: line.name.clone(),
        label: line.label.clone(),
        unit: line.unit.clone(),
        image_file_id: line.image_file_id,
        quantity: line.quantity,
        unit_price_minor: line.unit_price_minor,
        price_includes_tax: line.price_includes_tax,
        amount_minor: line.amount_minor,
        discount_minor: line.discount_minor,
        net_minor: line.net_minor,
        tax_minor: line.tax_minor,
        total_minor: line.total_minor,
        parts: parts.iter().filter(|part| part.line_id == line.id).map(Into::into).collect(),
    }
}

/// The total of one tax rate.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderTaxRateResponse {
    /// `8%`, `not_subject`, `not_declared`; empty: goods without a tax category.
    #[schema(example = "8%")]
    pub rate: String,
    pub net_minor: i64,
    pub tax_minor: i64,
}

/// Cộng (mức, chưa thuế, thuế) theo mức, giữ thứ tự gặp đầu tiên.
pub(crate) fn by_rate(
    currency: autoxide_kernel::currency::Currency,
    rows: impl IntoIterator<Item = (String, i64, i64)>,
) -> Result<Vec<OrderTaxRateResponse>, Error> {
    let mut rates: Vec<OrderTaxRateResponse> = Vec::new();
    for (rate, net, tax) in rows {
        match rates.iter_mut().find(|one| one.rate == rate) {
            Some(one) => {
                one.net_minor = totals::add(currency, [one.net_minor, net])?;
                one.tax_minor = totals::add(currency, [one.tax_minor, tax])?;
            }
            None => rates.push(OrderTaxRateResponse { rate, net_minor: net, tax_minor: tax }),
        }
    }
    Ok(rates)
}

/// The amounts of an order, in the smallest unit of `currency`. `total_minor` is `goods_minor - discount_minor + shipping_minor`, and also
/// `net_minor + tax_minor`.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderAmountsResponse {
    #[schema(example = "VND")]
    currency: String,
    /// Goods before discounts, tax included.
    goods_minor: i64,
    discount_minor: i64,
    /// Delivery fee after its discounts, tax included.
    shipping_minor: i64,
    net_minor: i64,
    tax_minor: i64,
    /// What the buyer pays.
    #[schema(example = 555500)]
    total_minor: i64,
    /// `true`: tax as it arose when the buyer got the goods. `false`: an estimate with the rates of `taxed_on`; when a rate changes before the
    /// delivery, `net_minor` and `tax_minor` change and `total_minor` does not.
    tax_final: bool,
    /// The day, in Vietnam, whose tax rates were used.
    taxed_on: Date,
    /// `false`: some goods have no tax category in the catalog, so their tax is missing here.
    tax_known: bool,
    tax_rates: Vec<OrderTaxRateResponse>,
    paid_minor: i64,
    /// Given back, or on its way back.
    refunded_minor: i64,
    /// The part of `refunded_minor` the payment gateway was asked to give back and has not confirmed.
    refunding_minor: i64,
    /// What returned goods were sold for.
    returned_minor: i64,
    /// Still to pay.
    due_minor: i64,
    /// To give back to the buyer.
    refund_due_minor: i64,
}

fn amounts(view: &OrderView) -> Result<OrderAmountsResponse, Error> {
    let (order, currency) = (&view.order, balance::currency(&view.order)?);
    let balance = balance::of(order)?;
    let rows = view.parts.iter();
    let rows = rows.map(|part| (part.tax_rate.clone(), part.net_minor, part.tax_minor));
    Ok(OrderAmountsResponse {
        currency: order.currency.clone(),
        goods_minor: order.goods_minor,
        discount_minor: order.discount_minor,
        shipping_minor: order.shipping_minor,
        net_minor: order.net_minor,
        tax_minor: order.tax_minor,
        total_minor: order.total_minor,
        tax_final: order.tax_final,
        taxed_on: order.taxed_on,
        tax_known: view.parts.iter().all(|part| !part.tax_rate.is_empty()),
        tax_rates: by_rate(currency, rows)?,
        paid_minor: order.paid_minor,
        refunded_minor: order.refunded_minor,
        refunding_minor: order.refunding_minor,
        returned_minor: order.returned_minor,
        due_minor: balance.due,
        refund_due_minor: balance.refundable,
    })
}

/// A discount and what it took off.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderDiscountResponse {
    /// `manual` (given by staff), `offer` (a promotion) or `points` (of the loyalty programme).
    source: String,
    /// What the buyer typed. Only the buyer sees it: a cancelled order gives the code back, and then anyone who knows it can use it.
    code: Option<String>,
    /// A code was typed for it.
    with_code: bool,
    label: String,
    amount_minor: i64,
    /// `true`: it lowered the delivery fee and is already off `shipping_minor`. `false`: it is part of `discount_minor`.
    on_shipping: bool,
    /// How it was worked out when the order was placed.
    explanation: Option<String>,
    /// Points used, for `points`.
    points: Option<i64>,
}

impl From<&OrderDiscount> for OrderDiscountResponse {
    fn from(row: &OrderDiscount) -> Self {
        OrderDiscountResponse {
            source: row.source.clone(),
            code: row.code.clone(),
            with_code: row.code.is_some(),
            label: row.label.clone(),
            amount_minor: row.amount_minor,
            on_shipping: row.on_shipping,
            explanation: row.explanation.clone(),
            points: row.points,
        }
    }
}

/// Cho nhân viên: đọc được đơn không có nghĩa là được đọc mã, mà mã của đơn đã huỷ lại dùng được.
fn without_code(row: &OrderDiscount) -> OrderDiscountResponse {
    OrderDiscountResponse { code: None, ..row.into() }
}

/// Where an order is delivered.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderAddressResponse {
    #[schema(example = "Ada Example", extensions(("x-data-class" = json!("personal"))))]
    recipient_name: String,
    #[schema(example = "+84912345678", extensions(("x-data-class" = json!("personal"))))]
    recipient_phone: Option<String>,
    #[schema(example = "VN")]
    country: String,
    province_code: String,
    province_name: String,
    commune_code: Option<String>,
    commune_name: Option<String>,
    #[schema(example = "12 Trang Tien", extensions(("x-data-class" = json!("personal"))))]
    line: String,
}

fn address(order: &Order) -> Option<OrderAddressResponse> {
    Some(OrderAddressResponse {
        line: order.address_line.clone()?,
        recipient_name: order.recipient_name.clone().unwrap_or_default(),
        recipient_phone: order.recipient_phone.clone(),
        country: order.country.clone().unwrap_or_default(),
        province_code: order.province_code.clone().unwrap_or_default(),
        province_name: order.province_name.clone().unwrap_or_default(),
        commune_code: order.commune_code.clone(),
        commune_name: order.commune_name.clone(),
    })
}

/// Who bought.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderBuyerResponse {
    #[schema(example = "Ada Example", extensions(("x-data-class" = json!("personal"))))]
    name: String,
    #[schema(example = "ada@example.com", extensions(("x-data-class" = json!("personal"))))]
    email: Option<String>,
    #[schema(example = "+84912345678", extensions(("x-data-class" = json!("personal"))))]
    phone: Option<String>,
}

fn buyer(order: &Order) -> OrderBuyerResponse {
    OrderBuyerResponse {
        name: order.buyer_name.clone(),
        email: order.buyer_email.clone(),
        phone: order.buyer_phone.clone(),
    }
}

/// Money that came in or went back.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PaymentResponse {
    pub(crate) id: Uuid,
    /// `payment`, `refund` or `reversal`. A reversal takes back the payment or refund `payment_id`, which was recorded by mistake: that one stays in
    /// the list and does not count.
    kind: String,
    /// `cod` (cash), `bank_transfer` or the name of a payment gateway.
    #[schema(example = "bank_transfer")]
    method: String,
    /// `pending`, `succeeded`, `failed` or `cancelled`.
    status: String,
    /// Never negative; `kind` says which way it went.
    amount_minor: i64,
    currency: String,
    /// Number of the transaction at the bank or the payment partner.
    reference: Option<String>,
    /// For a refund: the payment and the return it belongs to. For a reversal: what it takes back.
    payment_id: Option<Uuid>,
    return_id: Option<Uuid>,
    /// Written by staff.
    note: Option<String>,
    created_at: Timestamp,
    settled_at: Option<Timestamp>,
}

impl From<&Payment> for PaymentResponse {
    fn from(row: &Payment) -> Self {
        PaymentResponse {
            id: row.id,
            kind: row.kind.clone(),
            method: row.method.clone(),
            status: row.status.clone(),
            amount_minor: row.amount_minor,
            currency: row.currency.clone(),
            reference: row.reference.clone(),
            payment_id: row.payment_id,
            return_id: row.return_id,
            note: row.note.clone(),
            created_at: row.created_at,
            settled_at: row.settled_at,
        }
    }
}

/// Money that came in or went back, as its buyer sees it.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct MyPaymentResponse {
    /// `payment` or `refund`.
    kind: String,
    method: String,
    /// `pending`, `succeeded`, `failed` or `cancelled`.
    status: String,
    amount_minor: i64,
    created_at: Timestamp,
    settled_at: Option<Timestamp>,
}

/// Goods of a return.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct ReturnLineResponse {
    id: Uuid,
    /// The part of the order.
    part_id: Uuid,
    quantity: i64,
    /// Whether they go back to stock; meaningful once the return is `received`.
    restock: bool,
    /// What they were sold for: exactly this share of the order. An estimate until the return is `received`.
    net_minor: i64,
    tax_minor: i64,
    total_minor: i64,
}

impl From<&ReturnLine> for ReturnLineResponse {
    fn from(line: &ReturnLine) -> Self {
        ReturnLineResponse {
            id: line.id,
            part_id: line.part_id,
            quantity: line.quantity,
            restock: line.restock,
            net_minor: line.net_minor,
            tax_minor: line.tax_minor,
            total_minor: line.total_minor,
        }
    }
}

/// Goods a buyer gives back.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct ReturnResponse {
    pub(crate) id: Uuid,
    order_id: Uuid,
    /// `requested`, `approved`, `rejected`, `withdrawn` or `received`.
    status: String,
    /// `wrong_information`, `not_as_described`, `damaged`, `defective`, `wrong_item`, `changed_mind` or `other`.
    reason: String,
    /// Written by whoever asked for it.
    note: Option<String>,
    /// What the shop answered.
    answer: Option<String>,
    /// `true`: the buyer asked; `false`: staff entered it.
    by_buyer: bool,
    /// What the goods were sold for, tax included.
    total_minor: i64,
    tax_minor: i64,
    lines: Vec<ReturnLineResponse>,
    created_at: Timestamp,
    received_at: Option<Timestamp>,
}

impl From<&ReturnView> for ReturnResponse {
    fn from(view: &ReturnView) -> Self {
        let row = &view.row;
        ReturnResponse {
            id: row.id,
            order_id: row.order_id,
            status: row.status.clone(),
            reason: row.reason.clone(),
            note: row.note.clone(),
            answer: row.answer.clone(),
            by_buyer: row.by_buyer,
            total_minor: row.total_minor,
            tax_minor: row.tax_minor,
            lines: view.lines.iter().map(Into::into).collect(),
            created_at: row.created_at,
            received_at: row.received_at,
        }
    }
}

/// An order in a list.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderSummaryResponse {
    id: Uuid,
    #[schema(example = "DH261226-0042")]
    number: String,
    /// The unit that sells.
    org_id: Uuid,
    /// `pending`, `confirmed`, `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    status: String,
    /// `unpaid`, `partially_paid`, `paid`, `partially_refunded` or `refunded`.
    payment_status: String,
    /// `waiting`, `in_transit`, `delivered`, `undelivered`, `partially_returned` or `returned`.
    delivery_status: String,
    customer_id: Option<Uuid>,
    #[schema(example = "Ada Example", extensions(("x-data-class" = json!("personal"))))]
    buyer_name: String,
    #[schema(example = "+84912345678", extensions(("x-data-class" = json!("personal"))))]
    buyer_phone: Option<String>,
    total_minor: i64,
    currency: String,
    payment_method: String,
    /// The goods are no longer held and there are not enough: hold them again or cancel.
    stock_short: bool,
    /// Money waits to be given back since this moment.
    refund_since: Option<Timestamp>,
    placed_at: Option<Timestamp>,
    /// Version of the order, for `If-Match`.
    version: String,
}

impl From<Order> for OrderSummaryResponse {
    fn from(order: Order) -> Self {
        OrderSummaryResponse {
            id: order.id,
            number: order.number.unwrap_or_default(),
            org_id: order.org_id,
            status: order.status,
            payment_status: order.payment_status,
            delivery_status: order.delivery_status,
            customer_id: order.customer_id,
            buyer_name: order.buyer_name,
            buyer_phone: order.buyer_phone,
            total_minor: order.total_minor,
            currency: order.currency,
            payment_method: order.payment_method,
            stock_short: order.stock == crate::entity::stock::SHORT,
            refund_since: order.refund_since,
            placed_at: order.placed_at,
            version: version_string(order.updated_at),
        }
    }
}

/// Where an order stands after a change. No personal data: `GET /orders/{id}` has everything.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct OrderStateResponse {
    pub(crate) id: Uuid,
    #[schema(example = "DH261226-0042")]
    number: String,
    /// `pending`, `confirmed`, `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    status: String,
    /// `unpaid`, `partially_paid`, `paid`, `partially_refunded` or `refunded`.
    payment_status: String,
    /// `waiting`, `in_transit`, `delivered`, `undelivered`, `partially_returned` or `returned`.
    delivery_status: String,
    /// See `GET /orders/{id}`.
    stock: String,
    currency: String,
    total_minor: i64,
    /// Still to pay.
    due_minor: i64,
    /// To give back to the buyer.
    refund_due_minor: i64,
    /// Unless it is paid (or, for cash on delivery, accepted) by then, the order cancels itself.
    expires_at: Option<Timestamp>,
    /// Version of the order: send it as `If-Match`.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl OrderStateResponse {
    pub(crate) fn new(order: &Order) -> Result<Self, Error> {
        let balance = balance::of(order)?;
        Ok(OrderStateResponse {
            id: order.id,
            number: order.number.clone().unwrap_or_default(),
            status: order.status.clone(),
            payment_status: order.payment_status.clone(),
            delivery_status: order.delivery_status.clone(),
            stock: order.stock.clone(),
            currency: order.currency.clone(),
            total_minor: order.total_minor,
            due_minor: balance.due,
            refund_due_minor: balance.refundable,
            expires_at: order.expires_at,
            version: version_string(order.updated_at),
        })
    }
}

/// An order with everything in it.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct FullOrderResponse {
    pub(crate) id: Uuid,
    #[schema(example = "DH261226-0042")]
    number: String,
    /// The unit that sells.
    org_id: Uuid,
    /// `pending` (waits for the shop), `confirmed` (accepted), `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    status: String,
    /// `unpaid`, `partially_paid`, `paid`, `partially_refunded` or `refunded`.
    payment_status: String,
    /// `waiting`, `in_transit`, `delivered`, `undelivered`, `partially_returned` or `returned`.
    delivery_status: String,
    /// What happens with the goods in the warehouse: `none` (nothing needs stock), `held`, `short` (not enough, someone has to decide), `released`,
    /// `committed` (left), `taken_back`, or a `to_…` state for the moment a change takes.
    stock: String,
    /// `website` or `staff`.
    channel: String,
    customer_id: Option<Uuid>,
    /// The account that ordered.
    user_id: Option<Uuid>,
    buyer: OrderBuyerResponse,
    /// `null`: fetched at the shop, or nothing to deliver. With `pickup`: where the buyer lives, for goods the law asks it for.
    address: Option<OrderAddressResponse>,
    /// Written by the buyer.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    note: Option<String>,
    /// Only staff sees it.
    staff_note: Option<String>,
    lines: Vec<OrderLineResponse>,
    /// The delivery fee as a part of its own; `null`: none.
    shipping: Option<OrderPartResponse>,
    shipping_method: String,
    pickup: bool,
    discounts: Vec<OrderDiscountResponse>,
    amounts: OrderAmountsResponse,
    payment_method: String,
    payments: Vec<PaymentResponse>,
    returns: Vec<ReturnResponse>,
    carrier: Option<String>,
    tracking_code: Option<String>,
    /// The buyer confirmed to be at least this old.
    confirmed_age: Option<i32>,
    /// `true`: it may not be paid in cash, as alcohol sold online.
    no_cash: bool,
    /// Unless it is paid (or, for cash on delivery, accepted) by then, the order cancels itself.
    expires_at: Option<Timestamp>,
    cancel_reason: Option<String>,
    /// The law wants the money that waits to be given back by this moment.
    refund_by: Option<Timestamp>,
    /// The buyer was told, before they ordered, to get the goods between these days (in Vietnam). `null`: nothing was said.
    promised_from: Option<Date>,
    promised_by: Option<Date>,
    placed_at: Option<Timestamp>,
    confirmed_at: Option<Timestamp>,
    shipped_at: Option<Timestamp>,
    /// When the buyer got the goods: the day whose tax rates count.
    delivered_at: Option<Timestamp>,
    /// When that was recorded; the time to return goods runs from here.
    delivery_recorded_at: Option<Timestamp>,
    completed_at: Option<Timestamp>,
    cancelled_at: Option<Timestamp>,
    updated_at: Timestamp,
    /// Version of the order: send it as `If-Match`. It does not count `stock`, which the server changes by itself.
    #[schema(example = "1796112000000000")]
    version: String,
}

pub(crate) fn staff_view(view: OrderView) -> Result<FullOrderResponse, Error> {
    let (amounts, refund_by) = (amounts(&view)?, view.refund_by());
    let lines = lines(&view);
    let order = view.order;
    let shipping = view.parts.iter().find(|part| part.kind == line_kind::SHIPPING);
    Ok(FullOrderResponse {
        buyer: buyer(&order),
        address: address(&order),
        id: order.id,
        number: order.number.unwrap_or_default(),
        org_id: order.org_id,
        status: order.status,
        payment_status: order.payment_status,
        delivery_status: order.delivery_status,
        stock: order.stock,
        channel: order.channel,
        customer_id: order.customer_id,
        user_id: order.user_id,
        note: order.note,
        staff_note: order.staff_note,
        lines,
        shipping: shipping.map(Into::into),
        shipping_method: order.shipping_method,
        pickup: order.pickup,
        discounts: view.discounts.iter().map(without_code).collect(),
        amounts,
        payment_method: order.payment_method,
        payments: view.payments.iter().map(Into::into).collect(),
        returns: view.returns.iter().map(Into::into).collect(),
        carrier: order.carrier,
        tracking_code: order.tracking_code,
        confirmed_age: order.confirmed_age,
        no_cash: order.no_cash,
        expires_at: order.expires_at,
        cancel_reason: order.cancel_reason,
        refund_by,
        promised_from: order.promised_from,
        promised_by: order.promised_by,
        placed_at: order.placed_at,
        confirmed_at: order.confirmed_at,
        shipped_at: order.shipped_at,
        delivered_at: order.delivered_at,
        delivery_recorded_at: order.delivery_recorded_at,
        completed_at: order.completed_at,
        cancelled_at: order.cancelled_at,
        updated_at: order.updated_at,
        version: version_string(order.updated_at),
    })
}

/// A step of an order, as its buyer sees it.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct MyOrderStepResponse {
    /// `placed`, `confirmed`, `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    action: String,
    at: Timestamp,
}

/// Until when the buyer may ask to return goods for a reason.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct ReturnWindowResponse {
    /// The `reason` to send.
    reason: String,
    until: Timestamp,
}

/// Your order.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct MyOrderResponse {
    pub(crate) id: Uuid,
    #[schema(example = "DH261226-0042")]
    number: String,
    /// `pending` (received; the shop has not accepted it yet), `confirmed` (accepted), `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    status: String,
    /// `unpaid`, `partially_paid`, `paid`, `partially_refunded` or `refunded`.
    payment_status: String,
    /// `waiting`, `in_transit`, `delivered`, `undelivered`, `partially_returned` or `returned`.
    delivery_status: String,
    buyer: OrderBuyerResponse,
    /// `null`: you fetch it at the shop, or there is nothing to deliver.
    address: Option<OrderAddressResponse>,
    /// What you wrote.
    note: Option<String>,
    lines: Vec<OrderLineResponse>,
    shipping_method: String,
    pickup: bool,
    discounts: Vec<OrderDiscountResponse>,
    amounts: OrderAmountsResponse,
    payment_method: String,
    /// How to pay by bank transfer; only while money is due that way. Write the number of the order in the transfer.
    bank_instructions: Option<String>,
    payments: Vec<MyPaymentResponse>,
    returns: Vec<ReturnResponse>,
    carrier: Option<String>,
    tracking_code: Option<String>,
    /// Unless it is paid (or, for cash on delivery, accepted) by then, the order cancels itself.
    expires_at: Option<Timestamp>,
    cancel_reason: Option<String>,
    /// The shop has to give your money back by this moment.
    refund_by: Option<Timestamp>,
    steps: Vec<MyOrderStepResponse>,
    /// You get the goods between these days (in Vietnam). `null`: nothing was said.
    promised_from: Option<Date>,
    promised_by: Option<Date>,
    placed_at: Option<Timestamp>,
    /// Whether you can cancel it now.
    can_cancel: bool,
    /// For which reasons you can ask to return goods now, and until when. Empty: not (any more).
    return_windows: Vec<ReturnWindowResponse>,
}

pub(crate) fn my_view(view: OrderView, steps: Vec<History>) -> Result<MyOrderResponse, Error> {
    let (amounts, refund_by) = (amounts(&view)?, view.refund_by());
    let lines = lines(&view);
    let now = Timestamp::now();
    let windows = returns::reason::ALL.iter().filter_map(|reason| {
        let until = returns::deadline(&view.order, &view.shop, reason)?;
        (until > now).then(|| ReturnWindowResponse { reason: (*reason).to_owned(), until })
    });
    let return_windows = windows.collect();
    let order = view.order;
    let delivered_at = order.delivered_at;
    let transfer = order.payment_method == crate::entity::method::BANK_TRANSFER
        && order.status != crate::entity::status::CANCELLED
        && balance::of(&order)?.due > 0;
    // Dòng ghi nhầm và bút toán đảo của nó là việc nội bộ của cửa hàng: người mua chỉ thấy tiền thật.
    let undone: Vec<Uuid> = view
        .payments
        .iter()
        .filter(|row| row.kind == payment_kind::REVERSAL)
        .flat_map(|row| [Some(row.id), row.payment_id])
        .flatten()
        .collect();
    let shown = |row: &&Payment| {
        !undone.contains(&row.id) && (row.kind == payment_kind::PAYMENT || row.status != "failed")
    };
    let payments = view.payments.iter().filter(shown).map(|row| MyPaymentResponse {
        kind: row.kind.clone(),
        method: row.method.clone(),
        status: row.status.clone(),
        amount_minor: row.amount_minor,
        created_at: row.created_at,
        settled_at: row.settled_at,
    });
    Ok(MyOrderResponse {
        can_cancel: buyer_may_cancel(&order),
        buyer: buyer(&order),
        address: address(&order),
        id: order.id,
        number: order.number.unwrap_or_default(),
        status: order.status,
        payment_status: order.payment_status,
        delivery_status: order.delivery_status,
        note: order.note,
        lines,
        shipping_method: order.shipping_method,
        pickup: order.pickup,
        discounts: view.discounts.iter().map(Into::into).collect(),
        amounts,
        payment_method: order.payment_method,
        bank_instructions: view.shop.bank_instructions.filter(|_| transfer),
        payments: payments.collect(),
        returns: view.returns.iter().map(Into::into).collect(),
        carrier: order.carrier,
        tracking_code: order.tracking_code,
        expires_at: order.expires_at,
        cancel_reason: order.cancel_reason,
        refund_by,
        steps: steps
            .into_iter()
            .map(|step| {
                // Lịch sử giữ lúc GHI; người mua thì cần lúc họ nhận hàng.
                let received = delivered_at.filter(|_| step.action == Action::Delivered.as_str());
                MyOrderStepResponse { at: received.unwrap_or(step.created_at), action: step.action }
            })
            .collect(),
        promised_from: order.promised_from,
        promised_by: order.promised_by,
        placed_at: order.placed_at,
        return_windows,
    })
}

/// One of your orders in a list.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct MyOrderSummaryResponse {
    id: Uuid,
    #[schema(example = "DH261226-0042")]
    number: String,
    status: String,
    payment_status: String,
    delivery_status: String,
    total_minor: i64,
    currency: String,
    placed_at: Option<Timestamp>,
}

impl From<Order> for MyOrderSummaryResponse {
    fn from(order: Order) -> Self {
        MyOrderSummaryResponse {
            id: order.id,
            number: order.number.unwrap_or_default(),
            status: order.status,
            payment_status: order.payment_status,
            delivery_status: order.delivery_status,
            total_minor: order.total_minor,
            currency: order.currency,
            placed_at: order.placed_at,
        }
    }
}
