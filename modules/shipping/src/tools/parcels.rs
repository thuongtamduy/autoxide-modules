//! Tool của kiện hàng, tiền thu hộ và cập nhật từ hãng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, IdPageInput, expected, newest_first};
use crate::http::cash::{
    CheckCashCollectionRequest, CollectionListQuery, RecordCashCollectionRequest, UpdateListQuery,
};
use crate::http::parcels::{
    CancelParcelRequest, CreateParcelRequest, DeliveryStatsResponse, ParcelListQuery,
    RecordParcelStatusRequest, StatsQuery, UpdateParcelRequest, cancel_note, stats,
};
use crate::http::views::{
    CashCollectionResponse, FullParcelResponse, ParcelResponse, ParcelStepResponse,
    ParcelUpdateResponse,
};
use crate::moves::Right;
use crate::permissions::{SHIPPING_CASH, SHIPPING_READ, SHIPPING_WRITE};
use crate::service::{ShippingService, Who};

/// Which parcels to list. All given filters must match.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListParcelsInput {
    /// Only those of exactly this unit.
    org_id: Option<Uuid>,
    order_id: Option<Uuid>,
    /// `waiting`, `ready`, `picked_up`, `in_transit`, `delivered`, `failed`, `returning`, `returned`, `lost` or `cancelled`.
    status: Option<String>,
    /// Name of a connected carrier.
    carrier: Option<String>,
    /// A whole tracking code or order number.
    code: Option<String>,
    /// `true`: only those with a `problem`.
    problem: Option<bool>,
    /// `true`: only those that came back or are lost, and nobody said yet whether the goods can be sold again.
    unsettled: Option<bool>,
    /// Made at this moment or later.
    from: Option<Timestamp>,
    /// Made before this moment.
    to: Option<Timestamp>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// What to correct in a parcel.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateParcelInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    change: UpdateParcelRequest,
}

/// Where a parcel is now.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordParcelStatusInput {
    id: Uuid,
    #[schema(inline)]
    step: RecordParcelStatusRequest,
}

/// Why a parcel is not sent.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CancelParcelInput {
    id: Uuid,
    /// At most 1000 characters; only staff sees it.
    note: Option<String>,
    /// `true`: it was cancelled at the carrier already, so the carrier is not asked. Default `false`.
    cancelled_at_carrier: Option<bool>,
}

/// How a parcel nothing can bring back in line was dealt with.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloseParcelInput {
    id: Uuid,
    /// What was done, 1 to 1000 characters; only staff sees it.
    note: String,
}

/// Which parcels to count.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StatsInput {
    /// Only those of exactly this unit.
    org_id: Option<Uuid>,
    /// Made on this day (in Vietnam) or later. Default: 29 days before `to`.
    from: Option<Date>,
    /// Made on this day (in Vietnam) or earlier. Default: today.
    to: Option<Date>,
}

/// Which collections to list. All given filters must match.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCollectionsInput {
    /// Only those of exactly this unit.
    org_id: Option<Uuid>,
    /// `open`, `to_record`, `recorded`, `refused` or `void`.
    state: Option<String>,
    parcel_id: Option<Uuid>,
    /// `true`: only those somebody has to compare with the carrier.
    odd: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Cash the courier collected.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordCollectionInput {
    /// Id of the collection.
    id: Uuid,
    #[schema(inline)]
    cash: RecordCashCollectionRequest,
}

/// What came out when the cash was compared.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckCollectionInput {
    /// Id of the collection.
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    check: CheckCashCollectionRequest,
}

/// Which updates to list. All given filters must match.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListUpdatesInput {
    /// Only those of exactly this unit. Updates no parcel is known for belong to the root unit.
    org_id: Option<Uuid>,
    /// `waiting`, `applied`, `late` or `refused`.
    state: Option<String>,
    parcel_id: Option<Uuid>,
    /// `true`: only those with a `problem`, which somebody has to look at.
    problem: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

