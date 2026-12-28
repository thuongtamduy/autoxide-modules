//! Hội viên của chương trình khách hàng thường xuyên: nhân viên xem, cho tham gia, điều chỉnh; và phần của chính người mua (`/me/membership`, `/me/points`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, NoStore, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::loyalty::balances::{BalancesInput, BalancesOutcome, Missed};
use crate::loyalty::entity::{Entry, Member, TierChange};
use crate::loyalty::joining::Joining;
use crate::loyalty::members::{Adjustment, Membership};
use crate::loyalty::tiers::TierChoice;
use crate::permissions::{CUSTOMERS_READ, CUSTOMERS_WRITE, LOYALTY_ADJUST};
use crate::service::CustomerService;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![
        get_my_membership,
        join_loyalty,
        leave_loyalty,
        list_my_points,
        list_members,
        get_customer_membership,
        enrol_customer,
        end_customer_membership,
        list_customer_points,
        adjust_customer_points,
        set_customer_tier,
        list_customer_tier_changes,
        import_points
    ]
    .with_state(service)
}

/// Which members to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct MemberListQuery {
    /// Only members of this tier.
    tier_id: Option<Uuid>,
    /// Only customers of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
}

/// A member in a list.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LoyaltyMemberResponse {
    customer_id: Uuid,
    joined_at: Timestamp,
    /// `self`, `staff` or `import`.
    joined_via: String,
    /// Their balance; below 0 when they owe points: goods whose points they used came back.
    points: i64,
    tier_id: Option<Uuid>,
    tier_until: Option<Date>,
}

impl From<Member> for LoyaltyMemberResponse {
    fn from(row: Member) -> Self {
        LoyaltyMemberResponse {
            customer_id: row.customer_id,
            joined_at: row.joined_at,
            joined_via: row.joined_via,
            points: row.points,
            tier_id: row.tier_id,
            tier_until: row.tier_until,
        }
    }
}

/// The tier of a member.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MemberTierResponse {
    tier_id: Uuid,
    #[schema(example = "Gold")]
    name: String,
    name_en: Option<String>,
    since: Option<Timestamp>,
    /// Kept at least until this day, as long as the programme has this tier: rules that start after the announced end (`ends_on`) may have other tiers.
    until: Option<Date>,
    earn_percent: i32,
    benefits: Option<String>,
    benefits_en: Option<String>,
}

/// The tier above, and what is missing.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct NextTierResponse {
    tier_id: Uuid,
    name: String,
    name_en: Option<String>,
    threshold: i64,
    /// Still needed within the months the programme looks at: money or points, as `tier_basis` says.
    missing: i64,
}

/// Taking part in the loyalty programme.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct LoyaltyMembershipResponse {
    customer_id: Uuid,
    joined_at: Timestamp,
    /// Name of the programme; `null`: there is none now.
    program: Option<String>,
    program_en: Option<String>,
    /// Points to use; below 0: points were used, and the goods that earned them came back.
    points: i64,
    /// What they can take off orders. Points are not money: they are never paid out.
    worth_minor: i64,
    currency: Option<String>,
    /// The points that expire first, and the last day they can be used.
    expiring_points: Option<i64>,
    expiring_on: Option<Date>,
    /// `null`: no tier.
    #[schema(inline)]
    tier: Option<MemberTierResponse>,
    /// The tier the shop gave by hand, and its last day; `null`: none. `tier` is the higher of this one and the one
    /// their purchases reached.
    given_tier_id: Option<Uuid>,
    given_until: Option<Date>,
    #[schema(inline)]
    next_tier: Option<NextTierResponse>,
    /// `spend` or `points`: what tiers look at.
    tier_basis: Option<String>,
    /// How much of that the member has in the last `tier_months` months.
    measured: i64,
    tier_months: Option<i32>,
    /// Whether they are old enough for alcohol. Beer earns no points, and points cannot pay for it, unless this is `true`; `null`:
    /// their age was never asked, send `birth_date`.
    adult: Option<bool>,
    /// `true`: the shop collects the number of an identity paper, and this member has not given it yet. Ask for it.
    identity_number_missing: bool,
    /// The last characters of the identity paper they gave, if any.
    #[schema(extensions(("x-data-class" = json!("sensitive"))))]
    identity_number_end: Option<String>,
}

