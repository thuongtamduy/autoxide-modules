//! Đơn của hội viên: tính điểm đổi được, lấy điểm lúc đặt, trả điểm khi huỷ, tích điểm khi hoàn tất, sửa lại khi trả hàng hay khi đơn không còn trả đủ tiền.
//!
//! - **Không tin thứ tự event.** Mỗi lần có tin về một đơn thì hỏi `orders` đơn đang ở đâu ([`Purchases`]), tính ra số ĐÁNG CÓ rồi ghi phần chênh. Tin tới hai lần, tới muộn, tới lộn xộn
//!   đều ra cùng một sổ.
//! - **Quy tắc chép vào dòng của đơn** lúc đặt: hạng, tỉ lệ tích, giá trị điểm, hàng không được khuyến mại. Đổi quy tắc hay xoá hàng sau đó không đổi đơn đã đặt.
//! - **Bỏ trước khi lấy:** `orders` có thể bỏ một lần đặt khi lệnh lấy điểm của nó còn trên đường. Lệnh bỏ để lại dấu, lệnh lấy tới sau bị từ chối.
//! - **Đơn và khách ở hai khách thuê khác nhau** (sau khi tách): dòng ở đây đi theo KHÁCH. Không thấy đơn thì để nguyên: thà giữ điểm lại còn hơn trả hai lần; gộp về thì khớp lại.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::{AcceptedBy, Handle, Queries as _, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use uuid::Uuid;

use super::book::{Book, GRACE_DAYS, Note, Slot};
use super::entity::{Mark, PointsOrder, PointsUse, kind, never, order_status};
use super::plan::{self, Goods, month_end_after};
use super::program::{Rules, rules_on};
use super::{law, plan::redeem};
use crate::api::{
    Loyalty, PURCHASES_MAX, PointsOffer, PointsQuery, PointsSpent, Purchase, PurchaseState,
    Purchases,
};
use crate::entity::{Customer, Merged};
use crate::events::PointsChanged;
use crate::law::{day_of, today};
use crate::service::CustomerService;
use crate::text::next_version;

/// Lần đặt chưa thành sau chừng này mà `orders` không biết nó: đã bị bỏ.
const LOST: Duration = Duration::from_hours(1);
/// Dấu "đã bỏ trước khi lấy" giữ chừng này: lệnh lấy đi lạc không thể tới muộn hơn.
const MARK_KEPT: Duration = Duration::from_days(7);
/// Số đơn hỏi `orders` mỗi lần. Test chạy với lô nhỏ, để phần nhiều lô được chạy thật.
const ASKED: usize = if cfg!(test) { 2 } else { PURCHASES_MAX };

pub(crate) fn points_changed() -> Error {
    Error::conflict(
        "customers.points_changed",
        "The points of this customer changed, or no longer take off that much. Show the price again.",
    )
}

fn not_usable(most: i64) -> Error {
    Error::conflict(
        "customers.points_not_usable",
        "So many points cannot be used for this order; at most {max} now.",
    )
    .with_param("max", most)
}

/// ID của khách đang còn: hồ sơ đã gộp thì là hồ sơ ở lại.
pub(crate) async fn standing_id<D>(db: &D, id: Uuid) -> Result<Uuid, Error>
where
    D: Handle,
    Tenant: AcceptedBy<D::Access>,
{
    let merged = db.find::<Merged>().filter(Merged::ID.eq(id)).one().await?;
    Ok(merged.map_or(id, |merged| merged.customer_id))
}

async fn lock_customer(transaction: &TenantTx, id: Uuid) -> Result<Option<Customer>, Error> {
    let mut id = standing_id(transaction, id).await?;
    loop {
        let find = transaction.find::<Customer>().filter(Customer::ID.eq(id));
        if let Some(customer) = find.for_update().one().await? {
            return Ok(Some(customer));
        }
        // Chờ khoá xong thì dòng đã mất: hồ sơ vừa được gộp. Theo sang hồ sơ còn, không thì tin này rơi mất.
        let next = standing_id(transaction, id).await?;
        if next == id {
            return Ok(None);
        }
        id = next;
    }
}

