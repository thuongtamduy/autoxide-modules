//! Tool MCP: mỗi tool cùng tên với handler REST tương ứng, có đúng permission của nó và gọi đúng một hàm service, nên không làm được gì mà REST
//! cùng permission không làm được. Core đặt tên `inventory.<tool>`.

mod buying;
mod papers;
mod serials;

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, NoInput, PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::IfMatch;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::http::movements::{AdjustStockRequest, MovementResponse, PostMovementRequest};
use crate::http::stock::{
    AvailabilityResponse, LedgerEntryResponse, LotResponse, ReorderResponse, StockResponse,
    availability, entry_filter, stock_filter,
};
use crate::http::warehouses::{CreateWarehouseRequest, ReplayResponse, WarehouseResponse};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_MANAGE, INVENTORY_READ, INVENTORY_WRITE};
use crate::service::InventoryService;
use crate::stock::{EntryFilter, LotFilter, StockFilter, StockSettings};
use crate::warehouses::WarehouseInput;

/// Một dòng của danh sách được phân trang: `limit`, `cursor` như REST.
fn newest_first(limit: Option<u32>, cursor: Option<String>) -> Result<PageRequest, Error> {
    PageInput::new(limit, cursor, None).page()
}

/// Danh sách có thứ tự tự nhiên: nhỏ trước.
fn natural(limit: Option<u32>, cursor: Option<String>) -> Result<PageRequest, Error> {
    PageInput::new(limit, cursor, Some("asc".to_owned())).page()
}

/// `version` của tool ghi thành phiên bản mong đợi, cùng cách đọc như `If-Match`; rỗng là lỗi đầu vào.
fn expected(version: &str) -> Result<Option<Timestamp>, Error> {
    if version.trim().is_empty() {
        return Err(Error::validation(vec![FieldError::new(
            "version",
            "required",
            "must be the `version` you read, or `*`",
        )]));
    }
    IfMatch::from_value(version).expected()
}

/// Phiên bản ở tool mà mọi lệnh chờ duyệt: core đã đòi đúng một phiên bản (không `*`) trước khi xin, nên thiếu nó thì không được chạy.
fn approved_version(version: Option<String>) -> Result<Option<Timestamp>, Error> {
    let expected = expected(version.as_deref().unwrap_or_default())?;
    if expected.is_none() {
        let problem = FieldError::new("version", "required", "must be the `version` you read");
        return Err(Error::validation(vec![problem]));
    }
    Ok(expected)
}

/// The thing to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdInput {
    id: Uuid,
}

/// The thing to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VersionedInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
}

/// Which warehouses to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListWarehousesInput {
    /// `true`: only those goods are sold from; `false`: only those turned off.
    active: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Where the goods leave.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDestinationsInput {
    /// Id of the warehouse the goods leave.
    from_warehouse_id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Everything that can change in a warehouse: it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateWarehouseInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    code: String,
    name: String,
    address: Option<String>,
    active: bool,
    #[schema(minimum = 0, maximum = 10000)]
    priority: i32,
    /// `own_unit`, `units_below` or `everyone`.
    serves: String,
    allow_backorder: bool,
}

/// Which stock to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListStockInput {
    warehouse_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    /// `in_stock`, `low_stock` or `out_of_stock`.
    level: Option<String>,
    /// Only what lies at a place that starts with this, such as `A-03`.
    location: Option<String>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// A variant in a warehouse.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StockInput {
    warehouse_id: Uuid,
    variant_id: Uuid,
}

/// What to order.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListReorderInput {
    warehouse_id: Option<Uuid>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// The settings of a variant in a warehouse: they replace everything that is set, so send what should stay too.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetStockSettingsInput {
    warehouse_id: Uuid,
    variant_id: Uuid,
    /// The `version` of the stock you read, or `*`.
    version: String,
    /// At or below this many left to sell, the variant is low; omitted: never.
    #[schema(minimum = 0)]
    low_threshold: Option<i64>,
    /// Omitted: as the warehouse says.
    allow_backorder: Option<bool>,
    /// How many there should be after ordering more, more than `low_threshold`; omitted: just enough not to be low.
    #[schema(minimum = 1)]
    reorder_to: Option<i64>,
    /// Sell only goods with at least this many days left before they expire; omitted: until their last day.
    #[schema(minimum = 0, maximum = 3650)]
    min_days_left: Option<i32>,
    /// Where it lies in the warehouse, such as `A-03-2`.
    location: Option<String>,
}

/// Whose stock to ask for.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AvailabilityInput {
    /// Ids of variants, at most 500.
    #[validate(length(max = 500))]
    variant_ids: Vec<Uuid>,
    /// The unit that sells; omitted: the whole tenant.
    org_id: Option<Uuid>,
    /// Only from this warehouse.
    warehouse_id: Option<Uuid>,
}

/// What can be sold.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AvailabilityOutput {
    variants: Vec<AvailabilityResponse>,
}

