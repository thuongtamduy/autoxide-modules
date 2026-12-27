//! Endpoint giá vốn.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Params, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use modules_common::scope;
use modules_money::Money;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::LotRequest;
use super::movements::MovementResponse;
use super::stock::ids;
use crate::api::{StockQuery, UnitCost};
use crate::costs::{CostInput, CostLine, NewCost};
use crate::permissions::{INVENTORY_COSTS_MANAGE, INVENTORY_COSTS_READ};
use crate::service::InventoryService;

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![get_unit_costs, set_costs].with_state(service)
}

/// What the goods of a lot cost from now on.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CostLineRequest {
    variant_id: Uuid,
    /// Which lot; omitted: goods not tracked by lot.
    #[schema(inline)]
    lot: Option<LotRequest>,
    /// What each of the goods in the lot costs, in the smallest unit of the currency. Give this or `add_minor`.
    #[schema(minimum = 0, example = 45000)]
    unit_cost_minor: Option<i64>,
    /// Adds this to what all goods in the lot cost together, such as a freight bill that came later; negative: a discount that came later.
    #[schema(example = 120000)]
    add_minor: Option<i64>,
}

/// What goods in a warehouse cost.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCostsRequest {
    warehouse_id: Uuid,
    /// ISO 4217 code: the currency of the shop.
    #[schema(example = "VND")]
    currency: String,
    /// Number of a document elsewhere, at most 100 characters.
    reference: Option<String>,
    /// At most 500 characters. Do not write personal data here.
    note: Option<String>,
    /// Your own key, at most 100 letters, digits, `-`, `_`, `.` and `:`: the same key again for the same warehouse changes nothing more and answers what
    /// is there. Give one with `add_minor`, or a repeated call adds twice.
    key: Option<String>,
    /// 1 to 200 lines: all are written, or none.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<CostLineRequest>,
}

impl SetCostsRequest {
    pub(crate) fn split(self) -> Result<(Option<String>, CostInput), Error> {
        let currency = Currency::parse(&self.currency).map_err(|_| {
            Error::validation(vec![FieldError::new(
                "currency",
                "invalid",
                "must be an ISO 4217 currency code such as `VND`",
            )])
        })?;
        let mut lines = Vec::new();
        for (at, line) in self.lines.into_iter().enumerate() {
            let cost = match (line.unit_cost_minor, line.add_minor) {
                (Some(minor), None) => NewCost::Each(Money::new(minor, currency)),
                (None, Some(minor)) => NewCost::Add(Money::new(minor, currency)),
                _ => {
                    return Err(Error::validation(vec![FieldError::new(
                        format!("lines.{at}.unit_cost_minor"),
                        "required",
                        "must be given, or `add_minor`, and not both",
                    )]));
                }
            };
            let lot = line.lot.map(Into::into);
            lines.push(CostLine { variant_id: line.variant_id, lot, cost });
        }
        let input = CostInput {
            warehouse_id: self.warehouse_id,
            reference: self.reference,
            note: self.note,
            lines,
        };
        Ok((self.key, input))
    }
}

/// What a variant costs where a unit sells it from.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UnitCostResponse {
    variant_id: Uuid,
    /// One of it, in the smallest unit of the currency, rounded. For a bundle: all it contains.
    amount_minor: i64,
    /// ISO 4217 code.
    #[schema(example = "VND")]
    currency: String,
    /// Of how many goods this is the average; 0 for a bundle.
    goods: i64,
}

impl From<UnitCost> for UnitCostResponse {
    fn from(cost: UnitCost) -> Self {
        UnitCostResponse {
            variant_id: cost.variant_id,
            amount_minor: cost.amount_minor,
            currency: cost.currency.code().to_owned(),
            goods: cost.goods,
        }
    }
}

/// Whose costs to ask for.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UnitCostQuery {
    /// Ids of variants, separated by commas, at most 500.
    #[param(example = "01981f6e-7a00-7000-8000-000000000001")]
    variant_ids: String,
    /// The unit that sells; omitted: the whole tenant.
    org_id: Option<Uuid>,
    /// Only from this warehouse.
    warehouse_id: Option<Uuid>,
}

pub(crate) async fn unit_costs(
    service: &InventoryService,
    tenant: &TenantContext,
    principal: &Principal,
    variant_ids: &[Uuid],
    org_id: Option<Uuid>,
    warehouse_id: Option<Uuid>,
) -> Result<Vec<UnitCostResponse>, Error> {
    let org_id = org_id.unwrap_or_else(|| scope::root(tenant));
    let at = scope::target(org_id);
    principal.require_at(&tenant.db().read(), &INVENTORY_COSTS_READ, at).await?;
    let mut query = StockQuery::new(OrgId::from_uuid(org_id), variant_ids);
    query.warehouse_id = warehouse_id;
    let found = service.unit_costs_at(tenant, query, Some(principal)).await?;
    Ok(found.into_iter().map(Into::into).collect())
}

/// Get what variants cost.
///
/// Requires `inventory.costs.read` at that unit. The average of the goods now in the warehouses the unit sells from, as far as you may see costs there. Left out:
/// variants with no goods whose cost is known.
#[endpoint(
    get,
    path = "/unit-costs",
    permission = "inventory.costs.read",
    params(UnitCostQuery),
    responses(
        (status = 200, description = "One entry for each variant whose cost is known, by id.", body = Data<Vec<UnitCostResponse>>),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn get_unit_costs(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<UnitCostQuery>,
) -> Result<Data<Vec<UnitCostResponse>>, Error> {
    principal.may_attempt(&INVENTORY_COSTS_READ)?;
    let ids = ids(&query.variant_ids)?;
    let (org, house) = (query.org_id, query.warehouse_id);
    Ok(Data { data: unit_costs(&service, &tenant, &principal, &ids, org, house).await? })
}

/// Set what goods in stock cost.
///
/// Requires `inventory.costs.manage` at the unit of the warehouse. For goods that came without a cost, a bill that came after the goods, or a mistake. Only the goods
/// still in the lot change; those that left keep the cost they left with. An AI agent's call waits for a person's approval. Retry
/// safely with a `key`.
#[endpoint(
    post,
    path = "/costs",
    permission = "inventory.costs.manage", approval = "agent",
    request_body = SetCostsRequest,
    responses(
        (status = 201, description = "Set. The lines are in the ledger: `GET /inventory/ledger?source_id=<id>`.", body = Data<MovementResponse>),
        (status = 404, description = "No warehouse (`inventory.warehouse_not_found`) or lot (`inventory.lot_not_found`) like that.", body = Problem),
        (status = 409, description = "The lot has no goods (`inventory.not_on_hand`); something is added to a cost that is not known (`inventory.cost_unknown`); the goods would cost less than nothing (`inventory.cost_below_zero`) or more than this system counts (`inventory.cost_too_large`); the `key` was used for something else (`inventory.key_reused`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn set_costs(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<SetCostsRequest>,
) -> Result<Created<MovementResponse>, Error> {
    principal.may_attempt(&INVENTORY_COSTS_MANAGE)?;
    let (key, input) = input.split()?;
    let row = service.set_costs(&tenant, &principal, key, input).await?;
    Ok(Created::new(format!("/inventory/ledger?source_id={}", row.id), row.into()))
}
