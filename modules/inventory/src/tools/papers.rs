//! Tool của chứng từ: giữ hàng cho đơn, phiếu chuyển kho, phiếu kiểm kê.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, VersionedInput, expected, newest_first};
use crate::http::counts::{
    CountLineRequest, CountLineResponse, CountResponse, StartCountRequest, count_status_filter,
    line_page,
};
use crate::http::holds::{
    CreateHoldRequest, HoldLineRequest, HoldResponse, ReturnHoldRequest, hold_filter,
};
use crate::http::transfers::{
    ReceivedLineRequest, SendTransferRequest, TransferResponse, received, response, responses,
    transfer_filter,
};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_MANAGE, INVENTORY_READ, INVENTORY_WRITE};
use crate::service::InventoryService;

/// Which holds to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListHoldsInput {
    /// `held`, `committed`, `released` or `expired`.
    status: Option<String>,
    /// Exactly this key, whoever holds.
    key: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Until when to hold.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeepHoldInput {
    /// Id of the hold.
    id: Uuid,
    /// A moment in the future; omitted: until the goods are let go or taken out.
    until: Option<Timestamp>,
}

/// Goods that came back and can be sold again.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReturnHoldInput {
    /// Id of the hold.
    id: Uuid,
    /// Your own key of this return: the same key again changes nothing.
    key: String,
    /// Variants as in the `lines` of the hold.
    #[schema(inline)]
    lines: Vec<HoldLineRequest>,
    /// Where the goods are now; omitted: the warehouse they came from.
    warehouse_id: Option<Uuid>,
}

/// Which transfers to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTransfersInput {
    /// `incoming` (the default): to warehouses you may see; `outgoing`: from them.
    direction: Option<String>,
    /// `in_transit`, `received` or `cancelled`.
    status: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// What arrived.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiveTransferInput {
    /// Id of the transfer.
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    /// Only the lines where less arrived than was sent; the others arrived in full.
    #[schema(inline)]
    lines: Option<Vec<ReceivedLineRequest>>,
}

/// Which stock counts to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCountsInput {
    warehouse_id: Option<Uuid>,
    /// `open`, `posted` or `cancelled`.
    status: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Which lines of a stock count to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCountLinesInput {
    /// Id of the stock count.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// What was counted since the last time.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCountLinesInput {
    /// Id of the stock count.
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    /// 1 to 200 lines. A variant and lot that was counted before is replaced; the others stay.
    #[schema(inline)]
    lines: Vec<CountLineRequest>,
}

/// The stock count to post.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PostCountInput {
    /// Id of the stock count.
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    /// `true`: also when goods held for orders turn out to be missing; those orders will lack them.
    take_held: Option<bool>,
}

