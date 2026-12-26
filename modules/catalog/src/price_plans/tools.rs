//! Tool MCP của giá nâng cao: mỗi lần một biến thể (đầu vào của tool không lồng kiểu khác được). Đổi hàng loạt dùng REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_money::RoundingMode;
use serde::Deserialize;
use uuid::Uuid;

use super::changes::{NewPrice, NewPrices, PriceService};
use super::dto::{
    PriceChangeResponse, PriceHistoryResponse, PriceListResponse, PricePlanResponse, PriceRounding,
    UnitPricesResponse,
};
use super::lists::{PriceFilter, PriceListChanges};
use crate::permissions::{CATALOG_PRICES_WRITE, CATALOG_READ};
use crate::tools::expected;
use crate::tools_manage::{PageOnlyInput, delete_tool};

/// A price for one variant.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanPriceInput {
    variant_id: Uuid,
    /// The new price in the smallest unit of the currency you sell in: 690,000 VND is `690000`. Send this or `change_percent`.
    amount_minor: Option<i64>,
    /// A percentage to add to the lasting price that applies there now: `-10` takes 10% off. At most two decimals.
    change_percent: Option<String>,
    /// With `change_percent`: the new price is a multiple of this (`1000`: whole thousands of dong). Omitted: 1.
    round_to_minor: Option<i64>,
    /// With `change_percent`: `nearest` (the default), `down` or `up`.
    #[schema(inline)]
    round_mode: Option<PriceRounding>,
    /// Whether the price includes tax. `false` only with `price_list_id`: a wholesale price without tax. Omitted: as the lasting price that
    /// applies there now (`true` when there is none).
    tax_included: Option<bool>,
    /// Store or branch where it applies, with the units below. Omitted: the unit of the product.
    org_id: Option<Uuid>,
    /// Only for buyers of this price list.
    price_list_id: Option<Uuid>,
    /// RFC 3339, later than now. Omitted: now.
    starts_at: Option<Timestamp>,
    /// RFC 3339. Makes a temporary price that ends then. Omitted: no end.
    ends_at: Option<Timestamp>,
}

/// Which price plans to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListPricePlansInput {
    variant_id: Option<Uuid>,
    /// Only prices set for exactly this unit.
    org_id: Option<Uuid>,
    price_list_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// The price plan to stop.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StopPricePlanInput {
    /// Its id.
    id: Uuid,
}

/// Where a product is sold.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitPricesInput {
    product_id: Uuid,
    /// The unit that sells.
    org_id: Uuid,
    /// A price list the buyer may use.
    price_list_id: Option<Uuid>,
}

/// A new price list, such as one for wholesale buyers.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreatePriceListInput {
    /// 1 to 200 characters.
    name: String,
    /// Unit of the organization tree. Omitted: the only unit where you may set prices.
    org_id: Option<Uuid>,
}

/// Changes to a price list; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePriceListInput {
    /// Id of the price list.
    id: Uuid,
    /// The `version` you read (`list_price_lists`), or `*`.
    version: String,
    name: Option<String>,
    /// `false`: its buyers pay the price for everyone, from now on.
    active: Option<bool>,
}

/// Which lines of the price history.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListPriceHistoryInput {
    /// Only prices of exactly this unit.
    org_id: Option<Uuid>,
    product_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    price_list_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// Tool của bảng giá và lịch sử giá.