impl From<Membership> for LoyaltyMembershipResponse {
    fn from(found: Membership) -> Self {
        let tier = found.tier().map(|tier| MemberTierResponse {
            tier_id: tier.tier_id,
            name: tier.name.clone(),
            name_en: tier.name_en.clone(),
            since: found.member.tier_since,
            until: found.member.tier_until,
            earn_percent: tier.earn_percent,
            benefits: tier.benefits.clone(),
            benefits_en: tier.benefits_en.clone(),
        });
        let next_tier = found.next_tier().map(|tier| NextTierResponse {
            tier_id: tier.tier_id,
            name: tier.name.clone(),
            name_en: tier.name_en.clone(),
            threshold: tier.threshold,
            missing: (tier.threshold - found.measured).max(0),
        });
        let given = found.given();
        let version = found.rules.as_ref().map(|rules| &rules.version);
        let today = crate::law::today();
        LoyaltyMembershipResponse {
            customer_id: found.member.customer_id,
            joined_at: found.member.joined_at,
            program: version.map(|version| version.name.clone()),
            program_en: version.and_then(|version| version.name_en.clone()),
            points: found.member.points,
            worth_minor: found.worth_minor,
            currency: version.map(|version| version.currency.clone()),
            expiring_points: found.next_expiry.map(|(_, points)| points),
            expiring_on: found.next_expiry.map(|(day, _)| day),
            tier,
            given_tier_id: given.tier,
            given_until: given.until,
            next_tier,
            tier_basis: version.map(|version| version.tier_basis.clone()),
            measured: found.measured,
            tier_months: version.map(|version| version.tier_months),
            adult: found.member.adult_on.map(|from| from <= today),
            identity_number_missing: found.lacks_identity,
            identity_number_end: found.member.identity_end,
        }
    }
}

/// A line of the ledger of points.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PointsEntryResponse {
    id: Uuid,
    /// `earn`: from a completed order. `reverse`: taken back, goods returned or the order no longer paid. `spend`: used on an order. `refund`: used points that came
    /// back. `expire`. `adjust`: changed by staff. `import`: brought over from another system. `convert`: a debt settled with points of another value. `forfeit`: lost on
    /// leaving.
    kind: String,
    /// Added; negative: taken. An old order that changes is worked out again from its first day, so `expire`, `forfeit` and `convert` can also give points back.
    points: i64,
    order_id: Option<Uuid>,
    /// Last day the added points can be used; `null`: they never expire, the line takes points, or it corrects what was lost before (`expire`, `forfeit`, `convert`).
    expires_on: Option<Date>,
    /// Of an adjustment: `correction`, `goodwill`, `compensation` or `other`.
    reason: Option<String>,
    /// What staff wrote about it. Never shown to the buyer.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    note: Option<String>,
    created_by: Option<Uuid>,
    created_at: Timestamp,
}

impl From<Entry> for PointsEntryResponse {
    fn from(row: Entry) -> Self {
        PointsEntryResponse {
            id: row.id,
            kind: row.kind,
            points: row.points,
            order_id: row.order_id,
            expires_on: row.expires_on,
            reason: row.reason,
            note: row.note,
            created_by: row.created_by,
            created_at: row.created_at,
        }
    }
}

/// A line of your points.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MyPointsEntryResponse {
    id: Uuid,
    /// `earn`, `reverse`, `spend`, `refund`, `expire`, `adjust`, `import`, `convert` or `forfeit`.
    kind: String,
    /// Added; negative: taken. An old order that changes is worked out again from its first day, so `expire`, `forfeit` and `convert` can also give points back.
    points: i64,
    order_id: Option<Uuid>,
    /// Last day the added points can be used.
    expires_on: Option<Date>,
    created_at: Timestamp,
}

impl From<Entry> for MyPointsEntryResponse {
    // Ghi chú, lý do, người làm CỐ Ý không có ở đây: việc nội bộ của cửa hàng.
    fn from(row: Entry) -> Self {
        MyPointsEntryResponse {
            id: row.id,
            kind: row.kind,
            points: row.points,
            order_id: row.order_id,
            expires_on: row.expires_on,
            created_at: row.created_at,
        }
    }
}

