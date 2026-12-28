//! Chương trình khách hàng thường xuyên, với một `orders` GIẢ ([`FakeOrders`]) để dựng được mọi tình huống: tin tới muộn, tới hai lần, đơn ở khách thuê khác. Đi cùng `orders` thật thì ở
//! `modules/orders/src/tests/points.rs`.
//!
//! [`Club::audit`] soát lại từng điểm; gọi nó ở cuối mọi kịch bản.

mod accounts;
mod files;
mod joining;
mod merging;
mod moving;
mod notices;
mod orders;
mod papers;
mod people;
mod plans;
mod program;
mod races;
mod random;
mod review;
mod review2;
mod review3;
mod review4;
mod review5;
mod review6;
mod rights;
mod rounds;
mod tiers;

use std::collections::BTreeMap;
use std::sync::Mutex;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use serde::{Deserialize, Serialize};

use super::*;
use crate::api::{
    Loyalty, PURCHASES_MAX, PointsLine, PointsOffer, PointsQuery, PointsSpent, Purchase,
    PurchasePart, PurchaseState, Purchases,
};
use crate::loyalty::book::{events_of, held};
use crate::loyalty::entity::{Bucket, Entry, Fact, Member, PointsOrder, fact, kind, order_status};
use crate::loyalty::purse::{Lost, Purse, replay};

/// 10 giờ sáng 20/8/2026 ở Việt Nam.
pub(super) const OPENING: &str = "2026-08-20T03:00:00Z";
pub(super) const VND: Currency = Currency::VND;

pub(super) fn at(raw: &str) -> Timestamp {
    Timestamp::parse_rfc3339(raw).unwrap()
}

/// `orders` giả: các đơn của từng khách thuê, sửa thẳng rồi báo.
#[derive(Default)]
pub(super) struct FakeOrders(Mutex<BTreeMap<Uuid, (Uuid, Purchase)>>);

impl FakeOrders {
    /// Mỗi lần đổi là một phiên bản mới, như `orders` thật.
    pub(super) fn set(&self, tenant: &TenantContext, purchase: Purchase) {
        let mut all = self.0.lock().unwrap();
        let before = all.get(&purchase.id).map_or(purchase.placed_at, |(_, one)| one.version);
        let purchase = purchase.as_of(before + Duration::from_micros(1));
        all.insert(purchase.id, (tenant.id().as_uuid(), purchase));
    }

    pub(super) fn get(&self, id: Uuid) -> Purchase {
        self.0.lock().unwrap()[&id].1.clone()
    }

    /// Đơn sang khách thuê khác, như khi tách, gộp.
    pub(super) fn send(&self, id: Uuid, tenant: &TenantContext) {
        self.0.lock().unwrap().get_mut(&id).unwrap().0 = tenant.id().as_uuid();
    }
}

#[autoxide_kernel::async_trait]
impl Purchases for FakeOrders {
    async fn purchases(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<Purchase>, Error> {
        assert!(ids.len() <= PURCHASES_MAX);
        let all = self.0.lock().unwrap();
        let here = ids.iter().filter_map(|id| all.get(id));
        let here = here.filter(|(owner, _)| *owner == tenant.id().as_uuid());
        Ok(here.map(|(_, purchase)| purchase.clone()).collect())
    }

    async fn ids_after(&self, tenant: &TenantContext, after: Uuid) -> Result<Vec<Uuid>, Error> {
        let all = self.0.lock().unwrap();
        let here = all.iter().filter(|(_, (owner, _))| *owner == tenant.id().as_uuid());
        Ok(here.map(|(id, _)| *id).filter(|id| *id > after).take(3).collect())
    }
}

/// Cửa hàng đang có chương trình: 1 điểm mỗi 10.000 đ, 1 điểm = 100 đ, hết hạn sau 12 tháng, trả được tới 50% đơn; hạng bạc từ 1 triệu, hạng vàng từ 5 triệu tích gấp đôi.
pub(super) struct Club {
    pub app: TestApp,
    pub orders: Arc<FakeOrders>,
    /// Khách thuê đang làm việc, và người gọi REST ở đó.
    pub here: TenantContext,
    pub who: &'static str,
}

impl std::ops::Deref for Club {
    type Target = TestApp;

