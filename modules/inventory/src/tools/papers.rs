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
    CountLineRequest, CountLineResponse, CountReasonRequest, CountResponse, StartCountRequest,
    ToCountResponse, count_status_filter, line_page, reasons, sheet_page,
};
use crate::http::exact;
use crate::http::holds::{
    ChangeHoldRequest, CreateHoldRequest, HoldLineRequest, HoldResponse, ReturnHoldRequest,
    hold_filter, quantities,
};
use crate::http::serials::PiecesRequest;
use crate::http::transfers::{
    FoundLineRequest, ReceiveTransferRequest, ReceivedLineRequest, SendTransferRequest,
    SettleTransferRequest, TransferResponse, response, responses, transfer_filter,
};
use crate::permissions::{
    INVENTORY_ADJUST, INVENTORY_COUNT, INVENTORY_MANAGE, INVENTORY_READ, INVENTORY_WRITE,
};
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
    /// Which pieces came back, of goods with serial numbers.
    #[schema(inline)]
    serials: Option<Vec<PiecesRequest>>,
}

/// Goods of a hold that leave now.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommitPartInput {
    /// Id of the hold.
    id: Uuid,
    /// Your own key of this part, at most 60 characters: the same key with the same goods again takes out nothing more.
    key: String,
    /// Variants as in the `lines` of the hold.
    #[schema(inline)]
    lines: Vec<HoldLineRequest>,
}

/// What to hold from now on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeHoldInput {
    /// Id of the hold.
    id: Uuid,
    /// Everything the hold is for, also what already left.
    #[schema(inline)]
    lines: Vec<HoldLineRequest>,
    /// Goods that are added come only from this warehouse. Give the one the hold was made with.
    warehouse_id: Option<Uuid>,
    /// `false`: goods are added only from the warehouse that has all the rest of the hold, or nothing changes. Goods held already never move to another
    /// warehouse. Default `true`: goods that are added may come from several.
    split: Option<bool>,
}

/// Which transfers to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTransfersInput {
    /// `incoming` (the default): to warehouses you may see; `outgoing`: from them.
    direction: Option<String>,
    /// `in_transit`, `received`, `cancelled` or `handed_over`.
    status: Option<String>,
    /// `true`: only those with a difference to settle; `false`: only the others.
    discrepancy: Option<bool>,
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
    /// The lines where less or more arrived than was sent. Those not named arrived in full; with `more_coming`, nothing of them arrived yet.
    #[schema(inline)]
    lines: Option<Vec<ReceivedLineRequest>>,
    /// `true`: the rest is still on its way; then `version` must not be `*`. Default `false`: what is missing now is a discrepancy.
    more_coming: Option<bool>,
    /// `true`: also take in more than was sent. Default `false`.
    accept_extra: Option<bool>,
}

/// Where the difference of a transfer went.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettleTransferInput {
    /// Id of the transfer.
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    /// Missing goods that turned up at the warehouse they left. All others that are missing are lost.
    #[schema(inline)]
    returned: Option<Vec<FoundLineRequest>>,
    /// Whether to take what arrived too many out of the stock of the warehouse it left. Required when more arrived than was sent.
    deduct_extra: Option<bool>,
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
    /// Why lines differ, as far as it is known. Never guess: a line not named goes into the ledger as a difference nobody could explain.
    #[schema(inline)]
    reasons: Option<Vec<CountReasonRequest>>,
}