/// A change of tier.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TierChangeResponse {
    id: Uuid,
    from_tier_id: Option<Uuid>,
    from_name: Option<String>,
    to_tier_id: Option<Uuid>,
    to_name: Option<String>,
    /// `reached`, `not_kept`, `staff`, `merged` (two records of one customer), `removed` (the tier is no longer in the rules) or `left`.
    cause: String,
    /// What the member had when it was decided: money or points.
    measured: Option<i64>,
    until: Option<Date>,
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    note: Option<String>,
    created_by: Option<Uuid>,
    created_at: Timestamp,
}

impl From<TierChange> for TierChangeResponse {
    fn from(row: TierChange) -> Self {
        TierChangeResponse {
            id: row.id,
            from_tier_id: row.from_tier,
            from_name: row.from_name,
            to_tier_id: row.to_tier,
            to_name: row.to_name,
            cause: row.cause,
            measured: row.measured,
            until: row.until,
            note: row.note,
            created_by: row.created_by,
            created_at: row.created_at,
        }
    }
}

/// Joining the programme.
#[derive(Debug, Clone, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct JoinLoyaltyRequest {
    /// `true`: the terms (`GET /customers/public/loyalty`) were read and accepted. Say there that purchases are counted for points and tiers.
    pub(crate) agreed: bool,
    /// Required to join, unless their profile has it: a person under `min_age` of the programme cannot join. Used once to work out
    /// their age, and not kept.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    pub(crate) birth_date: Option<Date>,
    /// Number of an identity paper, 6 to 20 letters and digits. Required to join when the shop collects it
    /// (`identity_number_required` of the programme), refused when it does not. Kept encrypted; only its end is ever shown.
    #[schema(extensions(("x-data-class" = json!("sensitive"))))]
    pub(crate) identity_number: Option<String>,
}

impl From<JoinLoyaltyRequest> for Joining {
    fn from(input: JoinLoyaltyRequest) -> Self {
        let JoinLoyaltyRequest { agreed, birth_date, identity_number } = input;
        Joining { agreed, birth_date, identity_number }
    }
}

/// A change of points by hand.
#[derive(Debug, Clone, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AdjustPointsRequest {
    /// Your own key of this change, 1 to 100 letters, digits, `-`, `_`, `.` and `:`. The same key again changes nothing more.
    #[schema(example = "ticket-1042")]
    pub(crate) key: String,
    /// Points to add; negative: to take, at most what the customer has.
    #[schema(example = 200)]
    pub(crate) points: i64,
    /// `correction`, `goodwill`, `compensation` or `other`.
    #[schema(example = "compensation")]
    pub(crate) reason: String,
    /// Why, for the shop, 1 to 500 characters. The customer may ask to read it.
    pub(crate) note: String,
}

impl From<AdjustPointsRequest> for Adjustment {
    fn from(input: AdjustPointsRequest) -> Self {
        let AdjustPointsRequest { key, points, reason, note } = input;
        Adjustment { key, points, reason, note }
    }
}

/// The tier to give.
#[derive(Debug, Clone, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCustomerTierRequest {
    /// `null`: take back the tier staff gave. The customer keeps the tier their purchases reached, until its own day.
    pub(crate) tier_id: Option<Uuid>,
    /// Kept until the end of this day; required with a tier.
    pub(crate) until: Option<Date>,
    /// Why, for the shop, 1 to 500 characters. The customer may ask to read it.
    pub(crate) note: String,
}

impl From<SetCustomerTierRequest> for TierChoice {
    fn from(input: SetCustomerTierRequest) -> Self {
        let SetCustomerTierRequest { tier_id, until, note } = input;
        TierChoice { tier_id, until, note }
    }
}

/// Balances from another system.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportPointsRequest {
    /// The text of the CSV file: a line with the column names `customer` and `points`, then one customer per line, at most 2000. `customer`: their id, whole email address
    /// or whole phone number.
    #[schema(example = "customer,points\n0912345678,1200")]
    csv: String,
    /// Your own name of this file: sending it again under the same name adds nothing twice.
    #[schema(example = "old-cards-2026-08")]
    key: String,
    /// Where the balances come from, 1 to 500 characters; kept with each line.
    note: String,
    /// `true`: customers who do not take part yet join now. Only for people who agreed to the terms of this programme.
    #[serde(default)]
    enrol: bool,
    /// `true`: you made sure that nobody who joins with this file is under `min_age` of the programme. Required when somebody joins.
    #[serde(default)]
    ages_checked: bool,
    /// `true`: check the file and count, change nothing.
    #[serde(default)]
    dry_run: bool,
}