    fn deref(&self) -> &TestApp {
        &self.app
    }
}

/// Thân lệnh tham gia của một người lớn, đủ mọi thứ phải khai.
pub(super) fn joins() -> Value {
    json!({"agreed": true, "birth_date": "1990-01-01", "identity_number": "001090000123"})
}

/// Thân lệnh lập quy tắc, với các trường của `change`; `null` thì bỏ trường.
pub(super) fn rules(change: Value) -> Value {
    let mut body = json!({
        "starts_on": "2026-08-20",
        "ends_on": "2999-12-31",
        "name": "Hội bạn Ada",
        "terms": "Mua hàng thì có điểm.",
        "seller_name": "Cửa hàng Ví Dụ",
        "seller_address": "1 Đường Ví Dụ",
        "seller_phone": "0912 000 000",
        "area": "Toàn quốc",
        "earn_points": 1,
        "earn_per_minor": 10_000,
        "point_value_minor": 100,
        "expiry_months": 12,
        // Các test khác đổi quy tắc tuỳ ý; bộ kiểm "không lấy bớt điều đã hứa" có test riêng (`review5.rs`).
        "worse_reason": "Cơ quan nhà nước yêu cầu",
        "tiers": [
            {"name": "Bạc", "threshold": 1_000_000},
            {"name": "Vàng", "threshold": 5_000_000, "earn_percent": 200, "benefits": "Tích gấp đôi",
                "price_list_id": Uuid::from_u128(0x601d)},
        ],
    });
    for (name, value) in change.as_object().unwrap() {
        if value.is_null() {
            body.as_object_mut().unwrap().remove(name);
        } else {
            body[name] = value.clone();
        }
    }
    body
}

pub(super) async fn club(test: &TestDatabase) -> Club {
    let club = open(test).await;
    ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
    club
}

/// Cửa hàng chưa có quy tắc nào.
pub(super) async fn open(test: &TestDatabase) -> Club {
    // Đặt giờ TRƯỚC khi dựng: core chỉ chạy việc hằng ngày cho khách thuê đã có từ trước giờ đó.
    test.clock().set(at(OPENING));
    let club = Club::over(shop(test).await);
    club.clock().set(at(OPENING));
    club
}

/// Khách đang mua gì: (tiền, tiền trước khuyến mại, nhóm hàng theo luật).
pub(super) type Goods = (i64, i64, Vec<String>);

pub(super) fn goods(amount: i64) -> Goods {
    (amount, amount, Vec::new())
}

impl Club {
    pub(super) fn over(app: TestApp) -> Club {
        let orders = Arc::new(FakeOrders::default());
        let loyalty = app.api::<dyn Loyalty>().unwrap();
        loyalty.plug_purchases(orders.clone()).unwrap();
        let here = app.default_tenant();
        Club { app, orders, here, who: "boss" }
    }

    /// Từ nay làm việc ở khách thuê `tenant`, bằng tài khoản `who`.
    pub(super) fn go(&mut self, tenant: &TenantContext, who: &'static str) {
        (self.here, self.who) = (tenant.clone(), who);
    }

    pub(super) fn loyalty(&self) -> Arc<dyn Loyalty> {
        self.app.api::<dyn Loyalty>().unwrap()
    }

    pub(super) fn day(&self) -> Date {
        crate::law::today()
    }

    /// Thêm một khách đã tham gia; trả ID.
    pub(super) async fn member(&self, name: &str) -> Uuid {
        let id = customer(self, self.who, json!({ "name": name })).await;
        self.enrol(uuid(&id)).await;
        uuid(&id)
    }

    pub(super) async fn enrol(&self, id: Uuid) -> Value {
        let body = Some(joins());
        ok(self, "POST", &format!("/{id}/membership"), self.who, body).await
    }

    pub(super) async fn seen(&self, id: Uuid) -> Value {
        ok(self, "GET", &format!("/{id}/membership"), self.who, None).await
    }

    pub(super) async fn points(&self, id: Uuid) -> i64 {
        self.seen(id).await["points"].as_i64().unwrap()
    }

    /// Nhân viên cộng (hay bớt) điểm.
    pub(super) async fn gives(&self, id: Uuid, points: i64) {
        let key = Uuid::now_v7().to_string();
        let body = json!({"key": key, "points": points, "reason": "goodwill", "note": "test"});
        ok(self, "POST", &format!("/{id}/points"), self.who, Some(body)).await;
    }

    pub(super) async fn price(
        &self,
        customer: Uuid,
        wanted: i64,
        lines: &[Goods],
        preview: bool,
    ) -> Result<Option<PointsOffer>, Error> {
        let lines: Vec<PointsLine> =
            lines.iter().map(|(a, n, groups)| PointsLine::new(*a, *n, groups.clone())).collect();
        let query = PointsQuery::new(customer, VND, wanted, &lines).looking(preview);
        self.loyalty().price_points(&self.here, query).await
    }

    /// Đặt một đơn các hàng `lines`, trả bằng `points` điểm. Chưa báo `orders` đã thành đơn.
    pub(super) async fn places(
        &self,
        customer: Uuid,
        lines: &[Goods],
        points: i64,
    ) -> Result<Uuid, Error> {
        let offer = self.price(customer, points, lines, false).await?;
        let purchase = self.opens(customer, lines, offer).await?;
        let id = purchase.id;
        self.orders.set(&self.here, purchase);
        Ok(id)
    }