/// Khoá của một đơn: đơn chưa có dòng nào thì không có gì để khoá.
async fn lock_order(transaction: &TenantTx, order: Uuid) -> Result<(), Error> {
    transaction.lock_key(&format!("customers.order:{order}")).await
}

async fn row_of(transaction: &TenantTx, order: Uuid) -> Result<Option<PointsOrder>, Error> {
    transaction.find::<PointsOrder>().filter(PointsOrder::ID.eq(order)).one().await
}

async fn uses_of(transaction: &TenantTx, order: Uuid) -> Result<Vec<PointsUse>, Error> {
    let find = transaction.find::<PointsUse>().filter(PointsUse::ORDER_ID.eq(order));
    find.order_asc(PointsUse::ID).all().await
}

/// Ngày cuối của điểm nhận ngày `day`.
pub(crate) fn expiry(day: Date, months: Option<i32>) -> Date {
    months.map_or_else(never, |months| month_end_after(day, months))
}

/// Dòng của một đơn mới, theo quy tắc `rules` của ngày đặt.
fn new_row(
    tenant: &TenantContext,
    customer: Uuid,
    purchase: &Purchase,
    rules: &Rules,
    tier: Option<Uuid>,
    day: Date,
) -> Result<PointsOrder, Error> {
    let banned = law::banned_groups(day)?;
    // Hàng vừa bị xoá thì không biết nó là gì: không khuyến mại.
    let excluded = purchase.parts.iter().filter(|part| {
        let groups = part.groups.as_ref();
        groups.is_none_or(|groups| groups.iter().any(|group| banned.contains(group.as_str())))
    });
    let excluded: Vec<Uuid> = excluded.map(|part| part.id).collect();
    let version = &rules.version;
    let earns = rules.earns_on(day) && version.currency == purchase.currency.code();
    let now = Timestamp::now();
    Ok(PointsOrder {
        id: purchase.id,
        tenant_id: TenantKey::new(tenant.id()),
        customer_id: customer,
        unit_id: purchase.org_id.as_uuid(),
        currency: purchase.currency.code().to_owned(),
        status: order_status::OPEN.to_owned(),
        placed: false,
        earn_points: if earns { version.earn_points } else { 0 },
        earn_per_minor: version.earn_per_minor,
        earn_percent: rules.tier(tier).map_or(100, |tier| tier.earn_percent),
        point_value_minor: version.point_value_minor,
        expiry_months: version.expiry_months,
        excluded: serde_json::to_string(&excluded).map_err(Error::internal)?,
        spent: 0,
        spent_minor: 0,
        returned: 0,
        counted_minor: 0,
        earned: 0,
        absorbed: 0,
        counted_on: None,
        expires_on: None,
        created_at: now,
        updated_at: now,
    })
}

/// Số một đơn ĐÁNG có lúc này.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Due {
    counted_minor: i64,
    earned: i64,
    returned: i64,
}

fn due(row: &PointsOrder, purchase: &Purchase) -> Result<Due, Error> {
    // Lần đặt tưởng đã bị bỏ mà thành đơn thật: số điểm đã trả lúc bỏ không tính là đã trả.
    let given_back = if row.status == order_status::RELEASED { 0 } else { row.returned };
    if purchase.state == PurchaseState::Cancelled {
        return Ok(Due { counted_minor: 0, earned: 0, returned: row.spent });
    }
    // Trả hàng: điểm đổi vào đúng những món đó quay về, theo tỉ lệ tiền chúng đã bớt.
    let back = purchase.parts.iter().map(|part| i128::from(part.points_returned_minor)).sum();
    let back: i128 = back;
    let returned = match row.spent_minor {
        0 => 0,
        all => i128::from(row.spent) * back.min(all.into()) / i128::from(all),
    };
    let returned = i64::try_from(returned).map_err(Error::internal)?.max(given_back);
    if purchase.state != PurchaseState::Completed || !purchase.paid {
        return Ok(Due { counted_minor: 0, earned: 0, returned });
    }
    let excluded: BTreeSet<Uuid> = serde_json::from_str(&row.excluded).map_err(Error::internal)?;
    let kept = purchase.parts.iter().filter(|part| !excluded.contains(&part.id));
    let kept: i128 = kept.map(|p| i128::from(p.total_minor) - i128::from(p.returned_minor)).sum();
    let counted_minor = i64::try_from(kept.max(0)).map_err(Error::internal)?;
    let (points, per) = (row.earn_points, row.earn_per_minor);
    let earned = plan::earned(counted_minor, points, per, row.earn_percent);
    Ok(Due { counted_minor, earned, returned })
}