pub(super) fn holds(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (keep, release, commit) = (service.clone(), service.clone(), service.clone());
    let (back, free, part) = (service.clone(), service.clone(), service.clone());
    let change = service.clone();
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
             the merge was refused because of the key: the order no longer finds the hold, and staff has to release or commit what it still holds. \
             Refused over MCP: send `POST /inventory/holds/{id}/free-key`, where a person approves what an agent asks for.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = free.clone();
                async move {
                    let hold = service.free_left_key(&tenant, &principal, input.id).await?;
                    Ok::<HoldResponse, Error>(hold.into())
                }
            },
        )
        .requires(INVENTORY_MANAGE)
        .idempotent()
        .requires_approval_for_agent(),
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
            "commit_hold_part",
            "Take a part of the held goods out of the warehouse, for an order handed over in several parts. The rest stays held.",
            move |tenant: TenantContext, principal: Principal, input: CommitPartInput| {
                let service = part.clone();
                async move {
                    let (id, key, lines) = (input.id, &input.key, quantities(input.lines));
                    let hold = service.commit_staff_part(&tenant, &principal, id, key, &lines);
                    Ok::<HoldResponse, Error>(hold.await?.into())
                }
            },
        )
        .requires(INVENTORY_WRITE)
        .idempotent(),
        Tool::new(
            "change_hold",
            "Change what is held for an order: what you send replaces everything the hold is for. All of it or nothing.",
            move |tenant: TenantContext, principal: Principal, input: ChangeHoldInput| {
                let service = change.clone();
                async move {
                    let ChangeHoldInput { id, lines, warehouse_id, split } = input;
                    let input = ChangeHoldRequest::new(lines, warehouse_id, split);
                    let hold = service.change_staff_hold(&tenant, &principal, id, input.into());
                    Ok::<HoldResponse, Error>(hold.await?.into())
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
                    let ReturnHoldInput { id, key, lines, warehouse_id, serials } = input;
                    let input = ReturnHoldRequest::new(key, lines, warehouse_id, serials);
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
    let (receive, cancel, settle) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_transfers",
            "List goods sent from one warehouse to another. `direction: incoming`, `status: in_transit` gives what to expect; \
             `direction: outgoing`, `discrepancy: true` those where less or more arrived than was sent.",
            move |tenant: TenantContext, principal: Principal, input: ListTransfersInput| {
                let service = list.clone();
                async move {
                    let (direction, status) = transfer_filter(input.direction, input.status)?;
                    let page = newest_first(input.limit, input.cursor)?;
                    let (status, odd) = (status.as_deref(), input.discrepancy);
                    let page = service
                        .list_transfers(&tenant, &principal, direction, status, odd, &page)
                        .await?;
                    let Page { data, pagination } = page;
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
            "Send goods to another warehouse. They leave the stock at once and are in no warehouse until they are received there. Give a \
             `key`, so that the same call twice sends once.",
            move |tenant: TenantContext, principal: Principal, input: SendTransferRequest| {
                let service = send.clone();
                async move {
                    let (key, input) = input.split();
                    let row = service.send_transfer(&tenant, &principal, key, input).await?;
                    response(&service, &tenant, row).await
                }
            },
        )
        .requires(INVENTORY_WRITE),
        Tool::new(
            "receive_transfer",
            "Receive goods from another warehouse. Name the lines where less or more arrived; `more_coming: true` when the rest is still on its way.",
            move |tenant: TenantContext, principal: Principal, input: ReceiveTransferInput| {
                let service = receive.clone();
                async move {
                    let (id, mut expected) = (input.id, expected(&input.version)?);
                    if input.more_coming == Some(true) {
                        expected = Some(exact(expected)?);
                    }
                    let input = ReceiveTransferRequest {
                        lines: input.lines,
                        more_coming: input.more_coming,
                        accept_extra: input.accept_extra,
                    };
                    let input = input.into();
                    let row = service.receive_transfer(&tenant, &principal, id, input, expected);
                    let row = row.await?;
                    response(&service, &tenant, row).await
                }
            },
        )
        .requires(INVENTORY_WRITE),
        Tool::new(
            "cancel_transfer",
            "Take back goods that are on their way to another warehouse. Not when a stock count posted since then already found them on the shelf: \
             they would be in the stock twice. Refused when some of them were received: receive the rest and let a person settle it. When it answers \
             `inventory.corrected_since_sent`, let a person with `inventory.adjust` decide.",
            move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                let service = cancel.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let row = service.cancel_transfer(&tenant, &principal, input.id, false, expected);
                    let row = row.await?;
                    response(&service, &tenant, row).await
                }
            },
        )
        .requires(INVENTORY_WRITE),
        Tool::new(
            "settle_transfer",
            "Settle a transfer where less or more arrived than was sent: which missing goods were found and go back into stock, the others being lost. \
             It cannot be undone. Refused over MCP: send `POST /inventory/transfers/{id}/settle`, where a person approves what an agent asks for.",
            move |tenant: TenantContext, principal: Principal, input: SettleTransferInput| {
                let service = settle.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let input = SettleTransferRequest {
                        returned: input.returned,
                        deduct_extra: input.deduct_extra,
                        despite_correction: None,
                    };
                    let input = input.into();
                    let row = service.settle_transfer(&tenant, &principal, id, input, expected);
                    let row = row.await?;
                    response(&service, &tenant, row).await
                }
            },
        )
        .requires(INVENTORY_ADJUST)
        .requires_approval_for_agent(),
    ]
}