    /// Lấy điểm cho một lần đặt đã xin giá là `offer`. Lần đặt chưa thành đơn: `orders` chưa biết tới nó.
    pub(super) async fn opens(
        &self,
        customer: Uuid,
        lines: &[Goods],
        offer: Option<PointsOffer>,
    ) -> Result<Purchase, Error> {
        let used = offer.filter(|offer| offer.used > 0);
        let id = Uuid::now_v7();
        let parts = lines.iter().enumerate().map(|(at, (amount, _, groups))| {
            let shares = used.iter().flat_map(|offer| &offer.lines);
            let off: i64 = shares.filter(|(line, _)| *line == at).map(|(_, off)| off).sum();
            let part = PurchasePart::new(Uuid::now_v7(), amount - off, Some(groups.clone()));
            part.paid_with_points(off, 0)
        });
        let unit = root_of(self.here.id());
        let purchase = Purchase::new(id, unit, customer, VND, Timestamp::now());
        let purchase = purchase.with_parts(parts.collect());
        let spent =
            used.map(|offer| PointsSpent { points: offer.used, amount_minor: offer.used_minor });
        self.loyalty().open_order(&self.here, &purchase, spent).await?;
        Ok(purchase)
    }

    /// `orders` nói đơn vừa đổi.
    pub(super) async fn told(&self, id: Uuid) {
        self.loyalty().order_changed(&self.here, id).await.unwrap();
    }

    /// Đơn `id` đổi theo `change`, rồi báo.
    pub(super) async fn turns(&self, id: Uuid, change: impl FnOnce(Purchase) -> Purchase) {
        self.orders.set(&self.here, change(self.orders.get(id)));
        self.told(id).await;
    }

    pub(super) async fn completes(&self, id: Uuid) {
        self.turns(id, |purchase| purchase.completed(Timestamp::now(), true)).await;
    }

    pub(super) async fn cancels(&self, id: Uuid) {
        self.turns(id, Purchase::cancelled).await;
    }

    /// Mọi thứ ở dòng `line` của đơn quay về.
    pub(super) async fn returns(&self, id: Uuid, line: usize) {
        self.turns(id, |mut purchase| {
            let part = &mut purchase.parts[line];
            part.returned_minor = part.total_minor;
            part.points_returned_minor = part.points_minor;
            purchase
        })
        .await;
    }

    /// Mua xong một đơn `amount` đồng.
    pub(super) async fn buys(&self, customer: Uuid, amount: i64) -> Uuid {
        let id = self.places(customer, &[goods(amount)], 0).await.unwrap();
        self.completes(id).await;
        id
    }

    /// Tới ngày `day` (0 giờ 30 ở Việt Nam) và chạy việc đầu ngày.
    pub(super) async fn morning_of(&self, day: &str) {
        let day = Date::parse_from_str(day, "%Y-%m-%d").unwrap();
        let night = day.pred().unwrap().start_of_day_utc() + Duration::from_mins(17 * 60 + 30);
        self.clock().set(night);
        self.start_day().await;
    }

    pub(super) async fn start_day(&self) {
        run(&self.app, &self.here, &Day {}).await;
    }

    pub(super) async fn reconcile(&self) {
        run(&self.app, &self.here, &Hour {}).await;
    }

