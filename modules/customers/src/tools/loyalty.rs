//! Chương trình khách hàng thường xuyên: quy tắc, hội viên, điểm, hạng. Không có tool cho nhập số dư từ file (file có email, số điện thoại của nhiều người; và mỗi dòng là một lần cho điểm, mà
//! agent cho điểm thì phải có người duyệt).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, OfCustomerInput, VersionInput};
use crate::http::loyalty::{LoyaltyReportResponse, LoyaltyVersionRequest, LoyaltyVersionResponse};
use crate::http::members::{
    LoyaltyMemberResponse, LoyaltyMembershipResponse, PointsEntryResponse, TierChangeResponse,
};
use crate::loyalty::joining::Joining;
use crate::loyalty::members::Adjustment;
use crate::loyalty::tiers::TierChoice;
use crate::permissions::{CUSTOMERS_READ, CUSTOMERS_WRITE, LOYALTY_ADJUST, LOYALTY_MANAGE};
use crate::service::CustomerService;

/// Nothing to say.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct NoInput {}

/// A page of a list, newest first.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    /// How many to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// Which members to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct ListMembersInput {
    /// Only members of this tier.
    tier_id: Option<Uuid>,
    /// Only customers of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
    /// How many to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Rules that did not start yet, as they should be: all of them.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct UpdateVersionInput {
    /// Id of the rules.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed them since: `precondition_failed`.
    version: String,
    #[schema(inline)]
    rules: LoyaltyVersionRequest,
}

/// A customer who joins.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct EnrolInput {
    /// Id of the customer.
    id: Uuid,
    /// `true`: the customer read the terms and agreed.
    agreed: bool,
    /// Birth date, `YYYY-MM-DD`: required to join unless their profile has it. Used once to work out their age, and not kept.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    birth_date: Option<Date>,
    /// Number of an identity paper: required to join when the shop collects it.
    #[schema(extensions(("x-data-class" = json!("sensitive"))))]
    identity_number: Option<String>,
}

/// A change of points by hand.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct AdjustInput {
    /// Id of the customer.
    id: Uuid,
    /// Your own key of this change, 1 to 100 characters. The same key again changes nothing more.
    key: String,
    /// Points to add; negative: to take, at most what the customer has.
    points: i64,
    /// `correction`, `goodwill`, `compensation` or `other`.
    reason: String,
    /// Why, for the shop, 1 to 500 characters. The customer may ask to read it.
    note: String,
}

/// The tier to give.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
struct SetTierInput {
    /// Id of the customer.
    id: Uuid,
    /// Omitted: take back the tier staff gave. The customer keeps the tier their purchases reached, until its own day.
    tier_id: Option<Uuid>,
    /// Kept until the end of this day; required with a tier.
    until: Option<Date>,
    /// Why, for the shop, 1 to 500 characters. The customer may ask to read it.
    note: String,
}