pub(super) fn counts(service: &Arc<InventoryService>) -> Vec<Tool> {
    let (list, get, lines) = (service.clone(), service.clone(), service.clone());
    let (start, set, post) = (service.clone(), service.clone(), service.clone());
    let (cancel, sheet) = (service.clone(), service.clone());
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
        .or_requires(INVENTORY_COUNT)
        .or_requires(INVENTORY_ADJUST)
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
        .or_requires(INVENTORY_COUNT)
        .or_requires(INVENTORY_ADJUST)
        .read_only(),
        Tool::new(
            "list_count_sheet",
            "List the lots there are to count in a stock count, by the ledger, and which were counted already.",
            move |tenant: TenantContext, principal: Principal, input: ListCountLinesInput| {
                let service = sheet.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_count_sheet(&tenant, &principal, input.id, &page);
                    let (row, page) = page.await?;
                    let sees = service.sees_stock(&tenant, &principal, &row).await?;
                    let page: Result<Page<ToCountResponse>, Error> =
                        sheet_page(&service, &tenant, page, sees).await;
                    page
                }
            },
        )
        .requires(INVENTORY_READ)
        .or_requires(INVENTORY_COUNT)
        .or_requires(INVENTORY_ADJUST)
        .read_only(),
        Tool::new(
            "list_count_lines",
            "List what was counted in a stock count, with the difference to the ledger.",
            move |tenant: TenantContext, principal: Principal, input: ListCountLinesInput| {
                let service = lines.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_count_lines(&tenant, &principal, input.id, &page);
                    let (row, page) = page.await?;
                    let sees = service.sees_ledger(&tenant, &principal, &row).await?;
                    let page: Result<Page<CountLineResponse>, Error> =
                        line_page(&service, &tenant, page, sees).await;
                    page
                }
            },
        )
        .requires(INVENTORY_READ)
        .or_requires(INVENTORY_COUNT)
        .or_requires(INVENTORY_ADJUST)
        .read_only(),
        Tool::new(
            "start_count",
            "Start a stock count in a warehouse, or at one place in it. Goods can be sold and received meanwhile. Count also what was taken off the shelf for an order \
             that has not left; and write down what came in or left before the count, or it is counted twice.",
            move |tenant: TenantContext, principal: Principal, input: StartCountRequest| {
                let service = start.clone();
                async move {
                    let (warehouse_id, input) = input.split();
                    let row = service.start_count(&tenant, &principal, warehouse_id, input);
                    Ok::<CountResponse, Error>(row.await?.into())
                }
            },
        )
        .requires(INVENTORY_COUNT)
        .or_requires(INVENTORY_ADJUST),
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
        .requires(INVENTORY_COUNT)
        .or_requires(INVENTORY_ADJUST),
        Tool::new(
            "post_count",
            "Post a stock count: the difference of every line goes into the ledger and cannot be taken back, only corrected. \
             Refused over MCP: send `POST /inventory/counts/{id}/post`, where a person approves what an agent asks for.",
            move |tenant: TenantContext, principal: Principal, input: PostCountInput| {
                let service = post.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let held = input.take_held.unwrap_or(false);
                    let reasons = reasons(input.reasons);
                    let row =
                        service.post_count(&tenant, &principal, id, held, reasons, expected);
                    Ok::<CountResponse, Error>(row.await?.into())
                }
            },
        )
        .requires(INVENTORY_ADJUST)
        .requires_approval_for_agent(),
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
