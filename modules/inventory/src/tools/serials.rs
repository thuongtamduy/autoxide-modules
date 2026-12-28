//! Tool về số sê-ri.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::newest_first;
use crate::http::serials::{
    PickedResponse, PiecesRequest, RegisterSerialsRequest, RegisteredResponse,
    RemoveSerialsRequest, RemovedResponse, SerialMoveResponse, SerialResponse, pieces,
    serial_filter,
};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ, INVENTORY_WRITE};
use crate::serials::SerialFilter;
use crate::service::InventoryService;

/// Which serial numbers to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSerialsInput {
    warehouse_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    /// `in_stock`, `in_transit`, `moved`, `sold` or `gone`.
    state: Option<String>,
    /// Exactly this serial number.
    code: Option<String>,
    /// Picked for this hold, or left with it.
    hold_id: Option<Uuid>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Whose steps to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSerialMovesInput {
    /// Id of the serial number, from `list_serials`.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// The pieces that go with an order.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
#[validate(max_items = 5000)]
pub(crate) struct PickSerialsInput {
    /// Id of the hold.
    id: Uuid,
    /// The warehouse they are in.
    warehouse_id: Uuid,
    /// Replaces everything picked for the order in this warehouse before; empty: nothing is picked.
    #[schema(inline)]
    lines: Vec<PiecesRequest>,
}

pub(super) fn all(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, moves, register) = (service.clone(), service.clone(), service.clone());
    let (remove, pick) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_serials",
            "List serial numbers. `code` answers where a piece is and which order it left with. A piece that was moved has an entry in each warehouse \
             it was in.",
            move |tenant: TenantContext, principal: Principal, input: ListSerialsInput| {
                let service = list.clone();
                async move {
                    let filter = serial_filter(SerialFilter {
                        org_id: input.org_id,
                        warehouse_id: input.warehouse_id,
                        variant_id: input.variant_id,
                        state: input.state,
                        code: input.code,
                        hold_id: input.hold_id,
                    })?;
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_serials(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<SerialResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "list_serial_moves",
            "List what happened to a piece in a warehouse, newest first.",
            move |tenant: TenantContext, principal: Principal, input: ListSerialMovesInput| {
                let service = moves.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_serial_moves(&tenant, &principal, input.id, &page);
                    Ok::<Page<SerialMoveResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "register_serials",
            "Record serial numbers of goods that are in stock already. Only numbers read off the goods. The stock does not change.",
            move |tenant: TenantContext, principal: Principal, input: RegisterSerialsRequest| {
                let service = register.clone();
                async move {
                    let RegisterSerialsRequest { warehouse_id, variant_id, lot, serials } = input;
                    let lot = lot.map(Into::into);
                    let without_serial = service
                        .register_serials(
                            &tenant,
                            &principal,
                            warehouse_id,
                            variant_id,
                            lot,
                            &serials,
                        )
                        .await?;
                    Ok::<_, Error>(RegisteredResponse { without_serial })
                }
            },
        )
        .requires(INVENTORY_WRITE),
        Tool::new(
            "remove_serials",
            "Remove serial numbers that were recorded by mistake. The goods stay in stock, without a number. Refused over MCP: send \
             `POST /inventory/serials/remove`, where a person approves what an agent asks for.",
            move |tenant: TenantContext, principal: Principal, input: RemoveSerialsRequest| {
                let service = remove.clone();
                async move {
                    let RemoveSerialsRequest { warehouse_id, variant_id, serials } = input;
                    let removed = service
                        .remove_serials(&tenant, &principal, warehouse_id, variant_id, &serials)
                        .await?;
                    Ok::<_, Error>(RemovedResponse { removed })
                }
            },
        )
        .requires(INVENTORY_ADJUST)
        .destructive()
        .requires_approval_for_agent(),
        Tool::new(
            "pick_serials",
            "Pick the pieces that go with an order, by the id of its hold: they leave with the next goods taken out for it. Replaces what was picked in that \
             warehouse before.",
            move |tenant: TenantContext, principal: Principal, input: PickSerialsInput| {
                let service = pick.clone();
                async move {
                    let PickSerialsInput { id, warehouse_id, lines } = input;
                    let pieces = pieces(lines);
                    let picked =
                        service.pick_serials(&tenant, &principal, id, warehouse_id, pieces).await?;
                    Ok::<_, Error>(PickedResponse { picked })
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .idempotent(),
    ]
}
