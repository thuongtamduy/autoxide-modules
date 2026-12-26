//! Event module phát, ghi CÙNG transaction với thay đổi nó kể. Chỉ ID, số đơn, trạng thái, số tiền: tên, địa chỉ, email, số điện thoại, ghi chú không bao
//! giờ vào event, vì event đi vào nhật ký và webhook.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::entity::{Order, Payment, Return, ShippingMethod};

/// An order, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct OrderSnapshot {
    pub id: Uuid,
    /// The unit that sells.
    pub org_id: Uuid,
    pub number: String,
    /// `pending`, `confirmed`, `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    pub status: String,
    /// `unpaid`, `partially_paid`, `paid`, `partially_refunded` or `refunded`.
    pub payment_status: String,
    /// `waiting`, `in_transit`, `delivered`, `undelivered`, `partially_returned` or `returned`.
    pub delivery_status: String,
    pub customer_id: Option<Uuid>,
    /// Tax included, in the smallest unit of `currency`.
    pub total_minor: i64,
    pub tax_minor: i64,
    /// Whether the tax is final: it is an estimate until it arises.
    pub tax_final: bool,
    pub paid_minor: i64,
    pub refunded_minor: i64,
    pub returned_minor: i64,
    pub currency: String,
    /// When the buyer got the goods: the moment the tax arose. It can be days before the event.
    pub delivered_at: Option<Timestamp>,
    /// Why it was cancelled: a code.
    pub cancel_reason: Option<String>,
}

impl OrderSnapshot {
    pub(crate) fn of(row: &Order) -> Self {
        OrderSnapshot {
            id: row.id,
            org_id: row.org_id,
            number: row.number.clone().unwrap_or_default(),
            status: row.status.clone(),
            payment_status: row.payment_status.clone(),
            delivery_status: row.delivery_status.clone(),
            customer_id: row.customer_id,
            total_minor: row.total_minor,
            tax_minor: row.tax_minor,
            tax_final: row.tax_final,
            paid_minor: row.paid_minor,
            refunded_minor: row.refunded_minor,
            returned_minor: row.returned_minor,
            currency: row.currency.clone(),
            delivered_at: row.delivered_at,
            cancel_reason: row.cancel_reason.clone(),
        }
    }
}

/// Khai một event kể đơn trước và sau.
macro_rules! order_event {
    ($(#[$doc:meta])* $name:ident, $event:literal) => {
        $(#[$doc])*
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $name(pub Change<OrderSnapshot>);

        impl Event for $name {
            const NAME: &'static str = $event;
        }
    };
}

order_event!(
    /// Payload of `orders.order_placed`.
    OrderPlaced,
    "orders.order_placed"
);
order_event!(
    /// Payload of `orders.order_confirmed`.
    OrderConfirmed,
    "orders.order_confirmed"
);
order_event!(
    /// Payload of `orders.order_preparing`.
    OrderPreparing,
    "orders.order_preparing"
);
order_event!(
    /// Payload of `orders.order_shipped`.
    OrderShipped,
    "orders.order_shipped"
);
order_event!(
    /// Payload of `orders.order_delivered`.
    OrderDelivered,
    "orders.order_delivered"
);
order_event!(
    /// Payload of `orders.order_completed`.
    OrderCompleted,
    "orders.order_completed"
);
order_event!(
    /// Payload of `orders.order_cancelled`.
    OrderCancelled,
    "orders.order_cancelled"
);
order_event!(
    /// Payload of `orders.order_edited`: who receives it, a note, a discount, a fee or a deadline changed.
    OrderEdited,
    "orders.order_edited"
);
order_event!(
    /// Payload of `orders.stock_short`.
    StockShort,
    "orders.stock_short"
);

/// A payment or a refund, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct PaymentSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub order_id: Uuid,
    /// `payment`, `refund` or `reversal`: the payment or refund `payment_id` was a mistake and does not count.
    pub kind: String,
    /// `cod`, `bank_transfer` or the name of a payment gateway.
    pub method: String,
    /// `pending`, `succeeded`, `failed` or `cancelled`.
    pub status: String,
    /// Never negative; `kind` says which way the money went.
    pub amount_minor: i64,
    pub currency: String,
    /// For a refund: the payment it comes from, when known. For a reversal: what it takes back.
    pub payment_id: Option<Uuid>,
    /// For a refund: the return it is for.
    pub return_id: Option<Uuid>,
}

impl PaymentSnapshot {
    pub(crate) fn of(row: &Payment) -> Self {
        PaymentSnapshot {
            id: row.id,
            org_id: row.org_id,
            order_id: row.order_id,
            kind: row.kind.clone(),
            method: row.method.clone(),
            status: row.status.clone(),
            amount_minor: row.amount_minor,
            currency: row.currency.clone(),
            payment_id: row.payment_id,
            return_id: row.return_id,
        }
    }
}

/// Payload of `orders.payment_changed`: `before` is missing when it was just recorded.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PaymentChanged(pub Change<PaymentSnapshot>);

impl Event for PaymentChanged {
    const NAME: &'static str = "orders.payment_changed";
}

/// A return, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct ReturnSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub order_id: Uuid,
    /// `requested`, `approved`, `rejected`, `withdrawn` or `received`.
    pub status: String,
    pub reason: String,
    /// What the goods were sold for, tax included; an estimate until they are received.
    pub total_minor: i64,
}

