//! Điểm thưởng của đơn ở nhiều nút, với `orders` thật: đi bừa rồi so với số tính riêng từ các dòng đơn, và những chỗ lần kiểm độc lập đã phá được.

use std::collections::BTreeMap as Map;

use autoxide_kernel::error::Error;

use super::super::world::shop;
use super::*;

struct Rng(u64);

impl Rng {
    fn next(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % below
    }

    fn pick<'a, T>(&mut self, all: &'a [T]) -> Option<&'a T> {
        if all.is_empty() { None } else { all.get(self.next(all.len() as u64) as usize) }
    }
}

struct Named(&'static str);

impl autoxide_kernel::module::Module for Named {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new(self.0, "Only a name, for tests.")
    }

    fn start(&mut self, _: &mut autoxide_kernel::module::StartContext<'_>) -> Result<(), Error> {
        Ok(())
    }
}

pub(super) struct Earth {
    pub(super) app: TestApp,
    pub(super) tree: Tree,
    /// Nút → hàng bán ở nút đó.
    pub(super) goods: Map<Uuid, String>,
}

fn host_principal() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), host().into_iter().map(str::to_owned))
}

pub(super) async fn earth(test: &TestDatabase) -> Earth {
    let app = builder(test)
        .tenant("acme")
        .principal_in("acme", "acme", host_principal())
        .build()
        .await
        .unwrap();
    app.clock().set(Timestamp::now() + Duration::from_days(1));
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned().plant(&acme).await;
    let mut goods = Map::new();
    for (tail, unit) in [("r", tree.root), ("a", tree.a), ("a1", tree.a1), ("b", tree.b)] {
        let (_, pan) = shop(&app, "acme", unit, unit, tail).await;
        goods.insert(unit.as_uuid(), pan);
    }
    let mut body = rules(&vietnam_day());
    body["expiry_months"] = Value::Null;
    ok(&app, "acme", "POST", "/customers/loyalty/versions", Some(body)).await;
    Earth { app, tree, goods }
}

impl Earth {
    pub(super) async fn acme(&self) -> TenantContext {
        self.app.tenant("acme").await.unwrap()
    }

    pub(super) async fn member(&self, name: &str, unit: OrgId, gift: i64) -> String {
        let who = "acme";
        let made = ok(
            &self.app,
            who,
            "POST",
            "/customers",
            Some(json!({"name": name, "org_id": unit.as_uuid()})),
        )
        .await;
        ok(
            &self.app,
            who,
            "POST",
            &format!("/customers/{}/membership", id(&made)),
            Some(json!({"agreed": true, "birth_date": "1990-01-01", "identity_number": "001090000123"})),
        )
        .await;
        if gift > 0 {
            gives(&self.app, who, &id(&made), gift).await;
        }
        id(&made)
    }

    pub(super) async fn places(
        &self,
        unit: OrgId,
        customer: &str,
        count: i64,
        points: i64,
    ) -> Value {
        let goods = &self.goods[&unit.as_uuid()];
        let mut body = entered(
            &format!("k{}", Uuid::now_v7().simple()),
            unit.as_uuid(),
            goods,
            json!({"customer_id": customer}),
        );
        body["lines"][0]["quantity"] = json!(count);
        if points > 0 {
            body["points"] = json!(points);
        }
        ok(&self.app, "acme", "POST", "/orders", Some(body)).await
    }