impl CustomerService {
    /// Ghi một event cho số dư vừa đổi.
    pub(crate) async fn tell_points(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        customer: &Customer,
        (points, balance): (i64, i64),
        order_id: Option<Uuid>,
    ) -> Result<(), Error> {
        if points == 0 {
            return Ok(());
        }
        let (org_id, customer_id) = (customer.org_id, customer.id);
        let event = PointsChanged { org_id, customer_id, points, balance, order_id };
        self.record(transaction, tenant, actor, customer.id, &event).await
    }

    async fn price(
        &self,
        tenant: &TenantContext,
        query: PointsQuery<'_>,
    ) -> Result<Option<PointsOffer>, Error> {
        let read = tenant.db().read_latest();
        let id = standing_id(&read, query.customer_id).await?;
        let find = read.find::<super::entity::Member>();
        let member = find.filter(super::entity::Member::CUSTOMER_ID.eq(id)).one().await?;
        let today = today();
        let rules = rules_on(&read, today).await?;
        let member = member.filter(|member| member.left_at.is_none());
        let (Some(_), Some(rules)) = (member, rules) else {
            return if query.wanted > 0 && !query.preview { Err(not_usable(0)) } else { Ok(None) };
        };
        let version = &rules.version;
        let find = read.find::<super::entity::Bucket>();
        let find = find.filter(super::entity::Bucket::CUSTOMER_ID.eq(id));
        let find = find.order_asc(super::entity::Bucket::EXPIRES_ON);
        let buckets = find.order_asc(super::entity::Bucket::VALUE_MINOR).all().await?;
        let live = buckets.iter().filter(|bucket| bucket.points < 0 || bucket.expires_on >= today);
        let balance: i64 = live.map(|bucket| bucket.points).sum();
        let currency = query.currency;
        let banned = law::banned_groups(today)?;
        let goods: Vec<Goods> = query
            .lines
            .iter()
            .map(|line| Goods {
                amount: line.amount_minor,
                normal: line.normal_minor,
                promotable: !line.groups.iter().any(|group| banned.contains(group.as_str())),
            })
            .collect();
        let rooms = plan::rooms(currency, &goods, law::share(law::PRICE_CUT, today)?)?;
        let room = plan::most_minor(currency, &goods, &rooms, version.max_redeem_percent)?;
        let pay = |wanted: i64, room: i64| redeem(&buckets, currency.code(), today, wanted, room);
        // Còn nợ thì chưa dùng được điểm nào: điểm có thêm phải bù nợ trước.
        let mut most = pay(balance.max(0), room);
        let problem = if version.max_redeem_percent == 0 || version.currency != currency.code() {
            Some("turned_off")
        } else if pay(balance.max(0), i64::MAX).points == 0 {
            Some("no_points")
        } else if room == 0 || most.points == 0 {
            Some("not_for_these_goods")
        } else if most.points < version.min_redeem_points {
            Some("below_minimum")
        } else {
            None
        };
        if problem.is_some() {
            most = plan::Redeemed::default();
        }
        let wanted = query.wanted.max(0);
        let mut used = pay(wanted.min(most.points), most.minor);
        let too_few = used.points > 0 && used.points < version.min_redeem_points;
        if too_few {
            used = plan::Redeemed::default();
        }
        if !query.preview && used.points != wanted {
            return Err(not_usable(most.points));
        }
        Ok(Some(PointsOffer {
            label: rules.name(query.locale).to_owned(),
            balance,
            usable: most.points,
            usable_minor: most.minor,
            used: used.points,
            used_minor: used.minor,
            lines: plan::share_out(currency, used.minor, &rooms)?,
            min_points: version.min_redeem_points,
            problem: problem.or(too_few.then_some("below_minimum")),
        }))
    }

