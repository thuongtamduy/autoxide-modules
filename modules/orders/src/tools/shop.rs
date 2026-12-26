//! Tool của đơn (đọc, nhập, sửa), cách bán và các cách giao.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, VersionedInput, expected, natural, newest_first};
use crate::http::orders::{
    CorrectAddressRequest, CreateOrderRequest, HandDiscountRequest, LowerOrderPriceRequest,
    OrderHistoryResponse, OrderListQuery, UpdateOrderRequest,
};
use crate::http::settings::{
    CreateShippingMethodRequest, OrderSettingsResponse, OwnOrderSettings, ShippingMethodRequest,
    ShippingMethodResponse,
};
use crate::http::views::{OrderStateResponse, OrderSummaryResponse, staff_view};
use crate::permissions::{ORDERS_DISCOUNT, ORDERS_MANAGE, ORDERS_READ, ORDERS_WRITE};
use crate::service::{OrderService, Right, Who};

/// Which orders to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListOrdersInput {
    /// Only orders sold by exactly this unit of the organization tree.
    org_id: Option<Uuid>,
    /// `pending`, `confirmed`, `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    status: Option<String>,
    /// `unpaid`, `partially_paid`, `paid`, `partially_refunded` or `refunded`.
    payment_status: Option<String>,
    /// `waiting`, `in_transit`, `delivered`, `undelivered`, `partially_returned` or `returned`.
    delivery_status: Option<String>,
    customer_id: Option<Uuid>,
    /// Exactly this number, such as `DH261226-0042`.
    number: Option<String>,
    /// Placed at this moment or later.
    from: Option<Timestamp>,
    /// Placed before this moment.
    to: Option<Timestamp>,
    /// `true`: only orders whose buyer waits for money back.
    refund_waiting: Option<bool>,
    /// `true`: only orders whose goods are no longer held and not there.
    stock_short: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Whose history to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListOrderHistoryInput {
    /// Id of the order.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// What to correct; omitted: stays.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateOrderInput {
    /// Id of the order.
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    /// All of it, until the goods leave. The delivery fee stays as agreed.
    #[schema(inline)]
    address: Option<CorrectAddressRequest>,
    /// Only staff sees it; empty: none.
    staff_note: Option<String>,
}

/// What the buyer pays less.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LowerOrderPriceInput {
    /// Id of the order.
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    /// Taken off what the goods still cost.
    #[schema(inline)]
    discount: Option<HandDiscountRequest>,
    /// New delivery fee, tax included, not above the present one.
    shipping_fee_minor: Option<i64>,
}

/// Whose settings.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitInput {
    /// Id of the unit.
    org_id: Uuid,
}

/// How a unit sells: it replaces everything the unit set.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetOrderSettingsInput {
    /// Id of the unit.
    org_id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    own: OwnOrderSettings,
}

/// Which ways to deliver to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListShippingMethodsInput {
    /// Only those of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// The way to deliver as it should be; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateShippingMethodInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    method: ShippingMethodRequest,
}

