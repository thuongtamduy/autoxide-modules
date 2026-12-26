//! Tool của cách giao, bảng phí, vùng, nơi gửi hàng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::{DoneOutput, IdInput, IdPageInput, UnitPageInput, VersionedInput};
use super::{expected, natural, newest_first};
use crate::http::carriers::{self, CarrierResponse};
use crate::http::offers::{
    CreateDeliveryServiceRequest, CreateDeliveryTariffRequest, DeliveryServiceRequest,
    DeliveryServiceResponse, DeliveryTariffResponse, QuoteDeliveryRequest, QuoteDeliveryResponse,
    full, quoted,
};
use crate::http::zones::{
    CreateDeliveryZoneRequest, DeliveryZoneRequest, DeliveryZoneResponse, ParcelSenderRequest,
    ParcelSenderResponse,
};
use crate::permissions::{SHIPPING_MANAGE, SHIPPING_READ};
use crate::service::ShippingService;

/// The way to deliver as it should be; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateServiceInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    service: DeliveryServiceRequest,
}

/// What a unit says about a way to deliver of a unit above it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SwitchServiceInput {
    /// Id of the way to deliver.
    id: Uuid,
    /// Id of the unit.
    org_id: Uuid,
    /// `true` or `false`: on or off at this unit and those below that say nothing. `null` or omitted: like the unit above.
    active: Option<bool>,
}

/// A new fee table.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateTariffInput {
    /// Id of the way to deliver.
    id: Uuid,
    #[schema(inline)]
    tariff: CreateDeliveryTariffRequest,
}

/// The fee table to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteTariffInput {
    /// Id of the way to deliver.
    id: Uuid,
    tariff_id: Uuid,
}

/// The zone as it should be; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateZoneInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    zone: DeliveryZoneRequest,
}

/// The unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitInput {
    org_id: Uuid,
}

/// The sender address as it should be.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetSenderInput {
    org_id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    /// `null` or omitted: nothing of its own, use the one of the nearest unit above.
    #[schema(inline)]
    sender: Option<ParcelSenderRequest>,
}

pub(super) fn services(service: &Arc<ShippingService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (update, delete, switch) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_services",
            "List ways to deliver, in the order buyers see them.",
            move |tenant: TenantContext, principal: Principal, input: UnitPageInput| {
                let service = list.clone();
                async move {
                    let page = natural(input.limit, input.cursor)?;
                    let page = service.list_services(&tenant, &principal, input.org_id, &page);
                    Ok::<Page<DeliveryServiceResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "get_service",
            "Get a way to deliver, with the units that turned it on or off for themselves.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let row = service.get_service(&tenant, &principal, input.id).await?;
                    full(&service, &tenant, &principal, row).await
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "create_service",
            "Add a way to deliver. Buyers are offered it once it has a fee table (`create_tariff`) or asks its carrier for the fee.",
            move |tenant: TenantContext, principal: Principal, input: CreateDeliveryServiceRequest| {
                let service = create.clone();
                async move {
                    let (org, input) = (input.org_id, input.service.into());
                    let row = service.create_service(&tenant, &principal, org, input).await?;
                    Ok::<DeliveryServiceResponse, Error>(row.into())
                }
            },
        )
        .requires(SHIPPING_MANAGE),
        Tool::new(
            "update_service",
            "Change a way to deliver; it replaces what is there. Orders and parcels keep the name and fee they had.",
            move |tenant: TenantContext, principal: Principal, input: UpdateServiceInput| {
                let service = update.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let (id, input) = (input.id, input.service.into());
                    let row = service.update_service(&tenant, &principal, id, input, expected);
                    Ok::<DeliveryServiceResponse, Error>(row.await?.into())
                }
            },
        )
        .requires(SHIPPING_MANAGE)
        .idempotent(),
        Tool::new(
            "delete_service",
            "Delete a way to deliver, with its fee tables. To stop offering it and keep them as a record, turn it off instead.",
            move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                let service = delete.clone();
                async move {
                    let expected = expected(&input.version)?;
                    service.delete_service(&tenant, &principal, input.id, expected).await?;
                    Ok::<Deleted, Error>(Deleted::new(input.id))
                }
            },
        )
        .requires(SHIPPING_MANAGE)
        .destructive(),
        Tool::new(
            "switch_service",
            "Turn a way to deliver on or off for a unit, and for the units below it that say nothing.",
            move |tenant: TenantContext, principal: Principal, input: SwitchServiceInput| {
                let service = switch.clone();
                async move {
                    let (id, org, active) = (input.id, input.org_id, input.active);
                    service.switch_service(&tenant, &principal, id, org, active).await?;
                    Ok::<DoneOutput, Error>(DoneOutput { done: true })
                }
            },
        )
        .requires(SHIPPING_MANAGE)
        .idempotent(),
    ]
}

