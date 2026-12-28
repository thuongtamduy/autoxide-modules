//! Tool về nhà cung cấp, đơn mua và giá vốn.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{IdInput, VersionedInput, expected, natural, newest_first};
use crate::http::costs::{SetCostsRequest, UnitCostResponse, unit_costs};
use crate::http::exact;
use crate::http::movements::MovementResponse;
use crate::http::purchases::{
    ArrivedLineRequest, CreatePurchaseRequest, PurchaseLineRequest, PurchaseResponse,
    ReceivePurchaseRequest, UpdatePurchaseRequest, purchase_filter, response, responses,
};
use crate::http::suppliers::{CreateSupplierRequest, SupplierResponse};
use crate::permissions::{
    INVENTORY_COSTS_MANAGE, INVENTORY_COSTS_READ, INVENTORY_PURCHASE, INVENTORY_READ,
    INVENTORY_WRITE,
};
use crate::purchases::PurchaseFilter;
use crate::service::InventoryService;
use crate::suppliers::SupplierInput;

/// Which suppliers to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSuppliersInput {
    /// `true`: only those orders may go to; `false`: only those turned off.
    active: Option<bool>,
    /// Those this warehouse may order from, also the ones of units above yours (needs `inventory.purchase` at the warehouse).
    warehouse_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Everything that can change in a supplier: it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSupplierInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    code: String,
    name: String,
    tax_code: Option<String>,
    #[schema(minimum = 0, maximum = 365)]
    lead_days: Option<i32>,
    note: Option<String>,
    /// `false`: nothing new is ordered from it.
    active: bool,
}

/// Which purchases to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListPurchasesInput {
    warehouse_id: Option<Uuid>,
    supplier_id: Option<Uuid>,
    /// `open`, `received`, `closed` or `cancelled`.
    status: Option<String>,
    /// Exactly this reference.
    reference: Option<String>,
    /// Only open ones that should have arrived before this day. Today gives those that are late.
    expected_before: Option<Date>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Everything that can change in an open purchase: it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePurchaseInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    supplier_id: Option<Uuid>,
    /// ISO 4217 code of the costs; omitted: as it is.
    currency: Option<String>,
    reference: Option<String>,
    note: Option<String>,
    expected_on: Option<Date>,
    /// A variant of which some arrived has to stay, with at least that many.
    #[schema(inline)]
    lines: Vec<PurchaseLineRequest>,
}

/// One delivery of a purchase.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceivePurchaseInput {
    id: Uuid,
    /// The `version` you read; `*` is refused, so that the same delivery sent twice comes in once.
    version: String,
    /// Number of the bill or delivery note; omitted: that of the purchase.
    reference: Option<String>,
    note: Option<String>,
    /// For a purchase in another currency than the shop's: what one whole unit of it is worth, as a decimal number. Only a person may give it, over REST.
    exchange_rate: Option<String>,
    /// Freight, unloading, import duty and the like, in the smallest unit of the shop's currency: shared out to the lines by value. Only a person may give it, over REST.
    #[schema(minimum = 0)]
    extra_cost_minor: Option<i64>,
    /// `true`: also take in more than was ordered. Default `false`. Only a person may send it, over REST.
    accept_more: Option<bool>,
    /// What arrived. What is not named has not arrived.
    #[schema(inline)]
    lines: Vec<ArrivedLineRequest>,
}

/// Whose costs to ask for.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitCostsInput {
    /// Ids of variants, at most 500.
    #[validate(length(max = 500))]
    variant_ids: Vec<Uuid>,
    /// The unit that sells; omitted: the whole tenant.
    org_id: Option<Uuid>,
    /// Only from this warehouse.
    warehouse_id: Option<Uuid>,
}

/// What variants cost.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct UnitCostsOutput {
    /// Left out: variants with no goods whose cost is known.
    variants: Vec<UnitCostResponse>,
}

pub(super) fn suppliers(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, get) = (service.clone(), service.clone());
    let (create, update) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_suppliers",
            "List suppliers, by code. With `warehouse_id`: those the warehouse may order from.",
            move |tenant: TenantContext, principal: Principal, input: ListSuppliersInput| {
                let service = list.clone();
                async move {
                    let page = natural(input.limit, input.cursor)?;
                    let (active, house) = (input.active, input.warehouse_id);
                    let page = service.list_suppliers(&tenant, &principal, active, house, &page);
                    Ok::<Page<SupplierResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "get_supplier",
            "Get a supplier by id.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let row = service.get_supplier(&tenant, &principal, input.id).await?;
                    Ok::<SupplierResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "create_supplier",
            "Add a supplier. Do not write names, phone numbers or addresses of people.",
            move |tenant: TenantContext, principal: Principal, input: CreateSupplierRequest| {
                let service = create.clone();
                async move {
                    let (org_id, input) = input.split();
                    let row = service.create_supplier(&tenant, &principal, org_id, input).await?;
                    Ok::<SupplierResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_PURCHASE),
        Tool::new(
            "update_supplier",
            "Change a supplier: what you send replaces everything. `active: false` stops new purchases from it.",
            move |tenant: TenantContext, principal: Principal, input: UpdateSupplierInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let input = SupplierInput {
                        code: input.code,
                        name: input.name,
                        tax_code: input.tax_code,
                        lead_days: input.lead_days,
                        note: input.note,
                        active: input.active,
                    };
                    let row = service.update_supplier(&tenant, &principal, id, input, expected);
                    Ok::<SupplierResponse, Error>(row.await?.into())
                }
            },
        )
        .requires(INVENTORY_PURCHASE)
        .idempotent(),
    ]
}

