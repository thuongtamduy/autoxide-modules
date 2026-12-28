//! Dữ liệu cá nhân của chương trình: điểm, đơn đã tính, hạng của một người. Xoá khách thì xoá hết (`service::delete_rows`).

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::PeoplePage;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use super::entity::{Bucket, Entry, Member, PointsOrder, TierChange, Version, never};
use super::joining;

/// Mọi thứ của khách `customer`. `for_staff`: kèm ghi chú nội bộ, để người xử lý yêu cầu xét.
pub(crate) async fn whole(
    tenant: &TenantContext,
    customer: Uuid,
    for_staff: bool,
    secrets: Option<&SecretKey>,
) -> Result<Value, Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<Member>().filter(Member::CUSTOMER_ID.eq(customer));
    let Some(member) = find.one().await? else { return Ok(Value::Null) };
    let lines = read.find::<Entry>().filter(Entry::CUSTOMER_ID.eq(customer));
    let lines = lines.order_asc(Entry::ID).all().await?;
    let changes = read.find::<TierChange>().filter(TierChange::CUSTOMER_ID.eq(customer));
    let changes = changes.order_asc(TierChange::ID).all().await?;
    let orders = read.find::<PointsOrder>().filter(PointsOrder::CUSTOMER_ID.eq(customer));
    let orders = orders.order_asc(PointsOrder::ID).all().await?;
    let buckets = read.find::<Bucket>().filter(Bucket::CUSTOMER_ID.eq(customer));
    let buckets = buckets.order_asc(Bucket::EXPIRES_ON).all().await?;
    // Ngăn không có điểm giữ nợ lẻ, chưa đáng một điểm, chỉ cộng vào món nợ sau (`purse.rs`).
    let (buckets, rests): (Vec<_>, Vec<_>) = buckets.into_iter().partition(|one| one.points != 0);
    let rest = |one: &Bucket| json!({"amount_minor": -one.credit_minor, "currency": one.currency});
    let held = |one: &Bucket| {
        json!({
            "points": one.points, "value_minor": one.value_minor, "currency": one.currency, "paid_minor": one.credit_minor,
            "expires_on": Some(one.expires_on).filter(|day| *day != never()),
        })
    };
    let line = |one: &Entry| {
        let mut shown = json!({
            "kind": one.kind, "points": one.points, "order_id": one.order_id, "expires_on": one.expires_on,
            "created_at": one.created_at,
        });
        if for_staff {
            shown["reason"] = json!(one.reason);
            shown["note"] = json!(one.note);
        }
        shown
    };
    let change = |one: &TierChange| {
        let mut shown = json!({
            "from": one.from_name, "to": one.to_name, "cause": one.cause, "measured": one.measured, "until": one.until,
            "created_at": one.created_at,
        });
        if for_staff {
            shown["note"] = json!(one.note);
        }
        shown
    };
    let order = |one: &PointsOrder| {
        json!({
            "order_id": one.id, "counted_minor": one.counted_minor, "currency": one.currency, "earned": one.earned,
            "spent": one.spent, "returned": one.returned, "counted_on": one.counted_on,
        })
    };
    Ok(json!({
        "joined_at": member.joined_at,
        "joined_via": member.joined_via,
        "left_at": member.left_at,
        "identity_number": joining::opened_with(secrets, tenant.id(), &member).await?,
        // Từ ngày này thì đủ tuổi mua rượu, bia; người chưa đủ 18 tuổi thì đó là sinh nhật 18 của họ.
        "adult_on": member.adult_on,
        "points": member.points,
        "held": buckets.iter().map(held).collect::<Vec<_>>(),
        "owed_below_a_point": rests.iter().map(rest).collect::<Vec<_>>(),
        "tier_since": member.tier_since,
        "tier_until": member.tier_until,
        "ledger": lines.iter().map(line).collect::<Vec<_>>(),
        "orders": orders.iter().map(order).collect::<Vec<_>>(),
        "tiers": changes.iter().map(change).collect::<Vec<_>>(),
    }))
}

/// Số lệnh về điểm, hạng và quy tắc mà tài khoản `user` từng làm.
pub(crate) async fn written_by(tenant: &TenantContext, user: Uuid) -> Result<i64, Error> {
    let read = tenant.db().read_latest();
    let lines = read.find::<Entry>().filter(Entry::CREATED_BY.eq(Some(user))).count().await?;
    let tiers = read.find::<TierChange>().filter(TierChange::CREATED_BY.eq(Some(user)));
    let rules = read.find::<Version>().filter(Version::CREATED_BY.eq(Some(user)));
    Ok(lines + tiers.count().await? + rules.count().await?)
}

/// Những tài khoản còn dấu ở việc họ từng làm: đúng các cột mà [`forget_staff`] bỏ.
pub(crate) async fn staff(tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
    let read = tenant.db().read_latest();
    Ok(page.merge([
        page.read(read.find::<Entry>(), Entry::CREATED_BY).await?,
        page.read(read.find::<TierChange>(), TierChange::CREATED_BY).await?,
        page.read(read.find::<Version>(), Version::CREATED_BY).await?,
    ]))
}

/// Tài khoản nhân viên bị xoá: bỏ tên họ khỏi những gì họ từng làm; con số ở lại.
pub(crate) async fn forget_staff(transaction: &TenantTx, user: Uuid) -> Result<(), Error> {
    let nobody: Option<Uuid> = None;
    let update = transaction.update::<Entry>().set(Entry::CREATED_BY, nobody);
    update.filter(Entry::CREATED_BY.eq(Some(user))).exec().await?;
    let update = transaction.update::<TierChange>().set(TierChange::CREATED_BY, nobody);
    update.filter(TierChange::CREATED_BY.eq(Some(user))).exec().await?;
    let update = transaction.update::<Version>().set(Version::CREATED_BY, nobody);
    update.filter(Version::CREATED_BY.eq(Some(user))).exec().await?;
    Ok(())
}
