//! Hồ sơ này mất thì mất gì của chương trình: hỏi trước khi nhân viên xoá.

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use uuid::Uuid;

use super::entity::{Bucket, PointsOrder, order_status};
use super::members::member_of;
use super::program::rules_on;
use super::tiers::measure;
use crate::law::today;

/// Từ chối khi khách (dòng đã khoá) còn điểm (kể cả nợ), hạng, chi tiêu trong kỳ xét hạng, hay đơn chưa xong. Người đã rời thì không còn gì.
pub(crate) async fn nothing_to_lose(transaction: &TenantTx, customer: Uuid) -> Result<(), Error> {
    let member = member_of(transaction, customer).await?;
    let Some(member) = member.filter(|member| member.left_at.is_none()) else { return Ok(()) };
    let today = today();
    let buckets = transaction.find::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(customer));
    let buckets = buckets.all().await?;
    let live = buckets.iter().filter(|one| one.points < 0 || one.expires_on >= today);
    let points: Vec<i64> = live.map(|one| one.points).filter(|points| *points != 0).collect();
    let open = transaction.find::<PointsOrder>().filter(PointsOrder::CUSTOMER_ID.eq(customer));
    let open = open.filter(PointsOrder::STATUS.eq(order_status::OPEN.to_owned())).count().await?;
    let measured = match rules_on(transaction, today).await? {
        Some(rules) => measure(transaction, customer, &rules, today).await?,
        None => 0,
    };
    let ranked = member.tier_id.is_some() || member.given_tier.is_some();
    if points.is_empty() && open == 0 && measured <= 0 && !ranked {
        return Ok(());
    }
    Err(Error::conflict(
        "customers.loyalty_would_be_lost",
        "This customer has {points} points, and maybe a tier, spending that counts for one or an unfinished order: deleting the \
         record loses all of it for good. When it is a second record of the same person, merge the two instead (detach an \
         account first if both have one). To delete it all the same, send `lose_loyalty: true`.",
    )
    .with_param("points", points.iter().sum::<i64>()))
}
