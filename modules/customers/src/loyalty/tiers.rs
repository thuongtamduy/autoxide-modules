//! Hạng của hội viên: đo chi tiêu hay điểm trong kỳ, xét lên, xuống, và ghi lịch sử. Luật xét ở `plan::review`.

use autoxide_kernel::db::{AcceptedBy, Handle, Queries as _, Tenant, TenantKey, TenantTx, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::book::doer;
use super::entity::{Member, PointsOrder, Tier, TierChange, basis, cause};
use super::plan::{Standing, Verdict, review};
use super::program::Rules;
use crate::entity::Customer;
use crate::events::TierChanged;
use crate::service::CustomerService;
use crate::text::next_version;

/// Hạng mới, và mọi điều ghi vào lịch sử.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewTier<'a> {
    pub tier: Option<&'a Tier>,
    pub until: Option<Date>,
    /// Nhân viên đặt.
    pub fixed: bool,
    pub cause: &'static str,
    pub measured: Option<i64>,
    pub note: Option<String>,
}

/// Chi tiêu, hay điểm được hưởng, của khách trong kỳ tính tới `today`.
pub(crate) async fn measure<D>(
    db: &D,
    customer: Uuid,
    rules: &Rules,
    today: Date,
) -> Result<i64, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    let from = today.checked_add_months(-rules.version.tier_months).unwrap_or(today);
    let counted = match rules.version.tier_basis.as_str() {
        basis::POINTS => PointsOrder::EARNED,
        _ => PointsOrder::COUNTED_MINOR,
    };
    let find = db.find::<PointsOrder>().filter(PointsOrder::CUSTOMER_ID.eq(customer));
    let find = find.filter(PointsOrder::COUNTED_ON.gt(Some(from)));
    let find = find.filter(PointsOrder::CURRENCY.eq(rules.version.currency.clone()));
    let rows = find.select((sum::<PointsOrder>(counted),)).all().await?;
    Ok(rows.first().map_or(0, |(total,)| *total))
}

impl CustomerService {
    /// Xét hạng của `member` (dòng khách đã khoá). Trả hội viên sau khi xét.
    pub(crate) async fn review_member(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        customer: &Customer,
        member: Member,
        rules: &Rules,
        today: Date,
    ) -> Result<Member, Error> {
        if member.left_at.is_some() {
            return Ok(member);
        }
        let measured = measure(transaction, customer.id, rules, today).await?;
        let now = Standing { tier: member.tier_id, until: member.tier_until };
        let keep = rules.version.tier_keep_months;
        let (landed, cause) = match review(&rules.tiers, now, measured, today, keep) {
            Verdict::Stay => return reviewed(transaction, member, rules, None).await,
            Verdict::Renew(until) => {
                return reviewed(transaction, member, rules, Some(until)).await;
            }
            Verdict::Up(tier, until) => (Some((tier, until)), cause::REACHED),
            Verdict::Down(landed) => (landed, cause::NOT_KEPT),
            Verdict::Removed(landed) => (landed, cause::REMOVED),
        };
        let new = NewTier {
            tier: landed.and_then(|(tier, _)| rules.tier(Some(tier))),
            until: landed.map(|(_, until)| until),
            measured: Some(measured),
            cause,
            ..NewTier::default()
        };
        let actor = Actor::system();
        let member = self.set_tier(transaction, tenant, &actor, customer, member, rules, new);
        reviewed(transaction, member.await?, rules, None).await
    }

    /// Ghi hạng mới, một dòng lịch sử và event. Hạng không đổi thì chỉ ghi hạn giữ.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn set_tier(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        member: Member,
        rules: &Rules,
        new: NewTier<'_>,
    ) -> Result<Member, Error> {
        let before = rules.tier(member.tier_id);
        let to = new.tier.map(|tier| tier.tier_id);
        let now = Timestamp::now();
        let moved = member.tier_id != to;
        let after = Member {
            tier_id: to,
            tier_since: if moved { to.map(|_| now) } else { member.tier_since },
            tier_until: new.until,
            tier_fixed: new.fixed,
            updated_at: next_version(member.updated_at),
            ..member.clone()
        };
        let update = transaction.update::<Member>();
        let update = update
            .set(Member::TIER_ID, after.tier_id)
            .set(Member::TIER_SINCE, after.tier_since)
            .set(Member::TIER_UNTIL, after.tier_until)
            .set(Member::TIER_FIXED, after.tier_fixed)
            .set(Member::UPDATED_AT, after.updated_at);
        update.filter(Member::CUSTOMER_ID.eq(customer.id)).exec().await?;
        // Nhân viên gia hạn hay chốt lại đúng hạng cũ cũng là một quyết định: ghi lại.
        if !moved && new.cause != cause::STAFF {
            return Ok(after);
        }
        let (created_by, created_by_kind) = doer(actor);
        let change = TierChange {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            customer_id: customer.id,
            from_tier: member.tier_id,
            from_name: before.map(|tier| tier.name.clone()),
            to_tier: to,
            to_name: new.tier.map(|tier| tier.name.clone()),
            cause: new.cause.to_owned(),
            measured: new.measured,
            until: new.until,
            note: new.note,
            created_by,
            created_by_kind,
            created_at: now,
        };
        transaction.insert(change).exec().await?;
        if moved {
            let rank = |tier: Option<&Tier>| tier.map_or(0, |tier| tier.rank);
            let event = TierChanged {
                org_id: customer.org_id,
                customer_id: customer.id,
                from_tier_id: member.tier_id,
                to_tier_id: to,
                up: rank(new.tier) > rank(before),
                cause: new.cause.to_owned(),
            };
            self.record(transaction, tenant, *actor, customer.id, &event).await?;
        }
        Ok(after)
    }
}

/// Ghi đã xét theo quy tắc nào, và hạn giữ mới nếu có.
async fn reviewed(
    transaction: &TenantTx,
    member: Member,
    rules: &Rules,
    until: Option<Date>,
) -> Result<Member, Error> {
    let version = Some(rules.version.id);
    if member.reviewed_version == version && until.is_none() {
        return Ok(member);
    }
    let after = Member {
        reviewed_version: version,
        tier_until: until.or(member.tier_until),
        // Giữ hạng nhờ đạt thật thì từ nay xét như mọi người.
        tier_fixed: member.tier_fixed && until.is_none(),
        ..member
    };
    let update = transaction.update::<Member>();
    let update = update
        .set(Member::REVIEWED_VERSION, after.reviewed_version)
        .set(Member::TIER_UNTIL, after.tier_until)
        .set(Member::TIER_FIXED, after.tier_fixed);
    update.filter(Member::CUSTOMER_ID.eq(after.customer_id)).exec().await?;
    Ok(after)
}
