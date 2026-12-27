//! Con số của cả chương trình cho người quản lý nó: bao nhiêu hội viên mỗi hạng, bao nhiêu điểm còn chưa dùng, và đã trả lại bao nhiêu phần tiền hàng (hạn mức của luật tính trên cả chương trình).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, count, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use modules_common::scope;
use modules_money::Ratio;
use uuid::Uuid;

use super::entity::{Bucket, Member, PointsOrder, order_status};
use super::members::no_program;
use super::program::{Rules, rules_on};
use super::{law, plan};
use crate::law::today;
use crate::permissions::LOYALTY_MANAGE;
use crate::service::CustomerService;

/// Kỳ tính, tháng.
pub(crate) const MONTHS: i32 = 12;

#[derive(Debug, Clone)]
pub(crate) struct Report {
    pub rules: Rules,
    pub members: i64,
    /// (hạng, số hội viên); `None`: chưa có hạng.
    pub tiers: Vec<(Option<Uuid>, i64)>,
    /// Điểm chưa dùng, và tiền chúng bớt được theo tiền tệ của chương trình.
    pub points: i64,
    pub worth_minor: i64,
    /// Tiền hàng được tính điểm trong kỳ.
    pub counted_minor: i64,
    /// Tiền điểm đã bớt trong kỳ, trừ phần đã trả lại.
    pub redeemed_minor: i64,
    /// Phần đã trả lại trên tiền hàng, và phần luật cho phép.
    pub share: Ratio,
    pub allowed: Ratio,
}

impl CustomerService {
    pub(crate) async fn loyalty_report(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Report, Error> {
        let read = tenant.db().read();
        let root = scope::target(scope::root(tenant));
        principal.require_at(&read, &LOYALTY_MANAGE, root).await?;
        let today = today();
        let rules = rules_on(&read, today).await?.ok_or_else(no_program)?;
        let currency = rules.version.currency.clone();
        let find = read.find::<Member>().filter(Member::LEFT_AT.is_null());
        let grouped = find.select((Member::TIER_ID, count::<Member>())).group_by(Member::TIER_ID);
        let tiers = grouped.all().await?;
        let members = tiers.iter().map(|(_, members)| members).sum();
        let find = read.find::<Bucket>().filter(Bucket::CURRENCY.eq(currency.clone()));
        let find = find.filter(Bucket::POINTS.gt(0)).filter(Bucket::EXPIRES_ON.gte(today));
        let find = find.select((Bucket::VALUE_MINOR, sum::<Bucket>(Bucket::POINTS)));
        let held = find.group_by(Bucket::VALUE_MINOR).all().await?;
        let points = held.iter().map(|(_, points)| points).sum();
        let worth: i128 =
            held.iter().map(|(value, points)| i128::from(*value) * i128::from(*points)).sum();
        let from = today.checked_add_months(-MONTHS).unwrap_or(today);
        let find = read.find::<PointsOrder>().filter(PointsOrder::CURRENCY.eq(currency));
        let orders = find.filter(PointsOrder::COUNTED_ON.gt(Some(from)));
        let orders = orders.filter(PointsOrder::STATUS.eq(order_status::DONE.to_owned()));
        let totals = orders.select((
            sum::<PointsOrder>(PointsOrder::COUNTED_MINOR),
            sum::<PointsOrder>(PointsOrder::SPENT_MINOR),
            sum::<PointsOrder>(PointsOrder::RETURNED_MINOR),
        ));
        let (counted_minor, spent, returned) =
            totals.all().await?.first().copied().unwrap_or_default();
        let redeemed_minor = spent - returned;
        // Phần của tiền hàng TRƯỚC khi trừ điểm: đúng thứ luật so.
        let share = Ratio::new(redeemed_minor, (counted_minor + redeemed_minor).max(1));
        Ok(Report {
            allowed: law::share(law::PROGRAM, today)?,
            share: share.map_err(plan::unexpected)?,
            worth_minor: i64::try_from(worth).unwrap_or(i64::MAX),
            rules,
            members,
            tiers,
            points,
            counted_minor,
            redeemed_minor,
        })
    }
}

/// Phần trăm, hai chữ số lẻ, làm tròn xuống: `1.25`.
pub(crate) fn percent_text(share: Ratio) -> String {
    let hundredths = i128::from(share.numerator()) * 10_000 / i128::from(share.denominator());
    format!("{}.{:02}", hundredths / 100, hundredths % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phan_tram_thanh_chu() {
        for (numerator, denominator, text) in [(1, 2, "50.00"), (1, 80, "1.25"), (0, 1, "0.00")] {
            assert_eq!(percent_text(Ratio::new(numerator, denominator).unwrap()), text);
        }
    }
}