pub(super) fn parcels(service: &Arc<ShippingService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (update, history, counted) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_parcels",
            "List parcels, newest first. `problem: true` and `unsettled: true` give those somebody has to look at. Names and addresses are in the order, not here.",
            move |tenant: TenantContext, principal: Principal, input: ListParcelsInput| {
                let service = list.clone();
                async move {
                    let filter = ParcelListQuery {
                        org_id: input.org_id,
                        order_id: input.order_id,
                        status: input.status,
                        carrier: input.carrier,
                        code: input.code,
                        problem: input.problem,
                        unsettled: input.unsettled,
                        from: input.from,
                        to: input.to,
                    };
                    let (filter, page) =
                        (filter.filter()?, newest_first(input.limit, input.cursor)?);
                    let page = service.list_parcels(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<ParcelResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "get_parcel",
            "Get a parcel with the goods in it.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let view = service.get_parcel(&tenant, &principal, input.id).await?;
                    Ok::<FullParcelResponse, Error>(view.into())
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "create_parcel",
            "Pack an order: one parcel with everything in it. For a way to deliver of a connected carrier it is also booked there, which may cost money. Again for the same order: the same parcel.",
            move |tenant: TenantContext, principal: Principal, input: CreateParcelRequest| {
                let service = create.clone();
                async move {
                    let view = service.create_parcel(&tenant, &principal, &input.into()).await?;
                    Ok::<FullParcelResponse, Error>(view.into())
                }
            },
        )
        .requires(SHIPPING_WRITE)
        .idempotent(),
        Tool::new(
            "update_parcel",
            "Correct the carrier, tracking code, size or note of a parcel; what is omitted stays.",
            move |tenant: TenantContext, principal: Principal, input: UpdateParcelInput| {
                let service = update.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let (id, change) = (input.id, input.change.into());
                    let view = service.change_parcel(&tenant, &principal, id, &change, expected);
                    Ok::<FullParcelResponse, Error>(view.await?.into())
                }
            },
        )
        .requires(SHIPPING_WRITE)
        .idempotent(),
        Tool::new(
            "list_parcel_history",
            "List the journey of a parcel (`id`), newest first.",
            move |tenant: TenantContext, principal: Principal, input: IdPageInput| {
                let service = history.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_history(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<ParcelStepResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "get_stats",
            "Get how deliveries went: parcels by status, how many came back, how long a delivery takes on average.",
            move |tenant: TenantContext, principal: Principal, input: StatsInput| {
                let service = counted.clone();
                async move {
                    let query = StatsQuery { org_id: input.org_id, from: input.from, to: input.to };
                    let answer = stats(&service, &tenant, &principal, query).await?;
                    Ok::<DeliveryStatsResponse, Error>(answer)
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
    ]
}

pub(super) fn steps(service: &Arc<ShippingService>) -> Vec<Tool> {
    let (record, cancel) = (service.clone(), service.clone());
    let (book, retry, close) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "record_parcel_status",
            "Record where a parcel is. The order follows: goods leave the warehouse when it is picked up, a delivery makes the tax of that day final, goods that come back (`returned`, `lost`) close the order.",
            move |tenant: TenantContext, principal: Principal, input: RecordParcelStatusInput| {
                let service = record.clone();
                async move {
                    let (id, said) = (input.id, input.step.into());
                    let parcel = service.record_status(&tenant, &principal, id, &said).await?;
                    Ok::<ParcelResponse, Error>(parcel.into())
                }
            },
        )
        .requires(SHIPPING_WRITE)
        .destructive(),
        Tool::new(
            "cancel_parcel",
            "Cancel a parcel that has not left, and its booking at the carrier. The order stays.",
            move |tenant: TenantContext, principal: Principal, input: CancelParcelInput| {
                let service = cancel.clone();
                async move {
                    let id = input.id;
                    let input = CancelParcelRequest {
                        note: input.note,
                        cancelled_at_carrier: input.cancelled_at_carrier,
                    };
                    let note = cancel_note(&input)?;
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &SHIPPING_WRITE);
                    let outside = input.cancelled_at_carrier.unwrap_or(false);
                    let parcel = service
                        .cancel_parcel(&tenant, &who, right, id, note.as_deref(), outside)
                        .await?;
                    Ok::<ParcelResponse, Error>(parcel.into())
                }
            },
        )
        .requires(SHIPPING_WRITE)
        .destructive()
        .idempotent(),
        Tool::new(
            "book_parcel",
            "Book a parcel at its carrier again, after the carrier refused it and what it did not like was corrected.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = book.clone();
                async move {
                    let parcel = service.book_again(&tenant, &principal, input.id).await?;
                    Ok::<ParcelResponse, Error>(parcel.into())
                }
            },
        )
        .requires(SHIPPING_WRITE)
        .idempotent(),
        Tool::new(
            "retry_parcel",
            "Bring the order of a parcel with a `problem` up to date, once the cause is removed.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = retry.clone();
                async move {
                    let who = Who::staff(&principal);
                    let right = Right::Staff(&principal, &SHIPPING_WRITE);
                    let parcel = service.retry(&tenant, &who, right, input.id).await?;
                    Ok::<ParcelResponse, Error>(parcel.into())
                }
            },
        )
        .requires(SHIPPING_WRITE)
        .idempotent(),
        Tool::new(
            "close_parcel",
            "Close a parcel that was delivered for a cancelled order, or that is over here while the carrier took or delivered it, once somebody dealt with it. No status, stock or money changes.",
            move |tenant: TenantContext, principal: Principal, input: CloseParcelInput| {
                let service = close.clone();
                async move {
                    let (id, note) = (input.id, &input.note);
                    let parcel = service.close_parcel(&tenant, &principal, id, note).await?;
                    Ok::<ParcelResponse, Error>(parcel.into())
                }
            },
        )
        .requires(SHIPPING_WRITE)
        .idempotent(),
    ]
}