/// Quy tắc của chương trình.
pub(super) fn rules(service: &Arc<CustomerService>) -> Vec<Tool> {
    let list = service.clone();
    let create = service.clone();
    let get = service.clone();
    let update = service.clone();
    let delete = service.clone();
    let report = service.clone();
    vec![
        Tool::new(
            "list_loyalty_versions",
            "List the rules of the loyalty programme: past, present and planned, last written first.",
            move |tenant: TenantContext, _: Principal, input: ListInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let found = service.list_versions(&tenant, &page).await?;
                    Ok::<Page<LoyaltyVersionResponse>, Error>(
                        found.map(LoyaltyVersionResponse::from),
                    )
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "create_loyalty_version",
            "Write rules of the loyalty programme for a day to come: how points are earned and used, and the tiers. From that day they cannot be changed. Waits for a person's approval.",
            move |tenant: TenantContext, principal: Principal, input: LoyaltyVersionRequest| {
                let service = create.clone();
                async move {
                    let rules = service.create_version(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(LoyaltyVersionResponse::from(rules))
                }
            },
        )
        .requires(LOYALTY_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "get_loyalty_version",
            "Get rules of the loyalty programme.",
            move |tenant: TenantContext, _: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let rules = service.get_version(&tenant, input.id).await?;
                    Ok::<_, Error>(LoyaltyVersionResponse::from(rules))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "update_loyalty_version",
            "Change rules that did not start yet; send all of them, with the `version` you read. Waits for a person's approval.",
            move |tenant: TenantContext, principal: Principal, input: UpdateVersionInput| {
                let service = update.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let (id, rules) = (input.id, input.rules.into());
                    let rules =
                        service.update_version(&tenant, &principal, id, rules, expected).await?;
                    Ok::<_, Error>(LoyaltyVersionResponse::from(rules))
                }
            },
        )
        .idempotent()
        .requires(LOYALTY_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "delete_loyalty_version",
            "Delete rules that did not start yet; the rules before them go on. Waits for a person's approval.",
            move |tenant: TenantContext, principal: Principal, input: VersionInput| {
                let service = delete.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    service.delete_version(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(LOYALTY_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "get_loyalty_report",
            "Get the loyalty programme in numbers: members per tier, points not used yet, how much of the goods points paid, and the most the law allows.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = report.clone();
                async move {
                    let found = service.loyalty_report(&tenant, &principal).await?;
                    Ok::<_, Error>(LoyaltyReportResponse::from(found))
                }
            },
        )
        .idempotent()
        .requires(LOYALTY_MANAGE),
    ]
}

/// Hội viên, điểm, hạng.
pub(super) fn members(service: &Arc<CustomerService>) -> Vec<Tool> {
    let list = service.clone();
    let get = service.clone();
    let enrol = service.clone();
    let end = service.clone();
    let points = service.clone();
    let adjust = service.clone();
    let tier = service.clone();
    let changes = service.clone();
    vec![
        Tool::new(
            "list_members",
            "List the members of the loyalty programme with their points and tier (personal data).",
            move |tenant: TenantContext, principal: Principal, input: ListMembersInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None).page()?;
                    let (tier, org) = (input.tier_id, input.org_id);
                    let found = service.list_members(&tenant, &principal, tier, org, &page).await?;
                    Ok::<Page<LoyaltyMemberResponse>, Error>(found.map(LoyaltyMemberResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "get_customer_membership",
            "Get the points and tier of a customer (personal data).",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let found = service.member(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(LoyaltyMembershipResponse::from(found))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "enrol_customer",
            "Let a customer who read the terms and agreed join the loyalty programme.",
            move |tenant: TenantContext, principal: Principal, input: EnrolInput| {
                let service = enrol.clone();
                async move {
                    let EnrolInput { id, agreed, birth_date, identity_number } = input;
                    let joining = Joining { agreed, birth_date, identity_number };
                    let found = service.enrol(&tenant, &principal, id, joining).await?;
                    Ok::<_, Error>(LoyaltyMembershipResponse::from(found))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_WRITE),
        Tool::new(
            "end_customer_membership",
            "End the membership of a customer who asked for it: all their points are lost for good. Waits for a person's approval.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = end.clone();
                async move {
                    service.dismiss(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .destructive()
        .requires(LOYALTY_ADJUST)
        .requires_approval_for_agent(),
        Tool::new(
            "list_customer_points",
            "List what happened to the points of a customer (personal data), newest first.",
            move |tenant: TenantContext, principal: Principal, input: OfCustomerInput| {
                let service = points.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let id = input.customer_id;
                    let found = service.points_of(&tenant, &principal, id, &page).await?;
                    Ok::<Page<PointsEntryResponse>, Error>(found.map(PointsEntryResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
        Tool::new(
            "adjust_customer_points",
            "Add or take points of a customer by hand, with a reason. Safe to repeat with the same `key`. Waits for a person's approval.",
            move |tenant: TenantContext, principal: Principal, input: AdjustInput| {
                let service = adjust.clone();
                async move {
                    let AdjustInput { id, key, points, reason, note } = input;
                    let wanted = Adjustment { key, points, reason, note };
                    let line = service.adjust_points(&tenant, &principal, id, &wanted).await?;
                    Ok::<_, Error>(PointsEntryResponse::from(line))
                }
            },
        )
        .idempotent()
        .requires(LOYALTY_ADJUST)
        .requires_approval_for_agent(),
        Tool::new(
            "set_customer_tier",
            "Give a customer a tier until a day, or take back what staff gave, with a reason. Waits for a person's approval.",
            move |tenant: TenantContext, principal: Principal, input: SetTierInput| {
                let service = tier.clone();
                async move {
                    let SetTierInput { id, tier_id, until, note } = input;
                    let wanted = TierChoice { tier_id, until, note };
                    let found = service.choose_tier(&tenant, &principal, id, &wanted).await?;
                    Ok::<_, Error>(LoyaltyMembershipResponse::from(found))
                }
            },
        )
        .idempotent()
        .requires(LOYALTY_ADJUST)
        .requires_approval_for_agent(),
        Tool::new(
            "list_customer_tier_changes",
            "List the changes of tier of a customer (personal data), newest first.",
            move |tenant: TenantContext, principal: Principal, input: OfCustomerInput| {
                let service = changes.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let id = input.customer_id;
                    let found = service.tier_changes_of(&tenant, &principal, id, &page).await?;
                    Ok::<Page<TierChangeResponse>, Error>(found.map(TierChangeResponse::from))
                }
            },
        )
        .idempotent()
        .requires(CUSTOMERS_READ),
    ]
}