    pub(super) async fn tries(
        &self,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> Option<Value> {
        let (status, answer) = call(&self.app, "acme", method, uri, body).await;
        assert!(!status.is_server_error(), "{method} {uri}: {status} {answer}");
        status.is_success().then_some(answer["data"].clone())
    }

    pub(super) async fn step(&self, order: &str, what: &str) -> bool {
        let uri = format!("/orders/{order}");
        match what {
            "confirm" => self.tries("POST", &format!("{uri}/confirm"), None).await.is_some(),
            "ship" | "deliver" => {
                self.tries("POST", &format!("{uri}/{what}"), Some(json!({}))).await.is_some()
            }
            "complete" => self.tries("POST", &format!("{uri}/complete"), None).await.is_some(),
            "cancel" => self
                .tries("POST", &format!("{uri}/cancel"), Some(json!({"reason": "other"})))
                .await
                .is_some(),
            "undeliver" => self
                .tries("POST", &format!("{uri}/undeliver"), Some(json!({"restock": true})))
                .await
                .is_some(),
            "pay" => {
                let seen = ok(&self.app, "acme", "GET", &uri, None).await;
                let due = minor(&seen["amounts"], "due_minor");
                if due == 0 {
                    return false;
                }
                let body = json!({"key": Uuid::now_v7(), "method": "bank_transfer", "amount_minor": due, "reference": format!("GD{}", Uuid::now_v7().simple())});
                self.tries("POST", &format!("{uri}/payments"), Some(body)).await.is_some()
            }
            "refund" => {
                let seen = ok(&self.app, "acme", "GET", &uri, None).await;
                let back = seen["amounts"]["refund_due_minor"].as_i64().unwrap_or(0);
                if back == 0 {
                    return false;
                }
                let body = json!({"key": Uuid::now_v7(), "method": "bank_transfer", "amount_minor": back, "reference": format!("HT{}", Uuid::now_v7().simple())});
                self.tries("POST", &format!("{uri}/refunds"), Some(body)).await.is_some()
            }
            "reverse" => {
                let seen = ok(&self.app, "acme", "GET", &uri, None).await;
                let Some(first) = seen["payments"]
                    .as_array()
                    .and_then(|all| all.iter().rev().find(|one| one["kind"] == "payment"))
                    .cloned()
                else {
                    return false;
                };
                let uri = format!("{uri}/payments/{}/reverse", text(&first["id"]));
                self.tries("POST", &uri, Some(json!({"note": "x"}))).await.is_some()
            }
            "return" => {
                let seen = ok(&self.app, "acme", "GET", &uri, None).await;
                let part = seen["lines"][0]["parts"][0]["id"].clone();
                let body = json!({"order_id": order, "key": Uuid::now_v7(), "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
                let Some(back) = self.tries("POST", "/orders/returns", Some(body)).await else {
                    return false;
                };
                self.tries(
                    "POST",
                    &format!("/orders/returns/{}/receive", id(&back)),
                    Some(json!({})),
                )
                .await
                .is_some()
            }
            _ => unreachable!(),
        }
    }

    pub(super) async fn settle(&self, order: &str, steps: &[&str]) {
        for what in steps {
            assert!(self.step(order, what).await, "{what} of {order}");
        }
    }
}

/// Điểm mà đơn đáng làm đổi số dư: −đã dùng + trả lại + tích.
pub(super) async fn worth(tenant: &TenantContext, order: &str, spent: i64) -> i64 {
    let read = tenant.db().read_latest();
    let row = read.find::<Order>().filter(Order::ID.eq(uuid(order))).one().await.unwrap().unwrap();
    let parts = read
        .find::<Part>()
        .filter(Part::ORDER_ID.eq(row.id))
        .filter(Part::KIND.ne(line_kind::SHIPPING.to_owned()))
        .all()
        .await
        .unwrap();
    assert_eq!(parts.len(), 1);
    let part = &parts[0];
    if row.status == status::CANCELLED {
        return 0;
    }
    let (count, back) = (part.quantity, part.returned_quantity);
    let money = spent * 100;
    let returned = (money / count * back + (money % count).min(back)) / 100;
    let mut change = returned - spent;
    let owes = row.total_minor - row.returned_minor > row.paid_minor - row.refunded_minor;
    if row.status == status::COMPLETED && !owes {
        change += (part.total_minor - row.returned_minor) / 10_000;
    }
    change
}

async fn ledger(app: &TestApp, customer: &str) -> i64 {
    let (mut sum, mut cursor) = (0, String::new());
    loop {
        let (status, page) = call(
            app,
            "acme",
            "GET",
            &format!("/customers/{customer}/points?limit=200{cursor}"),
            None,
        )
        .await;
        assert!(status.is_success(), "{page}");
        sum += page["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["points"].as_i64().unwrap())
            .sum::<i64>();
        match page["pagination"]["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => return sum,
        }
    }
}

const GIFT: i64 = 50_000;

/// Nhiều bước ngẫu nhiên ở mọi nút, xen gộp hồ sơ; cuối cùng số dư phải đúng bằng tính tay từ `orders`.
#[tokio::test]
async fn ngau_nhien_moi_nut() {
    for seed in [1_u64, 2] {
        TestDatabase::run(async |test| {
            let earth = earth(test).await;
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let units = [earth.tree.root, earth.tree.a, earth.tree.a1, earth.tree.b];
            let mut people: Vec<(String, OrgId, i64)> = Vec::new();
            for unit in units {
                for name in ["X", "Y"] {
                    people.push((earth.member(name, unit, GIFT).await, unit, GIFT));
                }
            }
            // (đơn, khách lúc đặt, điểm)
            let mut orders: Vec<(String, String, i64)> = Vec::new();
            let mut alias: Map<String, String> = Map::new();
            let mut log: Vec<String> = Vec::new();
            for _ in 0..220 {
                match rng.next(20) {
                    0..=3 => {
                        let unit = *rng.pick(&units).unwrap();
                        let near: Vec<_> = people
                            .iter()
                            .filter(|one| !alias.contains_key(&one.0))
                            .cloned()
                            .collect();
                        let Some(who) = rng.pick(&near).cloned() else { continue };
                        let (count, spend) = (1 + rng.next(3) as i64, rng.next(4) as i64 * 77);
                        let made = earth.places(unit, &who.0, count, spend).await;
                        orders.push((id(&made), who.0, spend));
                    }
                    4 if rng.next(3) == 0 => {
                        // Gộp hai hồ sơ cùng nút.
                        let unit = *rng.pick(&units).unwrap();
                        let pair: Vec<String> = people
                            .iter()
                            .filter(|one| one.1 == unit && !alias.contains_key(&one.0))
                            .map(|one| one.0.clone())
                            .collect();
                        let [keep, gone] = pair.as_slice() else { continue };
                        let body = json!({"source_id": gone, "source_version": "*"});
                        let (status, answer) = call_at(
                            &earth.app,
                            "acme",
                            "POST",
                            &format!("/customers/{keep}/merge"),
                            "*",
                            Some(body),
                        )
                        .await;
                        assert!(status.is_success(), "{answer}");
                        log.push(format!("profile {gone} -> {keep}"));
                        alias.insert(gone.clone(), keep.clone());
                    }
                    5 => {
                        if rng.next(3) == 0 {
                            pass(&earth.app, Duration::from_days(1)).await
                        } else {
                            drain(&earth.app).await
                        }
                    }
                    _ => {
                        let Some(order) = rng.pick(&orders).cloned() else { continue };
                        let what = [
                            "confirm",
                            "ship",
                            "deliver",
                            "pay",
                            "complete",
                            "confirm",
                            "ship",
                            "deliver",
                            "pay",
                            "complete",
                            "confirm",
                            "ship",
                            "deliver",
                            "pay",
                            "complete",
                            "return",
                            "return",
                            "return",
                            "cancel",
                            "reverse",
                            "refund",
                            "undeliver",
                        ];
                        let first = rng.next(what.len() as u64) as usize;
                        let mut done = 0;
                        for at in 0..9 {
                            if earth.step(&order.0, what[(first + at) % what.len()]).await {
                                done += 1;
                            }
                            if done == 2 {
                                break;
                            }
                        }
                    }
                }
            }
            drain(&earth.app).await;
            pass(&earth.app, Duration::from_hours(2)).await;
            let acme = earth.acme().await;
            let mut expected: Map<String, i64> = Map::new();
            let last = |one: &str| alias.get(one).cloned().unwrap_or_else(|| one.to_owned());
            for person in &people {
                *expected.entry(last(&person.0)).or_default() += person.2;
            }
            for (order, who, spent) in &orders {
                *expected.get_mut(&last(who)).unwrap() += worth(&acme, order, *spent).await;
            }
            let mut wrong = Vec::new();
            for (who, expected) in &expected {
                let there = points(&earth.app, "acme", who).await;
                let sum = ledger(&earth.app, who).await;
                if (there, sum) != (*expected, *expected) {
                    wrong
                        .push(format!("{who}: balance {there}, ledger {sum}, expected {expected}"));
                }
            }
            assert!(wrong.is_empty(), "seed {seed}: {wrong:#?} {}", log.join("; "));
            audit_tenant(&earth.app, &acme).await;
        })
        .await
        .unwrap();
    }
}

/// Đơn đã giao, trả một phần bằng điểm. Người giữ EMAIL ghi trên đơn đòi xoá dữ liệu (hồ sơ khách không ghi email đó) rồi trả hàng: điểm đã dùng không về.
#[tokio::test]
async fn xoa_theo_email_roi_tra_hang() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::privacy::{Subject, SubjectData as _};
        let earth = earth(test).await;
        let ada = earth.member("Ada", earth.tree.a, 1_000).await;
        let order = earth.places(earth.tree.a, &ada, 1, 200).await;
        earth.settle(&id(&order), &["confirm", "ship", "deliver"]).await;
        drain(&earth.app).await;
        assert_eq!(points(&earth.app, "acme", &ada).await, 800);
        let acme = earth.acme().await;
        crate::people::People
            .erase(&acme, &Subject::Email("ada@example.com".into()))
            .await
            .unwrap();
        earth.settle(&id(&order), &["return"]).await;
        drain(&earth.app).await;
        pass(&earth.app, Duration::from_days(2)).await;
        assert_eq!(
            points(&earth.app, "acme", &ada).await,
            1_000,
            "200 điểm của món đã trả phải về"
        );
    })
    .await
    .unwrap();
}

/// Huỷ rồi, tin huỷ chưa tới thì người giữ email đòi xoá: điểm đã dùng vẫn về.
#[tokio::test]
async fn huy_roi_xoa_theo_email() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::privacy::{Subject, SubjectData as _};
        let earth = earth(test).await;
        let ada = earth.member("Ada", earth.tree.root, 1_000).await;
        let order = earth.places(earth.tree.a, &ada, 1, 200).await;
        drain(&earth.app).await;
        earth.settle(&id(&order), &["cancel"]).await;
        let acme = earth.acme().await;
        crate::people::People
            .erase(&acme, &Subject::Email("ada@example.com".into()))
            .await
            .unwrap();
        drain(&earth.app).await;
        pass(&earth.app, Duration::from_days(2)).await;
        assert_eq!(points(&earth.app, "acme", &ada).await, 1_000, "đơn đã huỷ mà điểm treo mãi");
    })
    .await
    .unwrap();
}