impl ReturnSnapshot {
    pub(crate) fn of(row: &Return) -> Self {
        ReturnSnapshot {
            id: row.id,
            org_id: row.org_id,
            order_id: row.order_id,
            status: row.status.clone(),
            reason: row.reason.clone(),
            total_minor: row.total_minor,
        }
    }
}

/// Payload of `orders.return_changed`: `before` is missing when it was just asked for.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ReturnChanged(pub Change<ReturnSnapshot>);

impl Event for ReturnChanged {
    const NAME: &'static str = "orders.return_changed";
}

/// A delivery method, as events tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Schema)]
pub(crate) struct ShippingMethodSnapshot {
    pub id: Uuid,
    pub org_id: Uuid,
    pub fee_minor: i64,
    pub currency: String,
    pub free_from_minor: Option<i64>,
    pub active: bool,
}

impl ShippingMethodSnapshot {
    pub(crate) fn of(row: &ShippingMethod) -> Self {
        ShippingMethodSnapshot {
            id: row.id,
            org_id: row.org_id,
            fee_minor: row.fee_minor,
            currency: row.currency.clone(),
            free_from_minor: row.free_from_minor,
            active: row.active,
        }
    }
}

/// Payload of `orders.shipping_method_changed`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct ShippingMethodChanged(pub Change<ShippingMethodSnapshot>);

impl Event for ShippingMethodChanged {
    const NAME: &'static str = "orders.shipping_method_changed";
}

/// Payload of `orders.settings_changed`: what the unit now sets; `null`: as the unit above.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct SettingsChanged {
    pub org_id: Uuid,
    pub tax_method: Option<String>,
    pub cod: Option<bool>,
    pub bank_transfer: Option<bool>,
}

impl Event for SettingsChanged {
    const NAME: &'static str = "orders.settings_changed";
}

pub(crate) fn all() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<OrderPlaced>("An order was placed; its goods are held.").about_unit(),
        EventInfo::of::<OrderConfirmed>("The shop accepted an order.").about_unit(),
        EventInfo::of::<OrderPreparing>("The shop started to prepare an order.").about_unit(),
        EventInfo::of::<OrderShipped>(
            "An order was handed to the carrier; its goods left the warehouse.",
        )
        .about_unit(),
        EventInfo::of::<OrderDelivered>("The buyer has the goods; the tax of the order is final.")
            .about_unit(),
        EventInfo::of::<OrderCompleted>("An order was closed: delivered, paid, no open return.")
            .about_unit(),
        EventInfo::of::<OrderCancelled>(
            "An order was cancelled by its buyer, the shop or a deadline, or came back undelivered.",
        )
        .about_unit(),
        EventInfo::of::<OrderEdited>(
            "The receiver, the notes, a discount, the delivery fee or the deadline of an order changed.",
        )
        .about_unit(),
        EventInfo::of::<StockShort>(
            "The goods of an order are no longer held and there are not enough: someone has to decide.",
        )
        .about_unit(),
        EventInfo::of::<PaymentChanged>("A payment or a refund was recorded, or its result is known.")
            .about_unit(),
        EventInfo::of::<ReturnChanged>("A return was asked for, answered, withdrawn or received.")
            .about_unit(),
        EventInfo::of::<ShippingMethodChanged>("A delivery method was added, changed or deleted.")
            .about_unit(),
        EventInfo::of::<SettingsChanged>("How a unit sells was changed.").about_unit(),
    ]
}

pub(crate) fn order_subject(id: Uuid) -> Option<String> {
    Some(format!("orders.order:{id}"))
}