pub(super) fn tariffs(service: &Arc<ShippingService>) -> Vec<Tool> {
    let (list, create) = (service.clone(), service.clone());
    let (delete, quote) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_tariffs",
            "List the fee tables of a way to deliver (`id`), the one made last first. `in_force` marks the one that applies now.",
            move |tenant: TenantContext, principal: Principal, input: IdPageInput| {
                let service = list.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_tariffs(&tenant, &principal, input.id, &page).await?;
                    Ok::<Page<DeliveryTariffResponse>, Error>(page.map(Into::into))
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "create_tariff",
            "Add a fee table to a way to deliver. It replaces the one before from `starts_at` on; that one stays as a record.",
            move |tenant: TenantContext, principal: Principal, input: CreateTariffInput| {
                let service = create.clone();
                async move {
                    let (id, input) = (input.id, input.tariff.into());
                    let view = service.create_tariff(&tenant, &principal, id, input).await?;
                    Ok::<DeliveryTariffResponse, Error>(view.into())
                }
            },
        )
        .requires(SHIPPING_MANAGE),
        Tool::new(
            "delete_tariff",
            "Delete a fee table that has not started.",
            move |tenant: TenantContext, principal: Principal, input: DeleteTariffInput| {
                let service = delete.clone();
                async move {
                    let (id, tariff) = (input.id, input.tariff_id);
                    service.delete_tariff(&tenant, &principal, id, tariff).await?;
                    Ok::<Deleted, Error>(Deleted::new(tariff))
                }
            },
        )
        .requires(SHIPPING_MANAGE)
        .destructive(),
        Tool::new(
            "quote_delivery",
            "Try what delivery would cost: the same answer buyers get at checkout, and why a way to deliver is not offered.",
            move |tenant: TenantContext, principal: Principal, input: QuoteDeliveryRequest| {
                let service = quote.clone();
                async move {
                    let answer = quoted(&service, &tenant, &principal, input).await?;
                    Ok::<QuoteDeliveryResponse, Error>(answer)
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
    ]
}

pub(super) fn zones(service: &Arc<ShippingService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    let (update, delete) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_zones",
            "List delivery zones: the provinces and communes that share a fee. Newest first.",
            move |tenant: TenantContext, principal: Principal, input: UnitPageInput| {
                let service = list.clone();
                async move {
                    let page = newest_first(input.limit, input.cursor)?;
                    let page = service.list_zones(&tenant, &principal, input.org_id, &page);
                    Ok::<Page<DeliveryZoneResponse>, Error>(page.await?.map(Into::into))
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "get_zone",
            "Get a delivery zone.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let view = service.get_zone(&tenant, &principal, input.id).await?;
                    Ok::<DeliveryZoneResponse, Error>(view.into())
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "create_zone",
            "Add a delivery zone. Fee tables name it by its id.",
            move |tenant: TenantContext, principal: Principal, input: CreateDeliveryZoneRequest| {
                let service = create.clone();
                async move {
                    let (org, zone) = (input.org_id, input.zone.into());
                    let view = service.create_zone(&tenant, &principal, org, zone).await?;
                    Ok::<DeliveryZoneResponse, Error>(view.into())
                }
            },
        )
        .requires(SHIPPING_MANAGE),
        Tool::new(
            "update_zone",
            "Change a delivery zone; it replaces what is there. Every fee table that uses it follows at once.",
            move |tenant: TenantContext, principal: Principal, input: UpdateZoneInput| {
                let service = update.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let (id, zone) = (input.id, input.zone.into());
                    let view = service.update_zone(&tenant, &principal, id, zone, expected);
                    Ok::<DeliveryZoneResponse, Error>(view.await?.into())
                }
            },
        )
        .requires(SHIPPING_MANAGE)
        .idempotent(),
        Tool::new(
            "delete_zone",
            "Delete a delivery zone no fee table uses.",
            move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                let service = delete.clone();
                async move {
                    let expected = expected(&input.version)?;
                    service.delete_zone(&tenant, &principal, input.id, expected).await?;
                    Ok::<Deleted, Error>(Deleted::new(input.id))
                }
            },
        )
        .requires(SHIPPING_MANAGE)
        .destructive(),
    ]
}

pub(super) fn shops(service: &Arc<ShippingService>) -> Vec<Tool> {
    let (get, set, carriers) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "get_sender",
            "Get where a unit sends goods from: what it set itself, and the address in use.",
            move |tenant: TenantContext, principal: Principal, input: UnitInput| {
                let service = get.clone();
                async move {
                    let view = service.sender_of(&tenant, &principal, input.org_id).await?;
                    Ok::<ParcelSenderResponse, Error>(view.into())
                }
            },
        )
        .requires(SHIPPING_READ)
        .read_only(),
        Tool::new(
            "set_sender",
            "Set where a unit sends goods from. Carriers collect parcels there and work out their fees from there.",
            move |tenant: TenantContext, principal: Principal, input: SetSenderInput| {
                let service = set.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let (org, sender) = (input.org_id, input.sender.map(Into::into));
                    let view = service.set_sender(&tenant, &principal, org, sender, expected);
                    Ok::<ParcelSenderResponse, Error>(view.await?.into())
                }
            },
        )
        .requires(SHIPPING_MANAGE)
        .idempotent(),
        Tool::new(
            "list_carriers",
            "List the carriers this server is connected to, whether the shop set up its account there, and the address each sends updates to.",
            move |tenant: TenantContext, principal: Principal, input: UnitPageInput| {
                let service = carriers.clone();
                async move {
                    let page = natural(input.limit, input.cursor)?;
                    let org = input.org_id;
                    let page = carriers::listed(&service, &tenant, &principal, org, &page).await?;
                    Ok::<Page<CarrierResponse>, Error>(page)
                }
            },
        )
        .requires(SHIPPING_MANAGE)
        .read_only(),
    ]
}