/// Lần đặt đứt giữa chừng: đã lấy điểm, chưa thành đơn. Gửi lại thì thành một đơn, không gửi lại thì điểm về. Khách và đơn cùng nút hay khác nút.
#[tokio::test]
async fn dat_do_da_lay_diem() {
    TestDatabase::run(async |test| {
        let earth = earth(test).await;
        let (root, a) = (earth.tree.root, earth.tree.a);
        let mut cases = Vec::new();
        for (name, home, unit) in
            [("goc-a", root, a), ("a-goc", a, root), ("a-a", a, a), ("goc-goc", root, root)]
        {
            for again in [false, true] {
                let who = earth.member(name, home, 1_000).await;
                let body = entered(
                    &format!("{name}-{again}"),
                    unit.as_uuid(),
                    &earth.goods[&unit.as_uuid()],
                    json!({"customer_id": who, "points": 100}),
                );
                let made = ok(&earth.app, "acme", "POST", "/orders", Some(body.clone())).await;
                cases.push((name, again, who, body, made));
            }
        }
        let acme = earth.acme().await;
        let now = Timestamp::now();
        for (.., made) in &cases {
            crate::tests::world::force!(
                acme,
                made,
                STATUS = status::PLACING.to_owned(),
                STOCK = stock::TO_HOLD.to_owned(),
                NUMBER = None,
                PLACED_AT = None,
                STOCK_AT = now,
                CREATED_AT = now
            );
        }
        for (_, again, _, body, made) in &cases {
            for _ in 0..if *again { 2 } else { 0 } {
                let same = ok(&earth.app, "acme", "POST", "/orders", Some(body.clone())).await;
                assert_eq!(same["id"], made["id"]);
            }
        }
        drain(&earth.app).await;
        for _ in 0..3 {
            pass(&earth.app, Duration::from_mins(30)).await;
        }
        for (name, again, who, ..) in &cases {
            let read = acme.db().read_latest();
            let find = read.find::<Order>().filter(Order::CUSTOMER_ID.eq(Some(uuid(who))));
            let found = find.all().await.unwrap();
            let open = found.iter().filter(|one| one.status != status::CANCELLED).count() as i64;
            assert_eq!(open, i64::from(*again), "{name}");
            let there = points(&earth.app, "acme", who).await;
            assert_eq!(there, 1_000 - 100 * open, "{name} {again}");
        }
    })
    .await
    .unwrap();
}

