//! Hạng của hội viên. Mỗi người có hạng TỰ ĐẠT (đo chi tiêu hay điểm trong kỳ, `plan::review`) và có thể có hạng nhân viên ĐẶT TAY tới một ngày; họ được hưởng cái
//! cao hơn. Nhớ riêng hai thứ nên bỏ hạng đặt tay, hay nó hết hạn, thì về đúng hạng tự đạt với đúng hạn giữ của nó.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Handle, Queries as _, Tenant, TenantKey, TenantTx, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::book::doer;
use super::entity::{Member, PointsOrder, Tier, TierChange, basis, cause};
use super::members::{Membership, member_of, no_program, not_a_member, required_note};
use super::plan::{Standing, higher, review, still_given};
use super::program::{Rules, rules_on};
use crate::entity::Customer;
use crate::events::TierChanged;
use crate::law::today;
use crate::permissions::LOYALTY_ADJUST;
use crate::service::{CustomerService, lock_for_write};
use crate::text::{finish, next_version};

/// Lệnh đặt hạng.
#[derive(Debug, Clone)]
pub(crate) struct TierChoice {
    /// `None`: bỏ hạng đã đặt, về hạng khách tự đạt.
    pub tier_id: Option<Uuid>,
    /// Giữ tới hết ngày này.
    pub until: Option<Date>,
    pub note: String,
}

