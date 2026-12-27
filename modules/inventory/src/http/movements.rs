//! Endpoint lập phiếu nhập, xuất, điều chỉnh.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{LotRequest, UnitCost};
use crate::entity::Movement;
use crate::movements::{MovementInput, MovementLine};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_WRITE};
use crate::service::InventoryService;

pub(super) fn routes(service: Arc<InventoryService>) -> Routes {
    routes![post_movement, adjust_stock].with_state(service)
}

/// A line of a receipt, an issue or a correction.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MovementLineRequest {
    variant_id: Uuid,
    /// Whole number of the unit the variant is sold in. In an `adjustment`, a negative number takes goods away; otherwise 1 or more.
    #[schema(example = 24)]
    quantity: i64,
    /// Coming in: required when the variant is tracked by lot. Going out: which lot; omitted, the lot that expires first goes first.
    #[schema(inline)]
    lot: Option<LotRequest>,
    /// On a receipt: what one unit cost, in the currency of the shop, without the tax it gets back. Left out: the cost of these goods is not known
    /// until it is set. An AI agent, and any call over MCP, may not give it: use `POST /inventory/costs`.
    #[schema(inline)]
    unit_cost: Option<UnitCost>,
    /// Serial numbers of these goods, at most one for each. Coming in, they are recorded; going out, these pieces go first.
    serials: Option<Vec<String>>,
}

/// Goods that came in, went out, or a correction by hand.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PostMovementRequest {
    warehouse_id: Uuid,
    /// `receipt`, `issue` or `adjustment`.
    #[schema(example = "receipt")]
    kind: String,
    /// `purchase`, `production`, `customer_return`, `supplier_return`, `damage`, `loss`, `expired`, `found`, `internal_use`, `sample`,
    /// `correction`, `display` or `other` (then say why in `note`).
    #[schema(example = "purchase")]
    reason: String,
    /// Number of a document elsewhere, at most 100 characters.
    #[schema(example = "PN-2026-0041")]
    reference: Option<String>,
    /// At most 500 characters. Do not write personal data here.
    note: Option<String>,
    /// `true`: may take goods that are held for orders, which will then lack them (needs `inventory.adjust`). Default `false`.
    take_held: Option<bool>,
    /// Your own key of this movement, at most 100 letters, digits, `-`, `_`, `.` and `:`: the same key again for the same warehouse writes nothing
    /// more and answers the movement that is there.
    key: Option<String>,
    /// 1 to 200 lines: all are written, or none, in this order: a line without a lot takes what the lines before it left.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<MovementLineRequest>,
}

impl PostMovementRequest {
    pub(crate) fn input(self) -> Result<MovementInput, Error> {
        Ok(MovementInput {
            lines: lines(self.lines)?,
            key: self.key,
            warehouse_id: self.warehouse_id,
            kind: self.kind,
            reason: self.reason,
            reference: self.reference,
            note: self.note,
            take_held: self.take_held.unwrap_or(false),
        })
    }
}

fn lines(lines: Vec<MovementLineRequest>) -> Result<Vec<MovementLine>, Error> {
    let lines = lines.into_iter().enumerate().map(|(at, line)| {
        let field = format!("lines.{at}.unit_cost");
        Ok(MovementLine {
            variant_id: line.variant_id,
            quantity: line.quantity,
            lot: line.lot.map(Into::into),
            unit_cost: line.unit_cost.map(|cost| cost.money(&field)).transpose()?,
            serials: line.serials.unwrap_or_default(),
        })
    });
    lines.collect()
}

/// A line of a correction.
#[derive(Debug, Deserialize, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AdjustmentLineRequest {
    variant_id: Uuid,
    /// Whole number other than 0: a negative one takes goods away.
    #[schema(example = -2)]
    quantity: i64,
    /// Coming in: required when the variant is tracked by lot. Going out: which lot; omitted, the lot that expires first goes first.
    #[schema(inline)]
    lot: Option<LotRequest>,
    /// Serial numbers of these goods, at most one for each.
    serials: Option<Vec<String>>,
}

/// A correction of the stock by hand.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AdjustStockRequest {
    warehouse_id: Uuid,
    /// `damage`, `loss`, `expired`, `found`, `internal_use`, `sample`, `correction`, `display`, or `other` (then say why in `note`).
    #[schema(example = "damage")]
    reason: String,
    /// Number of a document elsewhere, at most 100 characters.
    reference: Option<String>,
    /// At most 500 characters. Do not write personal data here.
    note: Option<String>,
    /// `true`: may take goods that are held for orders, which will then lack them. Default `false`.
    take_held: Option<bool>,
    /// Your own key of this correction, as in `POST /inventory/movements`.
    key: Option<String>,
    /// 1 to 200 lines: all are written, or none, in this order.
    #[schema(inline, min_items = 1, max_items = 200)]
    lines: Vec<AdjustmentLineRequest>,
}