// Đọc đơn là đọc dữ liệu cá nhân (`Risk::SensitiveData`): core không cho khai `read_only()` với quyền đó.
pub(super) fn orders(service: &Arc<OrderService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (update, lower, history) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_orders",
            "List orders, newest first. `status: pending` gives those waiting for the shop, `refund_waiting` those owed money.",
            move |tenant: TenantContext, principal: Principal, input: ListOrdersInput| {
                let service = list.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let query = OrderListQuery {
                        org_id: input.org_id,
                        status: input.status,
                        payment_status: input.payment_status,
                        delivery_status: input.delivery_status,
                        customer_id: input.customer_id,
                        number: input.number,
                        from: input.from,
                        to: input.to,
                        refund_waiting: input.refund_waiting,
                        stock_short: input.stock_short,
                    };
                    let filter = query.filter()?;
                    let page = service.list_orders(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<OrderSummaryResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(ORDERS_READ),
        Tool::new(
            "get_order",
            "Get an order with its lines, amounts, payments and returns.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let view = service.order_to_read(&tenant, &principal, input.id).await?;
                    staff_view(view)
                }
            },
        )
        .requires(ORDERS_READ),
        Tool::new(
            "create_order",
            "Enter an order for a buyer. Prices come from the price list. The same `key` again gives the same order, never a second one. \
             `discount` and `shipping_fee_minor` also need `orders.discount`.",
            move |tenant: TenantContext, principal: Principal, input: CreateOrderRequest| {
                let service = create.clone();
                async move {
                    let placed = service.enter_order(&tenant, &principal, &input.split()?).await?;
                    OrderStateResponse::new(&placed.order)
                }
            },
        )
        .requires(ORDERS_WRITE)
        .idempotent(),
        Tool::new(
            "update_order",
            "Correct who receives an order, or its internal note. Goods and prices cannot change.",
            move |tenant: TenantContext, principal: Principal, input: UpdateOrderInput| {
                let service = update.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_WRITE);
                    let UpdateOrderInput { id, address, staff_note, .. } = input;
                    let change = UpdateOrderRequest { address, staff_note }.into();
                    let order = service.correct(&tenant, &who, right, id, change, expected).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_WRITE)
        .idempotent(),
        Tool::new(
            "lower_order_price",
            "Lower what the buyer pays: a discount on the goods, or a lower delivery fee. Until the goods leave. The total never goes up.",
            move |tenant: TenantContext, principal: Principal, input: LowerOrderPriceInput| {
                let service = lower.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &ORDERS_DISCOUNT);
                    let LowerOrderPriceInput { id, discount, shipping_fee_minor, .. } = input;
                    let change = LowerOrderPriceRequest { discount, shipping_fee_minor }.into();
                    let order = service.lower(&tenant, &who, right, id, &change, expected).await?;
                    OrderStateResponse::new(&order)
                }
            },
        )
        .requires(ORDERS_DISCOUNT),
        Tool::new(
            "list_order_history",
            "List what happened to an order, newest first.",
            move |tenant: TenantContext, principal: Principal, input: ListOrderHistoryInput| {
                let service = history.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_history(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<OrderHistoryResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(ORDERS_READ),
    ]
}

pub(super) fn settings(service: &Arc<OrderService>) -> Vec<Tool> {
    let (get, set) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "get_order_settings",
            "Get how a unit sells: payment methods, how long buyers may pay and return, how tax is rounded.",
            move |tenant: TenantContext, principal: Principal, input: UnitInput| {
                let service = get.clone();
                async move {
                    let view = service.settings_of(&tenant, &principal, input.org_id).await?;
                    Ok::<OrderSettingsResponse, Error>(view.into())
                }
            },
        )
        .requires(ORDERS_READ),
        Tool::new(
            "set_order_settings",
            "Set how a unit sells. It replaces everything the unit set: read it first and send the rest unchanged.",
            move |tenant: TenantContext, principal: Principal, input: SetOrderSettingsInput| {
                let service = set.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let (org, own) = (input.org_id, input.own.into());
                    let view = service.save_settings(&tenant, &principal, org, own, expected);
                    Ok::<OrderSettingsResponse, Error>(view.await?.into())
                }
            },
        )
        .requires(ORDERS_MANAGE)
        .idempotent(),
    ]
}

pub(super) fn shipping_methods(service: &Arc<OrderService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (update, delete) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_shipping_methods",
            "List the ways to deliver with a fixed fee, in the order buyers see them.",
            move |tenant: TenantContext, principal: Principal, input: ListShippingMethodsInput| {
                let service = list.clone();
                async move {
                    let page = natural(input.limit, input.cursor)?;
                    let page = service.list_methods(&tenant, &principal, input.org_id, &page);
                    Ok::<Page<ShippingMethodResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(ORDERS_READ),
        Tool::new(
            "get_shipping_method",
            "Get a way to deliver.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let row = service.get_method(&tenant, &principal, input.id).await?;
                    Ok::<ShippingMethodResponse, Error>(row.into())
                }
            },
        )
        .requires(ORDERS_READ),
        Tool::new(
            "create_shipping_method",
            "Add a way to deliver with a fixed fee.",
            move |tenant: TenantContext, principal: Principal, input: CreateShippingMethodRequest| {
                let service = create.clone();
                async move {
                    let (org, method) = (input.org_id, input.method.into());
                    let row = service.create_method(&tenant, &principal, org, method).await?;
                    Ok::<ShippingMethodResponse, Error>(row.into())
                }
            },
        )
        .requires(ORDERS_MANAGE),
        Tool::new(
            "update_shipping_method",
            "Change a way to deliver; it replaces what is there. Orders already placed keep their fee.",
            move |tenant: TenantContext, principal: Principal, input: UpdateShippingMethodInput| {
                let service = update.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let (id, method) = (input.id, input.method.into());
                    let row = service.update_method(&tenant, &principal, id, method, expected);
                    Ok::<ShippingMethodResponse, Error>(row.await?.into())
                }
            },
        )
        .requires(ORDERS_MANAGE)
        .idempotent(),
        Tool::new(
            "delete_shipping_method",
            "Delete a way to deliver. Orders keep a copy of its name and fee.",
            move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                let service = delete.clone();
                async move {
                    let expected = expected(&input.version)?;
                    service.delete_method(&tenant, &principal, input.id, expected).await?;
                    Ok::<Deleted, Error>(Deleted::new(input.id))
                }
            },
        )
        .requires(ORDERS_MANAGE)
        .destructive(),
    ]
}