/// What an import did, or would do.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ImportPointsResponse {
    /// Customers who got points.
    added: usize,
    /// Customers who already got theirs from this file.
    known: usize,
    /// Points added in all.
    points: i64,
    /// Customers who changed after the file was checked (deleted, left the programme…) and got nothing. The file under
    /// the same `key` can be sent again: nobody gets points twice.
    missed: Vec<MissedBalanceResponse>,
}

/// A customer who got no points.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct MissedBalanceResponse {
    /// The line of the file.
    line: usize,
    customer_id: Uuid,
    /// Why, as an error code.
    #[schema(example = "customers.customer_not_found")]
    code: String,
}

impl From<BalancesOutcome> for ImportPointsResponse {
    fn from(outcome: BalancesOutcome) -> Self {
        let BalancesOutcome { added, known, points, missed } = outcome;
        let missed = missed.into_iter().map(|one| {
            let Missed { line, customer_id, code } = one;
            MissedBalanceResponse { line, customer_id, code }
        });
        ImportPointsResponse { added, known, points, missed: missed.collect() }
    }
}

/// Get your membership in the loyalty programme.
///
/// Only the signed-in person themselves.
#[endpoint(
    get,
    path = "/me/membership",
    signed_in,
    responses(
        (status = 200, description = "Your points and tier.", body = Data<LoyaltyMembershipResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet (`customers.profile_not_found`), or do not take part (`customers.not_taking_part`).", body = Problem),
    )
)]
async fn get_my_membership(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoStore<Data<LoyaltyMembershipResponse>>, Error> {
    let found = service.own_membership(&tenant, &principal).await?;
    Ok(NoStore(Data { data: found.into() }))
}

/// Join the loyalty programme.
///
/// Only the signed-in person themselves, who has a profile. Orders placed from now on earn points when they are completed. Already a member: nothing changes.
#[endpoint(
    post,
    path = "/me/membership",
    signed_in,
    request_body = JoinLoyaltyRequest,
    responses(
        (status = 200, description = "Your membership.", body = Data<LoyaltyMembershipResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet: save it with `PATCH /customers/me`; code `customers.profile_not_found`.", body = Problem),
        (status = 409, description = "This shop takes no new members now; code `customers.no_loyalty_program`.", body = Problem),
        (status = 422, description = "The terms were not accepted, or a value is invalid; see `errors`.", body = Problem),
    )
)]
async fn join_loyalty(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<JoinLoyaltyRequest>,
) -> Result<NoStore<Data<LoyaltyMembershipResponse>>, Error> {
    let found = service.join_myself(&tenant, &principal, input.into()).await?;
    Ok(NoStore(Data { data: found.into() }))
}