/// Which lots to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListLotsInput {
    warehouse_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    /// Only lots whose last day of sale is before this day. Today gives those that have expired.
    expires_before: Option<Date>,
    /// `true`: only lots with goods left.
    in_stock: Option<bool>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Which lines of the ledger to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListLedgerInput {
    warehouse_id: Option<Uuid>,
    variant_id: Option<Uuid>,
    /// `receipt`, `issue`, `adjustment`, `count`, `transfer_out`, `transfer_in`, `hold`, `release`, `sale`, `return` or `cost`.
    kind: Option<String>,
    /// Exactly this reference, such as the key of an order.
    reference: Option<String>,
    /// Id of a movement, hold, transfer or stock count: the lines it wrote.
    source_id: Option<Uuid>,
    /// Only lines written at this moment or later.
    from: Option<Timestamp>,
    /// Only lines written before this moment.
    to: Option<Timestamp>,
    /// Only warehouses of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

pub(crate) fn all(service: &Arc<InventoryService>) -> Vec<Tool> {
    let mut tools = warehouses(service);
    tools.extend(stock(service));
    tools.extend(papers::holds(service));
    tools.extend(papers::transfers(service));
    tools.extend(papers::counts(service));
    tools.extend(buying::suppliers(service));
    tools.extend(buying::purchases(service));
    tools.extend(buying::costs(service));
    tools.extend(serials::all(service));
    tools
}

fn warehouses(service: &Arc<InventoryService>) -> Vec<Tool> {
    // Mỗi tool giữ một `Arc` riêng tới service (sao `Arc` chỉ tăng bộ đếm).
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (update, delete, to) = (service.clone(), service.clone(), service.clone());
    let replay = service.clone();
    vec![
        Tool::new(
            "replay_stock",
            "Tell the other modules again which warehouses there are and what they have, when product lists filtered by stock do not \
             agree with the warehouses. It runs in the background, changes no stock and notifies nobody.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = replay.clone();
                async move {
                    service.replay_stock(&tenant, &principal).await?;
                    Ok::<_, Error>(ReplayResponse { queued: true })
                }
            },
        )
        .idempotent()
        .requires(INVENTORY_MANAGE),
        Tool::new(
            "list_warehouses",
            "List the warehouses you may see, in the order orders take goods from them.",
            move |tenant: TenantContext, principal: Principal, input: ListWarehousesInput| {
                let service = list.clone();
                async move {
                    let page = natural(input.limit, input.cursor)?;
                    let page = service.list_warehouses(&tenant, &principal, input.active, &page);
                    Ok::<Page<WarehouseResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "get_warehouse",
            "Get a warehouse by id.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let row = service.house_to_read(&tenant, &principal, input.id).await?;
                    Ok::<WarehouseResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "create_warehouse",
            "Add a warehouse. `serves` says which units may sell from it: `own_unit`, `units_below` (default) or `everyone`.",
            move |tenant: TenantContext, principal: Principal, input: CreateWarehouseRequest| {
                let service = create.clone();
                async move {
                    let (org_id, input) = input.split();
                    let row = service.create_warehouse(&tenant, &principal, org_id, input).await?;
                    Ok::<WarehouseResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_MANAGE),
        Tool::new(
            "update_warehouse",
            "Change a warehouse: what you send replaces everything. Turning it off stops sales from it at once.",
            move |tenant: TenantContext, principal: Principal, input: UpdateWarehouseInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let input = WarehouseInput {
                        code: input.code,
                        name: input.name,
                        address: input.address,
                        active: input.active,
                        priority: input.priority,
                        serves: input.serves,
                        allow_backorder: input.allow_backorder,
                    };
                    let row = service.update_warehouse(&tenant, &principal, id, input, expected);
                    Ok::<WarehouseResponse, Error>(row.await?.into())
                }
            },
        )
        .requires(INVENTORY_MANAGE)
        .idempotent(),
        Tool::new(
            "delete_warehouse",
            "Delete a warehouse that was never used. One with a stock ledger can only be turned off (`update_warehouse`).",
            move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                let service = delete.clone();
                async move {
                    let expected = expected(&input.version)?;
                    service.delete_warehouse(&tenant, &principal, input.id, expected).await?;
                    Ok::<Deleted, Error>(Deleted::new(input.id))
                }
            },
        )
        .requires(INVENTORY_MANAGE)
        .destructive(),
        Tool::new(
            "list_transfer_destinations",
            "List the warehouses goods can be sent to from a warehouse.",
            move |tenant: TenantContext, principal: Principal, input: ListDestinationsInput| {
                let service = to.clone();
                async move {
                    let page = natural(input.limit, input.cursor)?;
                    let from = input.from_warehouse_id;
                    let page =
                        service.list_transfer_destinations(&tenant, &principal, from, &page);
                    Ok::<Page<WarehouseResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .read_only(),
    ]
}

fn stock(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, get, settings) = (service.clone(), service.clone(), service.clone());
    let (available, lots, ledger) = (service.clone(), service.clone(), service.clone());
    let (movement, adjust, reorder) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_stock",
            "List stock: for each variant in each warehouse, how many are there, held for orders, expired, on their way and still for sale. \
             `list_reorder` gives what to order.",
            move |tenant: TenantContext, principal: Principal, input: ListStockInput| {
                let service = list.clone();
                async move {
                    let filter = stock_filter(StockFilter {
                        org_id: input.org_id,
                        warehouse_id: input.warehouse_id,
                        variant_id: input.variant_id,
                        level: input.level,
                        location: input.location,
                    })?;
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_stock(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<StockResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "list_reorder",
            "List the goods that are low or out in a warehouse, with how many to order once what is on its way is counted. Nothing is ordered.",
            move |tenant: TenantContext, principal: Principal, input: ListReorderInput| {
                let service = reorder.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let (org, house) = (input.org_id, input.warehouse_id);
                    let page = service.list_reorder(&tenant, &principal, org, house, &page);
                    Ok::<Page<ReorderResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "get_stock",
            "Get the stock of a variant in a warehouse.",
            move |tenant: TenantContext, principal: Principal, input: StockInput| {
                let service = get.clone();
                async move {
                    let (house, variant) = (input.warehouse_id, input.variant_id);
                    let view = service.get_stock(&tenant, &principal, house, variant).await?;
                    Ok::<StockResponse, Error>(view.into())
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "set_stock_settings",
            "Set how a variant is kept in a warehouse: when it is low, how many to order then, whether it may be sold before it arrives, how many days \
             it must still keep, and where it lies. What you leave out is cleared.",
            move |tenant: TenantContext, principal: Principal, input: SetStockSettingsInput| {
                let service = settings.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let slot = (input.warehouse_id, input.variant_id);
                    let settings = StockSettings {
                        low_threshold: input.low_threshold,
                        allow_backorder: input.allow_backorder,
                        reorder_to: input.reorder_to,
                        min_days_left: input.min_days_left,
                        location: input.location,
                    };
                    let view =
                        service.set_stock_settings(&tenant, &principal, slot, settings, expected);
                    let view = view.await?;
                    Ok::<StockResponse, Error>(view.into())
                }
            },
        )
        .requires(INVENTORY_MANAGE)
        .idempotent(),
        Tool::new(
            "get_availability",
            "Get how many of each variant a unit can sell now, all warehouses that serve it together.",
            move |tenant: TenantContext, principal: Principal, input: AvailabilityInput| {
                let service = available.clone();
                async move {
                    let (ids, org) = (input.variant_ids, input.org_id);
                    let house = input.warehouse_id;
                    let variants =
                        availability(&service, &tenant, &principal, &ids, org, house).await?;
                    Ok::<AvailabilityOutput, Error>(AvailabilityOutput { variants })
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "list_lots",
            "List lots with their expiry dates. `expires_before` with `in_stock: true` gives what to sell first or take out.",
            move |tenant: TenantContext, principal: Principal, input: ListLotsInput| {
                let service = lots.clone();
                async move {
                    let filter = LotFilter {
                        org_id: input.org_id,
                        warehouse_id: input.warehouse_id,
                        variant_id: input.variant_id,
                        expires_before: input.expires_before,
                        in_stock: input.in_stock.unwrap_or(false),
                    };
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_lots(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<LotResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "list_ledger",
            "List the stock ledger: every change of every stock, who made it and why. Newest first. Lines are never changed.",
            move |tenant: TenantContext, principal: Principal, input: ListLedgerInput| {
                let service = ledger.clone();
                async move {
                    let filter = entry_filter(EntryFilter {
                        org_id: input.org_id,
                        warehouse_id: input.warehouse_id,
                        variant_id: input.variant_id,
                        kind: input.kind,
                        reference: input.reference,
                        source_id: input.source_id,
                        from: input.from,
                        to: input.to,
                    })?;
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_entries(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<LedgerEntryResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "post_movement",
            "Receive goods (`receipt`) or take them out (`issue`). All lines or none. It cannot be changed afterwards, only corrected by another one: be \
             sure of the numbers. Goods of a purchase: `receive_purchase`. A correction or a write-off (`adjustment`, `take_held`, the reasons `loss`, `found`, `correction`, `damage`, `expired`, `other`) is refused here: use `adjust_stock`, \
             which waits for a person's approval. So is `unit_cost`: use `set_costs`. Give a `key`, so that the same call twice writes once.",
            move |tenant: TenantContext, principal: Principal, input: PostMovementRequest| {
                let service = movement.clone();
                async move {
                    let row =
                        service.post_movement(&tenant, &principal, input.input()?, false).await?;
                    Ok::<MovementResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .or_requires(INVENTORY_ADJUST),
        Tool::new(
            "adjust_stock",
            "Correct the stock by hand, with a reason and signed quantities. All lines or none. It cannot be changed afterwards, only corrected by another \
             one: be sure of the numbers.",
            move |tenant: TenantContext, principal: Principal, input: AdjustStockRequest| {
                let service = adjust.clone();
                async move {
                    let row =
                        service.post_movement(&tenant, &principal, input.input()?, true).await?;
                    Ok::<MovementResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_ADJUST)
        .requires_approval_over_mcp(),
    ]
}