impl AdjustStockRequest {
    pub(crate) fn input(self) -> Result<MovementInput, Error> {
        let own = self.lines.into_iter().map(|line| MovementLineRequest {
            variant_id: line.variant_id,
            quantity: line.quantity,
            lot: line.lot,
            unit_cost: None,
            serials: line.serials,
        });
        Ok(MovementInput {
            lines: lines(own.collect())?,
            key: self.key,
            warehouse_id: self.warehouse_id,
            kind: crate::entity::kind::ADJUSTMENT.to_owned(),
            reason: self.reason,
            reference: self.reference,
            note: self.note,
            take_held: self.take_held.unwrap_or(false),
        })
    }
}

/// A posted movement. Its lines are in the ledger: `GET /inventory/ledger?source_id=<id>`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MovementResponse {
    id: Uuid,
    org_id: Uuid,
    warehouse_id: Uuid,
    /// `receipt`, `issue`, `adjustment`, `count`, `return` or `cost`.
    kind: String,
    reason: String,
    reference: Option<String>,
    note: Option<String>,
    /// The purchase whose goods arrived.
    purchase_id: Option<Uuid>,
    created_by: Option<Uuid>,
    created_by_kind: String,
    created_at: Timestamp,
}

impl From<Movement> for MovementResponse {
    fn from(row: Movement) -> Self {
        MovementResponse {
            id: row.id,
            org_id: row.org_id,
            warehouse_id: row.warehouse_id,
            kind: row.kind,
            reason: row.reason,
            reference: row.reference,
            note: row.note,
            purchase_id: row.purchase_id,
            created_by: row.created_by,
            created_by_kind: row.created_by_kind,
            created_at: row.created_at,
        }
    }
}

/// Receive, issue or correct stock.
///
/// Requires `inventory.write` at the unit of the warehouse for a receipt or an issue; `inventory.adjust` for an adjustment, and for the reasons `loss`, `found` and
/// `correction`, which correct the ledger. A posted movement
/// cannot be changed: post another one the other way round. Retry safely with a `key`, or with an `Idempotency-Key` header. An AI agent
/// may not do that here, nor send `take_held`, `unit_cost` or the reasons `damage`, `expired` and `other`: `POST /inventory/adjustments` and `POST /inventory/costs` wait for a
/// person's approval. The same goes for every call over MCP.
#[endpoint(
    post,
    path = "/movements",
    permission = ["inventory.write", "inventory.adjust"],
    request_body = PostMovementRequest,
    responses(
        (status = 201, description = "Posted.", body = Data<MovementResponse>),
        (status = 403, description = "An AI agent, or a call over MCP, corrects stock, takes goods held for orders, writes off goods, or says what they cost; code `inventory.needs_a_person`.", body = Problem),
        (status = 404, description = "No warehouse (`inventory.warehouse_not_found`), variant (`inventory.variant_not_found`) or lot (`inventory.lot_not_found`) like that.", body = Problem),
        (status = 409, description = "The variant has no stock of its own (`inventory.not_stocked`); there are fewer goods than this takes out (`inventory.not_on_hand`); they are held for orders (`inventory.held_for_orders`); the lot has other dates (`inventory.lot_mismatch`); the stock would become too large (`inventory.quantity_too_large`, `inventory.cost_too_large`); the pieces that leave must be named (`inventory.serials_required`) or are not there (`inventory.serial_not_here`); a serial number is already in stock (`inventory.serial_in_stock`); the `key` was used for something else (`inventory.key_reused`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn post_movement(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<PostMovementRequest>,
) -> Result<Created<MovementResponse>, Error> {
    if principal.may_attempt(&INVENTORY_WRITE).is_err() {
        principal.may_attempt(&INVENTORY_ADJUST)?;
    }
    let row = service.post_movement(&tenant, &principal, input.input()?, false).await?;
    Ok(Created::new(format!("/inventory/ledger?source_id={}", row.id), row.into()))
}

/// Correct stock by hand.
///
/// Requires `inventory.adjust` at the unit of the warehouse. For goods that broke, were lost or were found; to correct a whole shelf, make a stock
/// count. It cannot be changed afterwards, only corrected by another one. An AI agent's call waits for a person's approval.
#[endpoint(
    post,
    path = "/adjustments",
    permission = "inventory.adjust", approval = "agent",
    request_body = AdjustStockRequest,
    responses(
        (status = 201, description = "Posted.", body = Data<MovementResponse>),
        (status = 404, description = "No warehouse (`inventory.warehouse_not_found`), variant (`inventory.variant_not_found`) or lot (`inventory.lot_not_found`) like that.", body = Problem),
        (status = 409, description = "The variant has no stock of its own (`inventory.not_stocked`); there are fewer goods than this takes out (`inventory.not_on_hand`); they are held for orders (`inventory.held_for_orders`); the lot has other dates (`inventory.lot_mismatch`); the stock would become too large (`inventory.quantity_too_large`); the pieces that leave must be named (`inventory.serials_required`) or are not there (`inventory.serial_not_here`); a serial number is already in stock (`inventory.serial_in_stock`); the `key` was used for something else (`inventory.key_reused`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn adjust_stock(
    State(service): State<Arc<InventoryService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<AdjustStockRequest>,
) -> Result<Created<MovementResponse>, Error> {
    principal.may_attempt(&INVENTORY_ADJUST)?;
    let row = service.post_movement(&tenant, &principal, input.input()?, true).await?;
    Ok(Created::new(format!("/inventory/ledger?source_id={}", row.id), row.into()))
}