pub(super) fn holds(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (keep, release, commit) = (service.clone(), service.clone(), service.clone());
    let (back, free) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_holds",
            "List goods held for orders. Newest first.",
            move |tenant: TenantContext, principal: Principal, input: ListHoldsInput| {
                let service = list.clone();
                async move {
                    let filter = hold_filter(input.status, input.key)?;
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_holds(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<HoldResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "get_hold",
            "Get goods held for an order, by the id of the hold.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let hold = service.get_hold(&tenant, &principal, input.id).await?;
                    Ok::<HoldResponse, Error>(hold.into())
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "create_hold",
            "Hold goods for an order outside this system. The same `key` with the same lines holds nothing more. Give `until`, so that \
             forgotten goods are let go.",
            move |tenant: TenantContext, principal: Principal, input: CreateHoldRequest| {
                let service = create.clone();
                async move {
                    let hold = service.create_staff_hold(&tenant, &principal, input.into()).await?;
                    Ok::<HoldResponse, Error>(hold.into())
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .idempotent(),
        Tool::new(
            "keep_hold",
            "Change until when goods are held.",
            move |tenant: TenantContext, principal: Principal, input: KeepHoldInput| {
                let service = keep.clone();
                async move {
                    let hold = service.keep_staff_hold(&tenant, &principal, input.id, input.until);
                    Ok::<HoldResponse, Error>(hold.await?.into())
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .idempotent(),
        Tool::new(
            "release_hold",
            "Let held goods go: the order will not have them any more.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = release.clone();
                async move {
                    let hold = service.release_staff_hold(&tenant, &principal, input.id).await?;
                    Ok::<HoldResponse, Error>(hold.into())
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .idempotent(),
        Tool::new(
            "free_hold_key",
            "Free the key of a hold whose order went to another tenant when a branch was split off, so that the two tenants can be merged. Only when \
             the merge was refused because of the key: the order no longer finds the hold, and staff has to release or commit what it still holds.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = free.clone();
                async move {
                    let hold = service.free_left_key(&tenant, &principal, input.id).await?;
                    Ok::<HoldResponse, Error>(hold.into())
                }
            },
        )
        .requires(INVENTORY_MANAGE)
        .idempotent(),
        Tool::new(
            "commit_hold",
            "Take held goods out of the warehouse, when they are handed over.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = commit.clone();
                async move {
                    let hold = service.commit_staff_hold(&tenant, &principal, input.id).await?;
                    Ok::<HoldResponse, Error>(hold.into())
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .idempotent(),
        Tool::new(
            "return_hold",
            "Take back goods that went out and can be sold again.",
            move |tenant: TenantContext, principal: Principal, input: ReturnHoldInput| {
                let service = back.clone();
                async move {
                    let ReturnHoldInput { id, key, lines, warehouse_id } = input;
                    let input = ReturnHoldRequest::new(key, lines, warehouse_id);
                    let hold = service.return_staff_hold(&tenant, &principal, id, input.into());
                    Ok::<HoldResponse, Error>(hold.await?.into())
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .idempotent(),
    ]
}

pub(super) fn transfers(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, get, send) = (service.clone(), service.clone(), service.clone());
    let (receive, cancel) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_transfers",
            "List goods sent from one warehouse to another. `direction: incoming`, `status: in_transit` gives what to expect.",
            move |tenant: TenantContext, principal: Principal, input: ListTransfersInput| {
                let service = list.clone();
                async move {
                    let (direction, status) = transfer_filter(input.direction, input.status)?;
                    let page = newest_first(input.limit, input.cursor)?;
                    let status = status.as_deref();
                    let page =
                        service.list_transfers(&tenant, &principal, direction, status, &page);
                    let Page { data, pagination } = page.await?;
                    let data = responses(&service, &tenant, data).await?;
                    Ok::<Page<TransferResponse>, Error>(Page { data, pagination })
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "get_transfer",
            "Get goods sent from one warehouse to another, by the id of the transfer.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let row = service.get_transfer(&tenant, &principal, input.id).await?;
                    response(&service, &tenant, row).await
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "send_transfer",
            "Send goods to another warehouse. They leave the stock at once and are in no warehouse until they are received there.",
            move |tenant: TenantContext, principal: Principal, input: SendTransferRequest| {
                let service = send.clone();
                async move {
                    let row = service.send_transfer(&tenant, &principal, input.into()).await?;
                    response(&service, &tenant, row).await
                }
            },
        )
        .requires(INVENTORY_WRITE),
        Tool::new(
            "receive_transfer",
            "Receive goods from another warehouse. Name only the lines where less arrived.",
            move |tenant: TenantContext, principal: Principal, input: ReceiveTransferInput| {
                let service = receive.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let lines = received(input.lines);
                    let row = service.receive_transfer(&tenant, &principal, id, lines, expected);
                    let row = row.await?;
                    response(&service, &tenant, row).await
                }
            },
        )
        .requires(INVENTORY_WRITE),
        Tool::new(
            "cancel_transfer",
            "Take back goods that are on their way to another warehouse.",
            move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                let service = cancel.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let row = service.cancel_transfer(&tenant, &principal, input.id, expected);
                    let row = row.await?;
                    response(&service, &tenant, row).await
                }
            },
        )
        .requires(INVENTORY_WRITE),
    ]
}

pub(super) fn counts(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, get, lines) = (service.clone(), service.clone(), service.clone());
    let (start, set, post) = (service.clone(), service.clone(), service.clone());
    let cancel = service.clone();
    vec![
        Tool::new(
            "list_counts",
            "List stock counts. Newest first.",
            move |tenant: TenantContext, principal: Principal, input: ListCountsInput| {
                let service = list.clone();
                async move {
                    let status = count_status_filter(input.status)?;
                    let page = newest_first(input.limit, input.cursor)?;
                    let (house, status) = (input.warehouse_id, status.as_deref());
                    let page = service.list_counts(&tenant, &principal, house, status, &page);
                    Ok::<Page<CountResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "get_count",
            "Get a stock count by id. Its lines: `list_count_lines`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let row = service.get_count(&tenant, &principal, input.id).await?;
                    Ok::<CountResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "list_count_lines",
            "List what was counted in a stock count, with the difference to the ledger.",
            move |tenant: TenantContext, principal: Principal, input: ListCountLinesInput| {
                let service = lines.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_count_lines(&tenant, &principal, input.id, &page);
                    let page = page.await?;
                    let page: Result<Page<CountLineResponse>, Error> =
                        line_page(&service, &tenant, page).await;
                    page
                }
            },
        )
        .requires(INVENTORY_READ)
        .read_only(),
        Tool::new(
            "start_count",
            "Start a stock count in a warehouse.",
            move |tenant: TenantContext, principal: Principal, input: StartCountRequest| {
                let service = start.clone();
                async move {
                    let StartCountRequest { warehouse_id, reference, note } = input;
                    let row =
                        service.start_count(&tenant, &principal, warehouse_id, reference, note);
                    Ok::<CountResponse, Error>(row.await?.into())
                }
            },
        )
        .requires(INVENTORY_ADJUST),
        Tool::new(
            "set_count_lines",
            "Record what people counted. Only real counts: never fill in numbers nobody counted. The stock changes when the count is posted.",
            move |tenant: TenantContext, principal: Principal, input: SetCountLinesInput| {
                let service = set.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let lines = input.lines.into_iter().map(Into::into).collect();
                    let row = service.set_count_lines(&tenant, &principal, id, lines, expected);
                    Ok::<CountResponse, Error>(row.await?.into())
                }
            },
        )
        .requires(INVENTORY_ADJUST),
        Tool::new(
            "post_count",
            "Post a stock count: the difference of every line goes into the ledger and cannot be taken back, only corrected.",
            move |tenant: TenantContext, principal: Principal, input: PostCountInput| {
                let service = post.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let held = input.take_held.unwrap_or(false);
                    let row = service.post_count(&tenant, &principal, id, held, expected).await?;
                    Ok::<CountResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_ADJUST),
        Tool::new(
            "cancel_count",
            "Cancel a stock count. The stock does not change.",
            move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                let service = cancel.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let row = service.cancel_count(&tenant, &principal, input.id, expected).await?;
                    Ok::<CountResponse, Error>(row.into())
                }
            },
        )
        .requires(INVENTORY_ADJUST),
    ]
}
