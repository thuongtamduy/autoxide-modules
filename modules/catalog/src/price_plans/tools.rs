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
use super::dto::{PriceChangeResponse, PricePlanResponse, PriceRounding, UnitPricesResponse};
use super::lists::PriceFilter;
use crate::permissions::{CATALOG_PRICES_WRITE, CATALOG_READ};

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
    /// Defaults to `true` with `amount_minor`. `false` only with `price_list_id`: a wholesale price without tax.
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
                        // Đổi theo phần trăm thì giữ cách gồm thuế của giá đang có.
                        tax_included: input.tax_included.or(input.amount_minor.map(|_| true)),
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