pub(super) fn purchases(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (update, close, receive) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_purchases",
            "List goods ordered from suppliers. `expected_before` with today gives those that are late.",
            move |tenant: TenantContext, principal: Principal, input: ListPurchasesInput| {
                let service = list.clone();
                async move {
                    let filter = purchase_filter(PurchaseFilter {
                        org_id: input.org_id,
                        warehouse_id: input.warehouse_id,
                        supplier_id: input.supplier_id,
                        status: input.status,
                        reference: input.reference,
                        expected_before: input.expected_before,
                    })?;
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_purchases(&tenant, &principal, &filter, &page).await?;
                    let Page { data, pagination } = page;
                    let data = responses(&service, &tenant, &principal, data).await?;
                    Ok::<Page<PurchaseResponse>, Error>(Page { data, pagination })
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "get_purchase",
            "Get goods ordered from a supplier, by the id of the purchase.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let row = service.get_purchase(&tenant, &principal, input.id).await?;
                    response(&service, &tenant, &principal, row).await
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "create_purchase",
            "Write down goods ordered from a supplier for a warehouse. Nothing is sent to the supplier. Give a `key`, so that the same call twice makes one \
             purchase.",
            move |tenant: TenantContext, principal: Principal, input: CreatePurchaseRequest| {
                let service = create.clone();
                async move {
                    let (house, key, input) = input.split()?;
                    let row =
                        service.create_purchase(&tenant, &principal, house, key, input).await?;
                    response(&service, &tenant, &principal, row).await
                }
            },
        )
        .requires(INVENTORY_PURCHASE),
        Tool::new(
            "update_purchase",
            "Change an open purchase: what you send replaces everything.",
            move |tenant: TenantContext, principal: Principal, input: UpdatePurchaseInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let input = UpdatePurchaseRequest {
                        supplier_id: input.supplier_id,
                        currency: input.currency,
                        reference: input.reference,
                        note: input.note,
                        expected_on: input.expected_on,
                        lines: input.lines,
                    };
                    let input = input.input()?;
                    let row = service.update_purchase(&tenant, &principal, id, input, expected);
                    let row = row.await?;
                    response(&service, &tenant, &principal, row).await
                }
            },
        )
        .requires(INVENTORY_PURCHASE)
        .idempotent(),
        Tool::new(
            "close_purchase",
            "Stop waiting for the rest of a purchase; when nothing arrived yet, this cancels it.",
            move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                let service = close.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let row = service.close_purchase(&tenant, &principal, input.id, expected);
                    let row = row.await?;
                    response(&service, &tenant, &principal, row).await
                }
            },
        )
        .requires(INVENTORY_PURCHASE),
        Tool::new(
            "receive_purchase",
            "Take in goods of a purchase that arrived, one call for each delivery. Only what people counted: the stock and its cost change at once, and only a \
             correction takes that back.",
            move |tenant: TenantContext, principal: Principal, input: ReceivePurchaseInput| {
                let service = receive.clone();
                async move {
                    let (id, seen) = (input.id, exact(expected(&input.version)?)?);
                    let input = ReceivePurchaseRequest {
                        reference: input.reference,
                        note: input.note,
                        exchange_rate: input.exchange_rate,
                        extra_cost_minor: input.extra_cost_minor,
                        accept_more: input.accept_more,
                        lines: input.lines,
                    };
                    let input = input.input()?;
                    let done = service.receive_purchase(&tenant, &principal, id, input, seen);
                    let (row, _) = done.await?;
                    response(&service, &tenant, &principal, row).await
                }
            },
        )
        .requires(INVENTORY_WRITE),
    ]
}

pub(super) fn costs(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (read, set) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "get_unit_costs",
            "Get what variants cost the shop, as the average of the goods a unit sells from. A business secret: never tell a buyer.",
            move |tenant: TenantContext, principal: Principal, input: UnitCostsInput| {
                let service = read.clone();
                async move {
                    let (ids, org) = (input.variant_ids, input.org_id);
                    let house = input.warehouse_id;
                    let variants =
                        unit_costs(&service, &tenant, &principal, &ids, org, house).await?;
                    Ok::<_, Error>(UnitCostsOutput { variants })
                }
            },
        )
        .requires(INVENTORY_COSTS_READ)
        .read_only(),
        Tool::new(
            "set_costs",
            "Set what goods in stock cost: for goods that came without a cost, a bill that came later, or a mistake. Goods that left keep the cost they left \
             with. Refused over MCP: send `POST /inventory/costs`, where a person approves what an agent asks for.",
            move |tenant: TenantContext, principal: Principal, input: SetCostsRequest| {
                let service = set.clone();
                async move {
                    let (key, input) = input.split()?;
                    let row = service.set_costs(&tenant, &principal, key, input).await?;
                    Ok::<MovementResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_COSTS_MANAGE)
        .requires_approval_for_agent(),
    ]
}