    async fn open_purchase(
        &self,
        tenant: &TenantContext,
        purchase: &Purchase,
        spent: Option<PointsSpent>,
    ) -> Result<(), Error> {
        let spent = spent.filter(|spent| spent.points != 0);
        let nothing = || if spent.is_some() { Err(points_changed()) } else { Ok(()) };
        // Đa số đơn không phải của hội viên: không mở transaction ghi cho chúng.
        let read = tenant.db().read_latest();
        let id = standing_id(&read, purchase.customer_id).await?;
        let member = read.find::<super::entity::Member>();
        if !member.filter(super::entity::Member::CUSTOMER_ID.eq(id)).exists().await? {
            return nothing();
        }
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            lock_order(&transaction, purchase.id).await?;
            if let Some(row) = row_of(&transaction, purchase.id).await? {
                // Lần đặt này đã bị bỏ.
                let dropped = row.status == order_status::RELEASED;
                return if dropped { Err(points_changed()) } else { Ok(()) };
            }
            let mark = transaction.find::<Mark>().filter(Mark::ID.eq(purchase.id));
            if mark.exists().await? {
                return Err(points_changed());
            }
            let today = today();
            let customer = lock_customer(&transaction, purchase.customer_id).await?;
            let rules = rules_on(&transaction, today).await?;
            let (Some(customer), Some(rules)) = (customer, rules) else { return nothing() };
            let actor = Actor::system();
            let book = Book::open(&transaction, tenant, &actor, customer.id, today).await?;
            let Some(mut book) = book.filter(|book| book.member.left_at.is_none()) else {
                return nothing();
            };
            let tier = book.member.tier_id;
            let mut row = new_row(tenant, customer.id, purchase, &rules, tier, today)?;
            if let Some(spent) = spent {
                let (code, points, minor) =
                    (row.currency.as_str(), spent.points, spent.amount_minor);
                let enough = book.balance() >= points
                    && points >= rules.version.min_redeem_points
                    && rules.version.max_redeem_percent > 0;
                let plan = redeem(&book.buckets, code, today, points, minor);
                if !enough || plan.points != points || plan.minor != minor {
                    return Err(points_changed());
                }
                (row.spent, row.spent_minor) = (points, minor);
                let taken = book.take(kind::SPEND, &plan, &Note::order(purchase.id));
                let uses = taken.into_iter().map(|(slot, points)| PointsUse {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    customer_id: customer.id,
                    order_id: purchase.id,
                    value_minor: slot.value_minor,
                    currency: slot.currency,
                    expires_on: slot.expires_on,
                    points,
                    returned: 0,
                });
                transaction.insert_many(uses).exec().await?;
            }
            transaction.insert(row).exec().await?;
            let (change, member) = book.close().await?;
            let told = (change, member.points);
            self.tell_points(&transaction, tenant, actor, &customer, told, Some(purchase.id))
                .await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Đơn `order` không thành: trả điểm. Chưa lấy điểm nào thì để lại dấu cho lệnh lấy có thể tới sau.
    pub(crate) async fn drop_purchase(
        &self,
        tenant: &TenantContext,
        order: Uuid,
    ) -> Result<(), Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            lock_order(&transaction, order).await?;
            let Some(row) = row_of(&transaction, order).await? else {
                let mark = Mark {
                    id: order,
                    tenant_id: TenantKey::new(tenant.id()),
                    created_at: Timestamp::now(),
                };
                let key = [Mark::TENANT_ID.key(), Mark::ID.key()];
                transaction.insert(mark).on_conflict_do_nothing(key).exec().await?;
                return transaction.commit().await;
            };
            // Đã thành đơn thì chỉ `orders` nói được nó còn hay huỷ.
            if row.placed || row.status == order_status::RELEASED {
                return Ok(());
            }
            let due = Due { counted_minor: 0, earned: 0, returned: row.spent };
            let released = order_status::RELEASED;
            self.bring(&transaction, tenant, &row, due, released, false, None).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Đưa sổ điểm của đơn `row` (đã khoá đơn) về đúng `due`.
    #[expect(clippy::too_many_arguments)]
    async fn bring(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        row: &PointsOrder,
        due: Due,
        status: &str,
        placed: bool,
        counted_on: Option<Date>,
    ) -> Result<(), Error> {
        let today = today();
        let actor = Actor::system();
        let Some(customer) = lock_customer(transaction, row.customer_id).await? else {
            return Ok(());
        };
        // Đọc lại sau khi khoá khách: gộp hồ sơ đổi chủ của dòng này mà không khoá đơn.
        let Some(row) = row_of(transaction, row.id).await? else { return Ok(()) };
        let book = Book::open(transaction, tenant, &actor, customer.id, today).await?;
        let Some(mut book) = book else { return Ok(()) };
        let mut after = PointsOrder { placed, status: status.to_owned(), ..row.clone() };
        let about = Note::order(row.id);
        let mut uses = uses_of(transaction, row.id).await?;
        if row.status == order_status::RELEASED && status != order_status::RELEASED {
            // Đơn thành thật mà điểm đã trả: đơn đang có khoản giảm đó nên phải lấy lại, dù số dư thành âm.
            tracing::warn!(order = %row.id, "the points of an order had been given back too early and are taken again");
            for one in uses.iter_mut().filter(|one| one.returned > 0) {
                let slot = Slot {
                    value_minor: one.value_minor,
                    currency: one.currency.clone(),
                    expires_on: one.expires_on,
                };
                book.demand(&slot, one.returned, &about);
                one.returned = 0;
            }
            after.returned = 0;
        }
        let back = (due.returned - after.returned).max(0);
        book.give_back(&mut uses, back, today, &about);
        after.returned += back;
        for one in &uses {
            let update = transaction.update::<PointsUse>().set(PointsUse::RETURNED, one.returned);
            update.filter(PointsUse::ID.eq(one.id)).exec().await?;
        }
        // Đã rời chương trình thì chỉ còn đòi lại, không tích thêm.
        let left = book.member.left_at.is_some();
        let earned = if left { due.earned.min(row.earned) } else { due.earned };
        if after.counted_on.is_none() && counted_on.is_some() {
            after.counted_on = counted_on;
        }
        self.earn(&mut book, &mut after, earned, today, &about);
        after.counted_minor = due.counted_minor;
        let more = after.counted_minor > row.counted_minor || after.earned > row.earned;
        if after != row {
            after.updated_at = next_version(row.updated_at);
            transaction.delete::<PointsOrder>().filter(PointsOrder::ID.eq(row.id)).exec().await?;
            transaction.insert(after).exec().await?;
        }
        let (change, member) = book.close().await?;
        let told = (change, member.points);
        self.tell_points(transaction, tenant, actor, &customer, told, Some(row.id)).await?;
        if more && let Some(rules) = rules_on(transaction, today).await? {
            self.review_member(transaction, tenant, &customer, member, &rules, today).await?;
        }
        Ok(())
    }

    /// Cộng thêm hay đòi lại để đơn `row` được hưởng đúng `earned` điểm.
    fn earn(
        &self,
        book: &mut Book<'_>,
        row: &mut PointsOrder,
        earned: i64,
        today: Date,
        about: &Note,
    ) {
        let change = earned - row.earned;
        if change == 0 {
            return;
        }
        let first = expiry(row.counted_on.unwrap_or(today), row.expiry_months);
        let mut slot = Slot {
            value_minor: row.point_value_minor,
            currency: row.currency.clone(),
            expires_on: row.expires_on.unwrap_or(first),
        };
        row.earned = earned;
        if change < 0 {
            row.absorbed += book.claw(&slot, -change, about);
        } else {
            let gone = change.min(row.absorbed);
            // Tin tới rất muộn (hai khách thuê vừa gộp lại, khoản tiền bị đảo nay đã trả): điểm nhận lúc này không được hết hạn ngay. Không có điểm nào để nhận thì ngăn cũ ở nguyên; có thì
            // phần đã hết hạn đi cùng sang ngăn mới, để lần đòi sau thấy đủ ở một chỗ.
            if change > gone && slot.expires_on < today {
                slot.expires_on = today.checked_add_days(GRACE_DAYS).unwrap_or(today);
            }
            row.absorbed -= gone;
            book.regain(&slot, gone);
            book.grant(kind::EARN, &slot, change - gone, about);
        }
        row.expires_on = Some(slot.expires_on);
    }

    /// Khớp sổ với đơn `purchase` như `orders` đang nói. `adopt`: đơn chưa có dòng thì lập (hai khách thuê vừa gộp, khách và đơn từng ở hai nơi).
    pub(crate) async fn settle_purchase(
        &self,
        tenant: &TenantContext,
        purchase: &Purchase,
        adopt: bool,
    ) -> Result<(), Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            lock_order(&transaction, purchase.id).await?;
            let row = match row_of(&transaction, purchase.id).await? {
                Some(row) => row,
                None if adopt => match self.adopt(&transaction, tenant, purchase).await? {
                    Some(row) => row,
                    None => return Ok(()),
                },
                None => return Ok(()),
            };
            let cancelled = purchase.state == PurchaseState::Cancelled;
            let done = purchase.state == PurchaseState::Completed;
            // Đã huỷ là hết: không trạng thái nào trước đó quay lại được.
            if row.placed && row.status == order_status::RELEASED && !cancelled {
                return Ok(());
            }
            let due = due(&row, purchase)?;
            let status = match (cancelled, done) {
                (true, _) => order_status::RELEASED,
                (_, true) => order_status::DONE,
                _ => order_status::OPEN,
            };
            let counted_on = done.then(|| purchase.completed_at.map_or_else(today, day_of));
            self.bring(&transaction, tenant, &row, due, status, true, counted_on).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    async fn adopt(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        purchase: &Purchase,
    ) -> Result<Option<PointsOrder>, Error> {
        let Some(customer) = lock_customer(transaction, purchase.customer_id).await? else {
            return Ok(None);
        };
        let find = transaction.find::<super::entity::Member>();
        let member = find.filter(super::entity::Member::CUSTOMER_ID.eq(customer.id)).one().await?;
        let day = day_of(purchase.placed_at);
        let member = member.filter(|member| member.left_at.is_none());
        let member = member.filter(|member| member.joined_at <= purchase.placed_at);
        let (Some(member), Some(rules)) = (member, rules_on(transaction, day).await?) else {
            return Ok(None);
        };
        let row = new_row(tenant, customer.id, purchase, &rules, member.tier_id, day)?;
        transaction.insert(row.clone()).exec().await?;
        Ok(Some(row))
    }

    fn purchases(&self) -> Option<&Arc<dyn Purchases>> {
        self.purchases.get()
    }

    /// `orders` nói đơn `id` vừa đổi.
    pub(crate) async fn changed_purchase(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let Some(purchases) = self.purchases() else { return Ok(()) };
        let read = tenant.db().read_latest();
        // Đa số đơn không phải của hội viên: không hỏi gì thêm.
        if !read.find::<PointsOrder>().filter(PointsOrder::ID.eq(id)).exists().await? {
            return Ok(());
        }
        for purchase in purchases.purchases(tenant, &[id]).await? {
            self.settle_purchase(tenant, &purchase, false).await?;
        }
        Ok(())
    }

    /// Hỏi `orders` về các đơn chưa xong trong sổ. `all`: mọi đơn; không thì chỉ các lần đặt chưa thành đã lâu.
    pub(crate) async fn check_purchases(
        &self,
        tenant: &TenantContext,
        all: bool,
    ) -> Result<(), Error> {
        let Some(purchases) = self.purchases() else { return Ok(()) };
        let old = Timestamp::now() - LOST;
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<PointsOrder>().filter(PointsOrder::ID.gt(after));
            let mut find = find.filter(PointsOrder::STATUS.eq(order_status::OPEN.to_owned()));
            if !all {
                find = find.filter(PointsOrder::PLACED.eq(false));
                find = find.filter(PointsOrder::CREATED_AT.lte(old));
            }
            let limit = u64::try_from(ASKED).unwrap_or(1);
            let rows = find.order_asc(PointsOrder::ID).limit(limit).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
            let known = purchases.purchases(tenant, &ids).await?;
            let found: BTreeSet<Uuid> = known.iter().map(|purchase| purchase.id).collect();
            for purchase in &known {
                later(self.settle_purchase(tenant, purchase, false).await, purchase.id);
            }
            for row in rows.iter().filter(|row| !row.placed && row.created_at <= old) {
                if found.contains(&row.id) {
                    continue;
                }
                // Nút bán không còn ở khách thuê này: lần đặt đã đi theo nó lúc tách, và có thể đã thành ở đó. Giữ điểm lại.
                let unit = OrgId::from_uuid(row.unit_id);
                if OrgTree::contains(&read, tenant.id(), unit).await? {
                    later(self.drop_purchase(tenant, row.id).await, row.id);
                }
            }
        }
    }