    pub(super) async fn audit(&self) {
        audit(&self.here).await;
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Day {}

impl Job for Day {
    const KIND: &'static str = crate::loyalty::daily::START_DAY;
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Hour {}

impl Job for Hour {
    const KIND: &'static str = crate::loyalty::daily::RECONCILE;
}

/// Xếp job `job` ở `tenant` rồi chạy tới khi hết việc.
pub(super) async fn run(app: &TestApp, tenant: &TenantContext, job: &impl Job) {
    let write = tenant.db().begin_write().await.unwrap();
    let queue = JobQueue::new("customers");
    queue.enqueue(&write, tenant, job, EnqueueOptions::default()).await.unwrap();
    write.commit().await.unwrap();
    settle(app).await;
}

/// Tổng sổ = tổng các ngăn = số dư; tính lại từ đầu ra đúng túi đang có, kể cả phần đã mất; điểm của từng đơn khớp với các dòng sổ và các việc của nó.
pub(super) async fn audit(tenant: &TenantContext) {
    let transaction = tenant.db().begin_write().await.unwrap();
    let read = &transaction;
    let members = read.find::<Member>().all().await.unwrap();
    let buckets = read.find::<Bucket>().all().await.unwrap();
    let entries = read.find::<Entry>().all().await.unwrap();
    let orders = read.find::<PointsOrder>().all().await.unwrap();
    let facts = read.find::<Fact>().all().await.unwrap();
    let today = crate::law::today();
    for member in &members {
        let id = member.customer_id;
        let own: Vec<_> = buckets.iter().filter(|b| b.customer_id == id).cloned().collect();
        let sum = |kinds: &[&str]| -> i64 {
            let own = entries.iter().filter(|e| e.customer_id == id);
            let own = own.filter(|e| kinds.is_empty() || kinds.contains(&e.kind.as_str()));
            own.map(|e| e.points).sum()
        };
        let points: i64 = own.iter().map(|b| b.points).sum();
        assert_eq!((points, sum(&[])), (member.points, member.points), "customer {id}");
        // Nợ và điểm cùng tiền tệ không cùng tồn tại; điểm chỉ có ở lần tham gia này.
        for one in own.iter().filter(|b| b.points > 0) {
            assert!(member.left_at.is_none() && one.era == member.era, "{one:?}");
            assert!(own.iter().all(|b| b.points >= 0 || b.currency != one.currency), "{id}");
        }
        // Lượt đầu ngày có thể chưa bỏ điểm vừa quá hạn: bỏ ở cả hai bên rồi mới so.
        let mut stored = Purse { held: own.into_iter().map(held).collect(), ..Purse::default() };
        stored.lost = Lost {
            expired: sum(&[kind::EXPIRE]),
            forfeited: sum(&[kind::FORFEIT]),
            converted: sum(&[kind::CONVERT]),
        };
        stored.expire(today);
        let again = replay(events_of(&transaction, id).await.unwrap(), today);
        assert_eq!(stored.lost, again.lost, "customer {id}");
        assert_eq!(stored.sorted(), again.sorted(), "customer {id}");
    }
    let known: Vec<Uuid> = members.iter().map(|member| member.customer_id).collect();
    assert!(buckets.iter().all(|one| known.contains(&one.customer_id)));
    let empty = |one: &&Bucket| one.points == 0 && one.credit_minor == 0;
    assert_eq!(buckets.iter().find(empty), None);
    assert!(facts.iter().all(|one| known.contains(&one.customer_id)));
    assert!(entries.iter().all(|one| known.contains(&one.customer_id)));
    for order in &orders {
        let own = |kinds: &[&str]| -> i64 {
            let own = entries.iter().filter(|e| e.order_id == Some(order.id));
            own.filter(|e| kinds.contains(&e.kind.as_str())).map(|e| e.points).sum()
        };
        let of = |kind: &str| -> Vec<&Fact> {
            facts.iter().filter(|one| one.order_id == Some(order.id) && one.kind == kind).collect()
        };
        let (spends, backs) = (of(fact::SPEND), of(fact::BACK));
        let sums = (
            spends.iter().map(|one| one.points).sum::<i64>(),
            spends.iter().map(|one| one.points * one.value_minor).sum::<i64>(),
            spends.iter().map(|one| one.returned).sum::<i64>(),
            spends.iter().map(|one| one.returned * one.value_minor).sum::<i64>(),
            backs.iter().map(|one| one.points).sum::<i64>(),
        );
        let row =
            (order.spent, order.spent_minor, order.returned, order.returned_minor, order.returned);
        assert_eq!(sums, row, "{order:?}");
        assert!(order.returned <= order.spent && order.earned >= 0);
        if order.status == order_status::RELEASED {
            assert_eq!((order.returned, order.earned), (order.spent, 0), "{order:?}");
        }
        assert_eq!(own(&[kind::SPEND, kind::REFUND]), order.returned - order.spent, "{order:?}");
        assert_eq!(own(&[kind::EARN, kind::REVERSE]), order.earned, "{order:?}");
    }
    transaction.rollback().await.unwrap();
}

/// Các dòng sổ của một khách, cũ trước: (loại, số điểm).
pub(super) async fn ledger(club: &Club, id: Uuid) -> Vec<(String, i64)> {
    let rows = ok(club, "GET", &format!("/{id}/points?order=asc&limit=200"), club.who, None).await;
    let rows = rows.as_array().unwrap().clone();
    rows.iter().map(|row| (text(&row["kind"]), row["points"].as_i64().unwrap())).collect()
}

/// Như [`ledger`], viết gọn để so.
pub(super) fn lines(expected: &[(&str, i64)]) -> Vec<(String, i64)> {
    expected.iter().map(|(kind, points)| ((*kind).to_owned(), *points)).collect()
}

pub(super) fn unit(tenant: &TenantContext) -> OrgId {
    root_of(tenant.id())
}

pub(super) fn is_open(purchase: &Purchase) -> bool {
    purchase.state == PurchaseState::Open
}