pub(super) fn lists(service: &Arc<PriceService>) -> Vec<Tool> {
    let (list, create, update, history) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_price_lists",
            "List the price lists (such as one for wholesale buyers), newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageOnlyInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let page = service.lists(&tenant, &principal, &request).await?;
                    Ok::<Page<PriceListResponse>, Error>(page.map(PriceListResponse::from))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "create_price_list",
            "Create a price list. It has no price yet: `plan_price` with `price_list_id` sets them.",
            move |tenant: TenantContext, principal: Principal, input: CreatePriceListInput| {
                let service = create.clone();
                async move {
                    let made = service.create_list(&tenant, &principal, input.org_id, &input.name);
                    Ok::<_, Error>(PriceListResponse::from(made.await?))
                }
            },
        )
        .requires(CATALOG_PRICES_WRITE),
        Tool::new(
            "update_price_list",
            "Rename a price list, or turn it off or on: buyers of one that is off pay the price for everyone at once. Send the \
             `version` you read. Returns the price list with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: UpdatePriceListInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let changes = PriceListChanges { name: input.name, active: input.active };
                    let set = service.update_list(&tenant, &principal, id, changes, expected);
                    Ok::<_, Error>(PriceListResponse::from(set.await?))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_PRICES_WRITE),
        delete_tool(
            service,
            "delete_price_list",
            "Delete a price list that never had a price, for good. Turn off (`update_price_list`) one that had. Send the \
             `version` you read.",
            |service: Arc<PriceService>, tenant, principal: Principal, id, expected| async move {
                service.delete_list(&tenant, &principal, id, expected).await
            },
        )
        .requires(CATALOG_PRICES_WRITE),
        Tool::new(
            "list_price_history",
            "List every price set for a product, a variant, a store or a price list, with who set it and when, newest first; \
             follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListPriceHistoryInput| {
                let service = history.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let filter = PriceFilter {
                        org_id: input.org_id,
                        product_id: input.product_id,
                        variant_id: input.variant_id,
                        price_list_id: input.price_list_id,
                        state: None,
                    };
                    let page = service.history(&tenant, &principal, filter, &request).await?;
                    Ok::<Page<PriceHistoryResponse>, Error>(page.map(PriceHistoryResponse::from))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
    ]
}

pub(super) fn all(service: &Arc<PriceService>) -> Vec<Tool> {
    let (plan, list, stop, unit) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "plan_price",
            "Set the price of a variant for a store, a price list, or a time. With only `starts_at` it becomes the list \
             price then; with `ends_at` it is temporary. Buyers see it as soon as it starts.",
            move |tenant: TenantContext, principal: Principal, input: PlanPriceInput| {
                let service = plan.clone();
                async move {
                    let item = NewPrice {
                        variant_id: input.variant_id,
                        amount_minor: input.amount_minor,
                        change_minor: None,
                        change_percent: input.change_percent,
                        expected_minor: None,
                    };
                    let new = NewPrices {
                        org_id: input.org_id,
                        price_list_id: input.price_list_id,
                        currency: None,
                        tax_included: input.tax_included,
                        starts_at: input.starts_at,
                        ends_at: input.ends_at,
                        round_to_minor: input.round_to_minor,
                        round_mode: input.round_mode.map(RoundingMode::from),
                        items: vec![item],
                    };
                    let changed = service.change(&tenant, &principal, new).await?.pop();
                    let changed = changed.ok_or_else(|| Error::internal("no price was set"))?;
                    Ok::<_, Error>(PriceChangeResponse::from(changed))
                }
            },
        )
        .requires(CATALOG_PRICES_WRITE),
        Tool::new(
            "list_price_plans",
            "List prices set for a time, a store or a price list, newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListPricePlansInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, None).page()?;
                    let filter = PriceFilter {
                        org_id: input.org_id,
                        variant_id: input.variant_id,
                        price_list_id: input.price_list_id,
                        ..PriceFilter::default()
                    };
                    let page = service.plans(&tenant, &principal, filter, &request).await?;
                    Ok::<Page<PricePlanResponse>, Error>(page.map(PricePlanResponse::from))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "stop_price_plan",
            "Stop a price plan now: cancelled when it has not started, ended when it applies.",
            move |tenant: TenantContext, principal: Principal, input: StopPricePlanInput| {
                let service = stop.clone();
                async move {
                    let stopped = service.stop(&tenant, &principal, &[input.id]).await?.pop();
                    let stopped = stopped.ok_or_else(|| Error::internal("no price was stopped"))?;
                    Ok::<_, Error>(PricePlanResponse::from(stopped))
                }
            },
        )
        .destructive()
        .requires(CATALOG_PRICES_WRITE),
        Tool::new(
            "get_unit_prices",
            "Get what a buyer pays now for each variant of a product at a store or website, and where the price comes from.",
            move |tenant: TenantContext, principal: Principal, input: UnitPricesInput| {
                let service = unit.clone();
                async move {
                    let (product, org) = (input.product_id, input.org_id);
                    let list = input.price_list_id;
                    let found =
                        service.unit_prices(&tenant, &principal, product, org, list, None).await?;
                    Ok::<_, Error>(UnitPricesResponse::of(found))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
    ]
}