/// Vì sao xét hạng.
pub(crate) enum Occasion<'a> {
    /// Có đơn mới, hết hạn giữ, đổi quy tắc.
    Rules,
    /// Nhân viên đặt hạng, hay bỏ hạng đã đặt.
    Staff { given: Standing, note: &'a str },
    /// Hồ sơ của `theirs` vừa gộp vào hồ sơ này.
    Merge { theirs: &'a Member },
}

/// Hạng đổi thế nào: phần ghi vào lịch sử và báo ra ngoài.
struct Moved<'a> {
    from: (Option<Uuid>, Option<&'a Tier>),
    to: (Standing, Option<&'a Tier>),
    cause: &'static str,
    measured: Option<i64>,
    note: Option<String>,
}

impl Membership {
    /// Hạng đặt tay còn hiệu lực.
    pub(crate) fn given(&self) -> Standing {
        let tiers = self.rules.as_ref().map_or(&[][..], |rules| &rules.tiers);
        still_given(tiers, self.member.given(), today())
    }
}

impl Member {
    fn earned(&self) -> Standing {
        Standing { tier: self.earned_tier, until: self.earned_until }
    }

    fn given(&self) -> Standing {
        Standing { tier: self.given_tier, until: self.given_until }
    }

    fn standing(&self) -> Standing {
        Standing { tier: self.tier_id, until: self.tier_until }
    }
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
    /// Xét hạng theo quy tắc. Dòng khách đã khoá.
    pub(crate) async fn review_member(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        customer: &Customer,
        member: Member,
        rules: &Rules,
        today: Date,
    ) -> Result<Member, Error> {
        let (actor, why) = (Actor::system(), Occasion::Rules);
        self.settle_tier(transaction, tenant, &actor, customer, member, (rules, today), why).await
    }

    /// Tính hạng cuối cùng của `member` (dòng khách đã khoá) rồi ghi MỘT lần: một dòng lịch sử, một event. Không có gì đổi thì không ghi gì.
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn settle_tier(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        member: Member,
        (rules, today): (&Rules, Date),
        why: Occasion<'_>,
    ) -> Result<Member, Error> {
        if member.left_at.is_some() {
            return Ok(member);
        }
        let tiers = &rules.tiers;
        let measured = measure(transaction, customer.id, rules, today).await?;
        let keep = rules.version.tier_keep_months;
        // Chương trình đã ngừng thì không ai lên hạng nữa: chỉ xét có giữ được hạng đang có không.
        let review = |held: Standing| {
            let most = rules.tier(held.tier).map_or(-1, |tier| tier.threshold);
            let counts = if rules.open_on(today) { measured } else { measured.min(most) };
            review(tiers, held, counts, today, keep)
        };
        let mut earned = review(member.earned());
        let known = still_given(tiers, member.given(), today);
        let given = match &why {
            Occasion::Rules => known,
            Occasion::Staff { given, .. } => *given,
            Occasion::Merge { theirs } => {
                earned = higher(tiers, earned, review(theirs.earned()));
                higher(tiers, known, still_given(tiers, theirs.given(), today))
            }
        };
        let held = higher(tiers, earned, given);
        let before = rules.tier(member.tier_id);
        let to = rules.tier(held.tier);
        let moved = member.tier_id != held.tier;
        // Nhân viên gửi lại đúng điều đã đặt thì không phải một quyết định mới.
        let decided = matches!(why, Occasion::Staff { .. }) && given != known;
        let cause = match &why {
            _ if decided => cause::STAFF,
            Occasion::Merge { theirs } if theirs.tier_id == held.tier => cause::MERGED,
            _ if member.tier_id.is_some() && before.is_none() => cause::REMOVED,
            _ if rank(to) > rank(before) => cause::REACHED,
            _ => cause::NOT_KEPT,
        };
        let changed = held != member.standing() || given != member.given();
        let after = Member {
            tier_id: held.tier,
            tier_since: if moved { held.tier.map(|_| Timestamp::now()) } else { member.tier_since },
            tier_until: held.until,
            earned_tier: earned.tier,
            earned_until: earned.until,
            given_tier: given.tier,
            given_until: given.until,
            reviewed_version: Some(rules.version.id),
            updated_at: if changed { next_version(member.updated_at) } else { member.updated_at },
            ..member.clone()
        };
        if after != member {
            save_tier(transaction, &after).await?;
        }
        if moved || decided {
            let by_rules = !matches!(cause, cause::STAFF | cause::MERGED);
            let note = match &why {
                Occasion::Staff { note, .. } if decided => Some((*note).to_owned()),
                _ => None,
            };
            let from = (member.tier_id, before);
            let measured = by_rules.then_some(measured);
            let change = Moved { from, to: (held, to), cause, measured, note };
            self.tell_tier(transaction, tenant, actor, customer, change).await?;
        }
        Ok(after)
    }

    /// Bỏ mọi hạng của người vừa rời chương trình; `rules`: quy tắc đang áp dụng, để ghi tên hạng cũ.
    pub(crate) async fn drop_tier(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        member: Member,
        rules: Option<&Rules>,
    ) -> Result<Member, Error> {
        if member.tier_id.is_some() {
            let before = rules.and_then(|rules| rules.tier(member.tier_id));
            let (from, to) = ((member.tier_id, before), (Standing::default(), None));
            let change = Moved { from, to, cause: cause::LEFT, measured: None, note: None };
            self.tell_tier(transaction, tenant, actor, customer, change).await?;
        }
        let after = Member {
            tier_id: None,
            tier_since: None,
            tier_until: None,
            earned_tier: None,
            earned_until: None,
            given_tier: None,
            given_until: None,
            updated_at: next_version(member.updated_at),
            ..member
        };
        save_tier(transaction, &after).await?;
        Ok(after)
    }

    /// Một dòng lịch sử; hạng đổi thật thì thêm một event.
    async fn tell_tier(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: &Actor,
        customer: &Customer,
        change: Moved<'_>,
    ) -> Result<(), Error> {
        let ((from, before), (held, to)) = (change.from, change.to);
        let (created_by, created_by_kind) = doer(actor);
        let row = TierChange {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            customer_id: customer.id,
            from_tier: from,
            from_name: before.map(|tier| tier.name.clone()),
            to_tier: held.tier,
            to_name: to.map(|tier| tier.name.clone()),
            cause: change.cause.to_owned(),
            measured: change.measured,
            until: held.until,
            note: change.note,
            created_by,
            created_by_kind,
            created_at: Timestamp::now(),
        };
        transaction.insert(row).exec().await?;
        if from == held.tier {
            return Ok(());
        }
        let event = TierChanged {
            org_id: customer.org_id,
            customer_id: customer.id,
            from_tier_id: from,
            to_tier_id: held.tier,
            up: rank(to) > rank(before),
            cause: change.cause.to_owned(),
        };
        self.record(transaction, tenant, *actor, customer.id, &event).await
    }

    /// Nhân viên đặt hạng tới một ngày, hay bỏ hạng đã đặt.
    pub(crate) async fn choose_tier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: &TierChoice,
    ) -> Result<Membership, Error> {
        self.open(tenant, principal, id).await?;
        let today = today();
        let mut problems = Vec::new();
        let note = &required_note(&input.note, &mut problems);
        let far = today.checked_add_months(120).unwrap_or(today);
        if input.tier_id.is_some() && input.until.is_none_or(|day| day < today || day > far) {
            problems.push(FieldError::new(
                "until",
                "date",
                "must be a day from today on, within 10 years",
            ));
        }
        // Quên `tier_id` mà có ngày: họ định đặt hạng, không phải bỏ.
        if input.tier_id.is_none() && input.until.is_some() {
            problems.push(FieldError::new(
                "tier_id",
                "required",
                "must be given with `until`; send neither to take back a tier",
            ));
        }
        finish(problems)?;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let right = &LOYALTY_ADJUST;
            let customer = lock_for_write(&transaction, principal, right, id, None).await?;
            let rules = rules_on(&transaction, today).await?.ok_or_else(no_program)?;
            let member = member_of(&transaction, id).await?;
            let member = member.filter(|member| member.left_at.is_none());
            let member = member.ok_or_else(|| not_a_member(id))?;
            if input.tier_id.is_some() && rules.tier(input.tier_id).is_none() {
                return Err(Error::validation(vec![FieldError::new(
                    "tier_id",
                    "not_found",
                    "is not a tier of the rules in force",
                )]));
            }
            let until = input.until.filter(|_| input.tier_id.is_some());
            let given = Standing { tier: input.tier_id, until };
            let (actor, now) = (Actor::from(principal), (&rules, today));
            let why = Occasion::Staff { given, note };
            self.settle_tier(&transaction, tenant, &actor, &customer, member, now, why).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await?;
        self.membership(tenant, id).await?.ok_or_else(|| not_a_member(id))
    }
}

fn rank(tier: Option<&Tier>) -> i32 {
    tier.map_or(0, |tier| tier.rank)
}

/// Ghi phần hạng của `member`.
async fn save_tier(transaction: &TenantTx, member: &Member) -> Result<(), Error> {
    let update = transaction.update::<Member>();
    let update = update
        .set(Member::TIER_ID, member.tier_id)
        .set(Member::TIER_SINCE, member.tier_since)
        .set(Member::TIER_UNTIL, member.tier_until)
        .set(Member::EARNED_TIER, member.earned_tier)
        .set(Member::EARNED_UNTIL, member.earned_until)
        .set(Member::GIVEN_TIER, member.given_tier)
        .set(Member::GIVEN_UNTIL, member.given_until)
        .set(Member::REVIEWED_VERSION, member.reviewed_version)
        .set(Member::UPDATED_AT, member.updated_at);
    update.filter(Member::CUSTOMER_ID.eq(member.customer_id)).exec().await.map(drop)
}