    /// Đi hết mọi đơn có khách: sau khi hai khách thuê gộp lại, hay module vừa chạy lại sau khi bị tắt.
    pub(crate) async fn check_everything(&self, tenant: &TenantContext) -> Result<(), Error> {
        let Some(purchases) = self.purchases() else { return Ok(()) };
        let mut after = Uuid::nil();
        loop {
            let ids = purchases.ids_after(tenant, after).await?;
            let Some(last) = ids.last() else { break };
            after = *last;
            for ids in ids.chunks(ASKED) {
                for purchase in purchases.purchases(tenant, ids).await? {
                    later(self.settle_purchase(tenant, &purchase, true).await, purchase.id);
                }
            }
        }
        self.check_purchases(tenant, false).await
    }

    /// Bỏ các dấu "đã bỏ trước khi lấy" đã cũ.
    pub(crate) async fn drop_marks(&self, tenant: &TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let delete = transaction.delete::<Mark>();
        delete.filter(Mark::CREATED_AT.lte(Timestamp::now() - MARK_KEPT)).exec().await?;
        transaction.commit().await
    }
}

/// Một đơn hỏng không chặn các đơn khác: ghi log, lượt sau làm lại.
fn later(result: Result<(), Error>, order: Uuid) {
    if let Err(error) = result {
        tracing::warn!(code = error.code(), %order, "the points of an order are checked again later");
    }
}

/// Phần `orders` gọi: cài [`Loyalty`].
pub(crate) struct Points(pub(crate) Arc<CustomerService>);

#[autoxide_kernel::async_trait]
impl Loyalty for Points {
    async fn price_points(
        &self,
        tenant: &TenantContext,
        query: PointsQuery<'_>,
    ) -> Result<Option<PointsOffer>, Error> {
        self.0.price(tenant, query).await
    }

    async fn open_order(
        &self,
        tenant: &TenantContext,
        purchase: &Purchase,
        spent: Option<PointsSpent>,
    ) -> Result<(), Error> {
        self.0.open_purchase(tenant, purchase, spent).await
    }

    async fn drop_order(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error> {
        self.0.drop_purchase(tenant, order_id).await
    }

    async fn order_changed(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error> {
        self.0.changed_purchase(tenant, order_id).await
    }

    fn plug_purchases(&self, purchases: Arc<dyn Purchases>) -> Result<(), Error> {
        let twice = |_| Error::internal("the orders of `customers` were plugged in twice");
        self.0.purchases.set(purchases).map_err(twice)
    }
}