/// Leave the loyalty programme.
///
/// Only the signed-in person themselves. All points are lost and cannot be brought back: ask first. Orders under way earn nothing more.
#[endpoint(
    delete,
    path = "/me/membership",
    signed_in,
    responses(
        (status = 204, description = "You no longer take part."),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile (`customers.profile_not_found`), or do not take part (`customers.not_taking_part`).", body = Problem),
    )
)]
async fn leave_loyalty(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<NoContent, Error> {
    service.leave_myself(&tenant, &principal).await?;
    Ok(NoContent)
}

/// List what happened to your points.
///
/// Only the signed-in person themselves. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/me/points",
    signed_in,
    params(PageQuery),
    responses(
        (status = 200, description = "One page of lines.", body = Page<MyPointsEntryResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `customers.own_session_required`.", body = Problem),
        (status = 404, description = "You have no profile yet; code `customers.profile_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_my_points(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<PageQuery>,
) -> Result<NoStore<Page<MyPointsEntryResponse>>, Error> {
    let page = PageRequest::try_from(query)?;
    let found = service.own_points(&tenant, &principal, &page).await?;
    Ok(NoStore(found.map(MyPointsEntryResponse::from)))
}

/// List the members of the loyalty programme.
///
/// Requires `customers.read` (personal data; the read is logged); its scope decides which customers count.
#[endpoint(
    get,
    path = "/members",
    permission = "customers.read",
    params(MemberListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of members.", body = Page<LoyaltyMemberResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_members(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<MemberListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<NoStore<Page<LoyaltyMemberResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(page)?;
    let MemberListQuery { tier_id, org_id } = query;
    let found = service.list_members(&tenant, &principal, tier_id, org_id, &page).await?;
    Ok(NoStore(found.map(LoyaltyMemberResponse::from)))
}

/// Get the membership of a customer.
///
/// Requires `customers.read` covering the customer (personal data; the read is logged).
#[endpoint(
    get,
    path = "/{id}/membership",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the customer.")),
    responses(
        (status = 200, description = "Their points and tier.", body = Data<LoyaltyMembershipResponse>),
        (status = 404, description = "No customer with this id in your scope (`customers.customer_not_found`), or they do not take part (`customers.not_a_member`).", body = Problem),
    )
)]
async fn get_customer_membership(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoStore<Data<LoyaltyMembershipResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let found = service.member(&tenant, &principal, id).await?;
    Ok(NoStore(Data { data: found.into() }))
}

/// Let a customer join the loyalty programme.
///
/// Requires `customers.write` and `customers.read` covering the customer, who has read the terms and agreed. Orders placed for them from now on earn points. Already a member:
/// nothing changes.
#[endpoint(
    post,
    path = "/{id}/membership",
    permission = "customers.write",
    params(("id" = Uuid, Path, description = "Id of the customer.")),
    request_body = JoinLoyaltyRequest,
    responses(
        (status = 200, description = "Their membership.", body = Data<LoyaltyMembershipResponse>),
        (status = 403, description = "Missing permission `customers.write` or `customers.read` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 409, description = "There is no programme to join now; code `customers.no_loyalty_program`.", body = Problem),
        (status = 422, description = "The customer did not agree, or a value is invalid; see `errors`.", body = Problem),
    )
)]
async fn enrol_customer(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<JoinLoyaltyRequest>,
) -> Result<NoStore<Data<LoyaltyMembershipResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_WRITE)?;
    let found = service.enrol(&tenant, &principal, id, input.into()).await?;
    Ok(NoStore(Data { data: found.into() }))
}