/// `orders` tắt trên máy chủ lúc còn tin chưa giao, và hồ sơ khách gộp trong lúc đó. Bật lại: điểm đúng, đơn theo hồ sơ ở lại, và xoá dữ liệu theo hồ sơ đó chạm tới đơn.
#[tokio::test]
async fn orders_tat_roi_bat_lai() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::privacy::{Subject, SubjectData as _};
        let (ada, kept, order, clock) = {
            let earth = earth(test).await;
            let ada = earth.member("Ada", earth.tree.root, 1_000).await;
            let kept = earth.member("Ada B", earth.tree.root, 1_000).await;
            let first = earth.places(earth.tree.a, &ada, 1, 200).await;
            let second = earth.places(earth.tree.a, &ada, 1, 100).await;
            drain(&earth.app).await;
            earth.settle(&id(&first), &["cancel"]).await;
            earth.settle(&id(&second), &["confirm", "ship", "deliver", "pay", "complete"]).await;
            (ada, kept, first, Timestamp::now())
        };
        // Khách `acme` đã có trong database: chỉ mở lại, không khai lần nữa.
        async fn open(app: TestAppBuilder<'_>) -> TestApp {
            let app = app.multi_tenant().publish_users().build().await.unwrap();
            let acme = app.tenant("acme").await.unwrap();
            app.users().set("acme", host_principal().in_tenant(acme.id()));
            app
        }
        {
            let core = TestApp::builder(test)
                .module(Named("auth"))
                .module(Named("address"))
                .module(Named("mail"));
            let app = depended(core).module_turned_off(crate::module());
            let app = open(app).await;
            app.clock().set(clock + Duration::from_mins(1));
            drain(&app).await;
            let body = json!({"source_id": ada, "source_version": "*"});
            let uri = format!("/customers/{kept}/merge");
            ok(&app, "acme", "POST", &uri, Some(body)).await;
            drain(&app).await;
        }
        let app = open(builder(test)).await;
        app.clock().set(clock + Duration::from_mins(5));
        drain(&app).await;
        pass(&app, Duration::from_hours(2)).await;
        assert_eq!(points(&app, "acme", &kept).await, 2_000 - 100 + 9);
        let uri = format!("/orders?customer_id={kept}");
        assert_eq!(ok(&app, "acme", "GET", &uri, None).await.as_array().unwrap().len(), 2);
        let acme = app.tenant("acme").await.unwrap();
        crate::people::People.erase(&acme, &Subject::Contact(uuid(&kept))).await.unwrap();
        assert_eq!(row(&acme, &order).await.unwrap().buyer_phone, None);
    })
    .await
    .unwrap();
}