pub(super) fn cash(service: &Arc<ShippingService>) -> Vec<Tool> {
    let (list, get, record) = (service.clone(), service.clone(), service.clone());
    let (check, updates) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_collections",
            "List cash of parcels paid on delivery, newest first. `odd: true` gives those somebody has to compare with the carrier.",
            move |tenant: TenantContext, principal: Principal, input: ListCollectionsInput| {
                let service = list.clone();
                async move {
                    let filter = CollectionListQuery {
                        org_id: input.org_id,
                        state: input.state,
                        parcel_id: input.parcel_id,
                        odd: input.odd,
                    };
                    let (filter, page) =
                        (filter.filter()?, newest_first(input.limit, input.cursor)?);
                    let page = service.list_cash(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<CashCollectionResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "get_collection",
            "Get the cash of a parcel, by the id of the collection.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let row = service.get_cash(&tenant, &principal, input.id).await?;
                    Ok::<CashCollectionResponse, Error>(row.into())
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "record_collection",
            "Record the cash collected for a parcel: it becomes a payment of the order. For couriers of the shop, or a carrier that does not report it.",
            move |tenant: TenantContext, principal: Principal, input: RecordCollectionInput| {
                let service = record.clone();
                async move {
                    let (id, collected, at) = (input.id, input.cash.collected_minor, input.cash.at);
                    let row = service.record_cash(&tenant, &principal, id, collected, at).await?;
                    Ok::<CashCollectionResponse, Error>(row.into())
                }
            },
        )
        .requires(SHIPPING_CASH)
        .requires_approval_for_agent(),
        Tool::new(
            "check_collection",
            "Close a difference in the cash of a parcel after it was compared with the carrier. No amount changes.",
            move |tenant: TenantContext, principal: Principal, input: CheckCollectionInput| {
                let service = check.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let (id, note) = (input.id, &input.check.note);
                    let row = service.check_cash(&tenant, &principal, id, note, expected).await?;
                    Ok::<CashCollectionResponse, Error>(row.into())
                }
            },
        )
        .requires(SHIPPING_CASH)
        .idempotent(),
        Tool::new(
            "list_updates",
            "List what carriers and imported files said, newest first. `state: refused` gives what changed nothing, `problem: true` what somebody has to look at, and why.",
            move |tenant: TenantContext, principal: Principal, input: ListUpdatesInput| {
                let service = updates.clone();
                async move {
                    let filter = UpdateListQuery {
                        org_id: input.org_id,
                        state: input.state,
                        parcel_id: input.parcel_id,
                        problem: input.problem,
                    };
                    let (filter, page) =
                        (filter.filter()?, newest_first(input.limit, input.cursor)?);
                    let page = service.list_updates(&tenant, &principal, &filter, &page).await?;
                    Ok::<Page<ParcelUpdateResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
    ]
}