/// End the membership of a customer.
///
/// Requires `customers.loyalty.adjust` covering the customer, who asked for it: all their points are lost and cannot be brought back. An AI agent's call waits for a
/// person's approval.
#[endpoint(
    delete,
    path = "/{id}/membership",
    permission = "customers.loyalty.adjust", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the customer.")),
    responses(
        (status = 204, description = "They no longer take part."),
        (status = 403, description = "Missing permission `customers.loyalty.adjust` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope (`customers.customer_not_found`), or they do not take part (`customers.not_a_member`).", body = Problem),
    )
)]
async fn end_customer_membership(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&LOYALTY_ADJUST)?;
    service.dismiss(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// List what happened to the points of a customer.
///
/// Requires `customers.read` covering the customer (personal data; the read is logged). Newest first unless `order=asc`. Lines are only ever added: a mistake is corrected with
/// another line.
#[endpoint(
    get,
    path = "/{id}/points",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the customer."), PageQuery),
    responses(
        (status = 200, description = "One page of lines.", body = Page<PointsEntryResponse>),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_customer_points(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<NoStore<Page<PointsEntryResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(query)?;
    let found = service.points_of(&tenant, &principal, id, &page).await?;
    Ok(NoStore(found.map(PointsEntryResponse::from)))
}

/// Add or take points of a customer by hand.
///
/// Requires `customers.loyalty.adjust` covering the customer, and a reason. Added points expire like points earned today. Safe to send again with the same `key`. An AI agent's call
/// waits for a person's approval.
#[endpoint(
    post,
    path = "/{id}/points",
    permission = "customers.loyalty.adjust", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the customer.")),
    request_body = AdjustPointsRequest,
    responses(
        (status = 200, description = "The line that was written, now or before with this key.", body = Data<PointsEntryResponse>),
        (status = 403, description = "Missing permission `customers.loyalty.adjust` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope (`customers.customer_not_found`), or they do not take part (`customers.not_a_member`).", body = Problem),
        (status = 409, description = "The customer has fewer points (`customers.not_enough_points`), the key was used for another number (`customers.points_key_reused`), or there is no programme (`customers.no_loyalty_program`).", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn adjust_customer_points(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<AdjustPointsRequest>,
) -> Result<NoStore<Data<PointsEntryResponse>>, Error> {
    principal.may_attempt(&LOYALTY_ADJUST)?;
    let line = service.adjust_points(&tenant, &principal, id, &input.into()).await?;
    Ok(NoStore(Data { data: line.into() }))
}

/// Give a customer a tier until a day.
///
/// Requires `customers.loyalty.adjust` and `customers.read` covering the customer, and a reason. The customer has the higher of
/// this tier and the one their purchases reached, each until its own day: a lower tier never takes away a higher one.
/// Sending the same tier and day again changes nothing. An AI agent's call waits for a person's approval.
#[endpoint(
    put,
    path = "/{id}/tier",
    permission = "customers.loyalty.adjust", approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the customer.")),
    request_body = SetCustomerTierRequest,
    responses(
        (status = 200, description = "Their membership.", body = Data<LoyaltyMembershipResponse>),
        (status = 403, description = "Missing permission `customers.loyalty.adjust` or `customers.read` (`permission_denied`), it does not cover this customer (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 404, description = "No customer with this id in your scope (`customers.customer_not_found`), or they do not take part (`customers.not_a_member`).", body = Problem),
        (status = 409, description = "There is no programme now; code `customers.no_loyalty_program`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn set_customer_tier(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<SetCustomerTierRequest>,
) -> Result<NoStore<Data<LoyaltyMembershipResponse>>, Error> {
    principal.may_attempt(&LOYALTY_ADJUST)?;
    let found = service.choose_tier(&tenant, &principal, id, &input.into()).await?;
    Ok(NoStore(Data { data: found.into() }))
}

/// List the changes of tier of a customer.
///
/// Requires `customers.read` covering the customer (personal data; the read is logged). Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/{id}/tier-changes",
    permission = "customers.read",
    params(("id" = Uuid, Path, description = "Id of the customer."), PageQuery),
    responses(
        (status = 200, description = "One page of changes.", body = Page<TierChangeResponse>),
        (status = 404, description = "No customer with this id in your scope; code `customers.customer_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_customer_tier_changes(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<PageQuery>,
) -> Result<NoStore<Page<TierChangeResponse>>, Error> {
    principal.may_attempt(&CUSTOMERS_READ)?;
    let page = PageRequest::try_from(query)?;
    let found = service.tier_changes_of(&tenant, &principal, id, &page).await?;
    Ok(NoStore(found.map(TierChangeResponse::from)))
}

/// Add balances from another system, from a CSV file.
///
/// Requires `customers.loyalty.adjust`, and `customers.write` to enrol; their scope decides which customers count. The
/// whole file is checked first: when a line is wrong, or the programme takes no new members and someone would have to
/// join, nobody gets points; `errors` names each place as `lines.<line>.<column>`. The points get the value and the
/// last day of points earned today. If the server fails half-way (500, 503), send the same file under the same `key`
/// again: who already got their points gets nothing twice.
#[endpoint(
    post,
    path = "/points/import",
    permission = "customers.loyalty.adjust",
    request_body = ImportPointsRequest,
    responses(
        (status = 200, description = "How many customers got points.", body = Data<ImportPointsResponse>),
        (status = 403, description = "Missing permission (`permission_denied`), a unit is not active (`org_frozen`), or an AI agent sent it (`customers.import_needs_person`).", body = Problem),
        (status = 409, description = "There is no programme now, or it takes no new members and the file has some; code `customers.no_loyalty_program`. Nobody got points.", body = Problem),
        (status = 422, description = "The file is wrong; see `errors`.", body = Problem),
    )
)]
async fn import_points(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ImportPointsRequest>,
) -> Result<Data<ImportPointsResponse>, Error> {
    principal.may_attempt(&LOYALTY_ADJUST)?;
    let ImportPointsRequest { csv, key, note, enrol, ages_checked, dry_run } = input;
    let input = BalancesInput { csv, key, note, enrol, ages_checked, dry_run };
    Ok(Data { data: service.import_balances(&tenant, &principal, &input).await?.into() })
}
