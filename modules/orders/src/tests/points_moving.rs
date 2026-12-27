//! Điểm thưởng khi tách, gộp khách thuê với `orders` thật: đi bừa rồi so với số tính riêng từ các dòng đơn, và những chỗ lần kiểm độc lập đã phá được.

use std::collections::BTreeMap as Map;

use autoxide_kernel::error::Error;
use autoxide_testkit::FakePlans;

use super::super::splitting::{Gateway, shop};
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

struct Earth {
    app: TestApp,
    tree: Tree,
    plans: FakePlans,
    /// Nút → (khách thuê đang giữ, hàng bán ở nút đó).
    at: Map<Uuid, (String, String)>,
}

fn host_principal() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), host().into_iter().map(str::to_owned))
}

async fn earth(test: &TestDatabase) -> Earth {
    let _ = Gateway::default();
    let plans = FakePlans::default();
    let app = builder(test)
        .plans(&plans)
        .tenant("acme")
        .tenant_dedicated("beta")
        .principal_in("beta", "beta", host_principal())
        .placement("s0")
        .placement("s1")
        .placement("s2")
        .principal_in("acme", "acme", host_principal())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(Timestamp::now() + Duration::from_days(1));
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned().plant(&acme).await;
    let mut at = Map::new();
    for (tail, unit) in [("r", tree.root), ("a", tree.a), ("a1", tree.a1), ("b", tree.b)] {
        let (_, pan, _) = shop(&app, "acme", unit, unit, tail).await;
        at.insert(unit.as_uuid(), ("acme".to_owned(), pan));
    }
    let mut body = rules(&vietnam_day());
    body["expiry_months"] = Value::Null;
    ok(&app, "acme", "POST", "/customers/loyalty/versions", Some(body.clone())).await;
    let beta = app.tenant("beta").await.unwrap();
    let write = autoxide_testkit::all_tenants(beta.database()).begin_write().await.unwrap();
    autoxide_kernel::tenancy::OrgTree::insert_root(&write, beta.id()).await.unwrap();
    write.commit().await.unwrap();
    body["name"] = json!("Hội beta");
    ok(&app, "beta", "POST", "/customers/loyalty/versions", Some(body)).await;
    Earth { app, tree, plans, at }
}

impl Earth {
    fn slug(&self, unit: Uuid) -> String {
        self.at[&unit].0.clone()
    }

    async fn split(&mut self, unit: OrgId, slug: &str, place: &str, below: &[OrgId]) {
        let from = self.slug(unit.as_uuid());
        let new = self.app.split_tenant(&from, unit, slug, place).await.unwrap();
        self.app.users().set(slug, host_principal().in_tenant(new.id()));
        for one in below.iter().chain([&unit]) {
            self.at.get_mut(&one.as_uuid()).unwrap().0 = slug.to_owned();
        }
    }

    async fn unite(&mut self, gone: &str, into: &str, under: Uuid) -> bool {
        if let Err(error) = self.app.merge_tenant(gone, into, OrgId::from_uuid(under)).await {
            let why = format!("{error:?}");
            assert!(why.contains("relocation_cycle"), "{why}");
            return false;
        }
        for one in self.at.values_mut().filter(|one| one.0 == gone) {
            one.0 = into.to_owned();
        }
        true
    }

    async fn member(&self, name: &str, unit: OrgId, gift: i64) -> String {
        let who = self.slug(unit.as_uuid());
        let made = ok(
            &self.app,
            &who,
            "POST",
            "/customers",
            Some(json!({"name": name, "org_id": unit.as_uuid()})),
        )
        .await;
        ok(
            &self.app,
            &who,
            "POST",
            &format!("/customers/{}/membership", id(&made)),
            Some(json!({"agreed": true})),
        )
        .await;
        if gift > 0 {
            gives(&self.app, &who, &id(&made), gift).await;
        }
        id(&made)
    }

    async fn places(&self, unit: OrgId, customer: &str, count: i64, points: i64) -> Value {
        let (who, goods) = self.at[&unit.as_uuid()].clone();
        let mut body = entered(
            &format!("k{}", Uuid::now_v7().simple()),
            unit.as_uuid(),
            &goods,
            json!({"customer_id": customer}),
        );
        body["lines"][0]["quantity"] = json!(count);
        if points > 0 {
            body["points"] = json!(points);
        }
        ok(&self.app, &who, "POST", "/orders", Some(body)).await
    }

    async fn tries(
        &self,
        who: &str,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> Option<Value> {
        let (status, answer) = call(&self.app, who, method, uri, body).await;
        assert!(!status.is_server_error(), "{method} {uri}: {status} {answer}");
        status.is_success().then_some(answer["data"].clone())
    }

    async fn step(&self, who: &str, order: &str, what: &str) -> bool {
        let uri = format!("/orders/{order}");
        match what {
            "confirm" => self.tries(who, "POST", &format!("{uri}/confirm"), None).await.is_some(),
            "ship" | "deliver" => {
                self.tries(who, "POST", &format!("{uri}/{what}"), Some(json!({}))).await.is_some()
            }
            "complete" => self.tries(who, "POST", &format!("{uri}/complete"), None).await.is_some(),
            "cancel" => self
                .tries(who, "POST", &format!("{uri}/cancel"), Some(json!({"reason": "other"})))
                .await
                .is_some(),
            "undeliver" => self
                .tries(who, "POST", &format!("{uri}/undeliver"), Some(json!({"restock": true})))
                .await
                .is_some(),
            "pay" => {
                let seen = ok(&self.app, who, "GET", &uri, None).await;
                let due = minor(&seen["amounts"], "due_minor");
                if due == 0 {
                    return false;
                }
                let body = json!({"key": Uuid::now_v7(), "method": "bank_transfer", "amount_minor": due, "reference": format!("GD{}", Uuid::now_v7().simple())});
                self.tries(who, "POST", &format!("{uri}/payments"), Some(body)).await.is_some()
            }
            "refund" => {
                let seen = ok(&self.app, who, "GET", &uri, None).await;
                let back = seen["amounts"]["refund_due_minor"].as_i64().unwrap_or(0);
                if back == 0 {
                    return false;
                }
                let body = json!({"key": Uuid::now_v7(), "method": "bank_transfer", "amount_minor": back, "reference": format!("HT{}", Uuid::now_v7().simple())});
                self.tries(who, "POST", &format!("{uri}/refunds"), Some(body)).await.is_some()
            }
            "reverse" => {
                let seen = ok(&self.app, who, "GET", &uri, None).await;
                let Some(first) = seen["payments"]
                    .as_array()
                    .and_then(|all| all.iter().rev().find(|one| one["kind"] == "payment"))
                    .cloned()
                else {
                    return false;
                };
                let uri = format!("{uri}/payments/{}/reverse", text(&first["id"]));
                self.tries(who, "POST", &uri, Some(json!({"note": "x"}))).await.is_some()
            }
            "return" => {
                let seen = ok(&self.app, who, "GET", &uri, None).await;
                let part = seen["lines"][0]["parts"][0]["id"].clone();
                let body = json!({"order_id": order, "key": Uuid::now_v7(), "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
                let Some(back) = self.tries(who, "POST", "/orders/returns", Some(body)).await
                else {
                    return false;
                };
                self.tries(
                    who,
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

    async fn settle(&self, order: &str, who: &str, steps: &[&str]) {
        for what in steps {
            assert!(self.step(who, order, what).await, "{what} of {order}");
        }
    }
}

/// Điểm mà đơn đáng làm đổi số dư: −đã dùng + trả lại + tích.
async fn worth(tenant: &TenantContext, order: &str, spent: i64) -> i64 {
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

async fn ledger(app: &TestApp, who: &str, customer: &str) -> i64 {
    let (mut sum, mut cursor) = (0, String::new());
    loop {
        let (status, page) =
            call(app, who, "GET", &format!("/customers/{customer}/points?limit=200{cursor}"), None)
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

/// Nhiều bước ngẫu nhiên, tách ba lần, gộp theo thứ tự ngẫu nhiên, gộp hồ sơ; cuối cùng số dư phải đúng bằng tính tay từ `orders`.
#[tokio::test]
async fn ngau_nhien_tach_gop() {
    for seed in [1_u64, 2] {
        TestDatabase::run(async |test| {
            let mut earth = earth(test).await;
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let units = [earth.tree.root, earth.tree.a, earth.tree.a1, earth.tree.b];
            let mut people: Vec<(String, OrgId, i64)> = Vec::new();
            for unit in units {
                for name in ["X", "Y"] {
                    people.push((earth.member(name, unit, GIFT).await, unit, GIFT));
                }
            }
            // (đơn, nút, khách lúc đặt, điểm)
            let mut orders: Vec<(String, OrgId, String, i64)> = Vec::new();
            let mut alias: Map<String, String> = Map::new();
            let mut splits = vec![0_u8, 1, 2];
            let mut log = Vec::new();
            let mut beta = true;
            for turn in 0..220 {
                let move_now = turn > 25 && rng.next(18) == 0;
                if move_now {
                    let tenants: std::collections::BTreeSet<String> = earth
                        .at
                        .values()
                        .map(|one| one.0.clone())
                        .chain(beta.then(|| "beta".to_owned()))
                        .collect();
                    let tenants: Vec<String> = tenants.into_iter().collect();
                    if !splits.is_empty() && (tenants.len() <= 2 || rng.next(3) != 0) {
                        let which = splits.remove(rng.next(splits.len() as u64) as usize);
                        let (a, a1, b, root) =
                            (earth.tree.a, earth.tree.a1, earth.tree.b, earth.tree.root);
                        let (unit, below): (OrgId, Vec<OrgId>) = match which {
                            // a1 còn nằm dưới a thì đi cùng.
                            0 if earth.slug(a1.as_uuid()) == earth.slug(a.as_uuid()) => {
                                (a, vec![a1])
                            }
                            0 => (a, vec![]),
                            1 => (a1, vec![]),
                            _ => (b, vec![]),
                        };
                        // Nút đang là gốc của một khách thuê, hay nút khác đang ở dưới nó sau một lần gộp: bỏ.
                        let mine = earth.slug(unit.as_uuid());
                        let alone = mine.starts_with('t')
                            && earth.at.iter().filter(|(_, one)| one.0 == mine).count()
                                <= 1 + below.len();
                        let _ = root;
                        if alone {
                            continue;
                        }
                        log.push(format!("split {which} from {mine}"));
                        earth.split(unit, &format!("t{which}"), &format!("s{which}"), &below).await;
                    } else if tenants.len() > 1 {
                        let gone = tenants
                            .iter()
                            .filter(|one| *one != "acme")
                            .nth(rng.next(tenants.len() as u64 - 1) as usize)
                            .unwrap()
                            .clone();
                        let others: Vec<String> =
                            tenants.iter().filter(|one| **one != gone).cloned().collect();
                        let into = rng.pick(&others).unwrap().clone();
                        let under = match into.as_str() {
                            "acme" => earth.tree.root,
                            "beta" => autoxide_kernel::tenancy::root_of(
                                earth.app.tenant("beta").await.unwrap().id(),
                            ),
                            "t0" => earth.tree.a,
                            "t1" => earth.tree.a1,
                            _ => earth.tree.b,
                        };
                        log.push(format!("merge {gone} into {into}"));
                        if earth.unite(&gone, &into, under.as_uuid()).await && gone == "beta" {
                            beta = false;
                        }
                    }
                    continue;
                }
                match rng.next(20) {
                    0..=3 => {
                        let unit = *rng.pick(&units).unwrap();
                        let here = earth.slug(unit.as_uuid());
                        let near: Vec<_> = people
                            .iter()
                            .filter(|one| {
                                !alias.contains_key(&one.0) && earth.slug(one.1.as_uuid()) == here
                            })
                            .cloned()
                            .collect();
                        let Some(who) = rng.pick(&near).cloned() else { continue };
                        let (count, spend) = (1 + rng.next(3) as i64, rng.next(4) as i64 * 77);
                        let made = earth.places(unit, &who.0, count, spend).await;
                        orders.push((id(&made), unit, who.0, spend));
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
                        let who = earth.slug(unit.as_uuid());
                        let body = json!({"source_id": gone, "source_version": "*"});
                        let (status, answer) = call_at(
                            &earth.app,
                            &who,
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
                        let who = earth.slug(order.1.as_uuid());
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
                            if earth.step(&who, &order.0, what[(first + at) % what.len()]).await {
                                done += 1;
                            }
                            if done == 2 {
                                break;
                            }
                        }
                    }
                }
            }
            loop {
                let left: std::collections::BTreeSet<String> = earth
                    .at
                    .values()
                    .map(|one| one.0.clone())
                    .chain(beta.then(|| "beta".to_owned()))
                    .filter(|one| one != "acme")
                    .collect();
                if left.is_empty() {
                    break;
                }
                let root = earth.tree.root.as_uuid();
                for gone in left {
                    let done = earth.unite(&gone, "acme", root).await;
                    if done && gone == "beta" {
                        beta = false;
                    }
                }
            }
            drain(&earth.app).await;
            pass(&earth.app, Duration::from_hours(2)).await;
            let acme = earth.app.tenant("acme").await.unwrap();
            let mut expected: Map<String, i64> = Map::new();
            let last = |one: &str| alias.get(one).cloned().unwrap_or_else(|| one.to_owned());
            for person in &people {
                *expected.entry(last(&person.0)).or_default() += person.2;
            }
            let mut states: Map<String, usize> = Map::new();
            for (order, _, who, spent) in &orders {
                *expected.get_mut(&last(who)).unwrap() += worth(&acme, order, *spent).await;
                let read = acme.db().read_latest();
                let row = read
                    .find::<Order>()
                    .filter(Order::ID.eq(uuid(order)))
                    .one()
                    .await
                    .unwrap()
                    .unwrap();
                *states.entry(row.status).or_default() += 1;
            }
            let mut wrong = Vec::new();
            for (who, expected) in &expected {
                let there = points(&earth.app, "acme", who).await;
                let sum = ledger(&earth.app, "acme", who).await;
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
        earth.settle(&id(&order), "acme", &["confirm", "ship", "deliver"]).await;
        drain(&earth.app).await;
        assert_eq!(points(&earth.app, "acme", &ada).await, 800);
        let acme = earth.app.tenant("acme").await.unwrap();
        crate::people::People
            .erase(&acme, &Subject::Email("ada@example.com".into()))
            .await
            .unwrap();
        earth.settle(&id(&order), "acme", &["return"]).await;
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

/// Như trên, nhưng huỷ khi khách một bên, đơn một bên, người giữ email đòi xoá ở bên có đơn, rồi gộp về.
#[tokio::test]
async fn tach_xoa_theo_email_gop() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::privacy::{Subject, SubjectData as _};
        let mut earth = earth(test).await;
        let ada = earth.member("Ada", earth.tree.root, 1_000).await;
        let order = earth.places(earth.tree.a, &ada, 1, 200).await;
        drain(&earth.app).await;
        let (a, a1) = (earth.tree.a, earth.tree.a1);
        earth.split(a, "t0", "s0", &[a1]).await;
        earth.settle(&id(&order), "t0", &["cancel"]).await;
        drain(&earth.app).await;
        let north = earth.app.tenant("t0").await.unwrap();
        crate::people::People
            .erase(&north, &Subject::Email("ada@example.com".into()))
            .await
            .unwrap();
        let root = earth.tree.root.as_uuid();
        earth.unite("t0", "acme", root).await;
        drain(&earth.app).await;
        pass(&earth.app, Duration::from_days(2)).await;
        assert_eq!(points(&earth.app, "acme", &ada).await, 1_000, "đơn đã huỷ mà điểm treo mãi");
    })
    .await
    .unwrap();
}

/// Gói của khách thuê nhận chỉ đọc lúc gộp, rồi ghi được lại.
#[tokio::test]
async fn goi_chi_doc_luc_gop() {
    TestDatabase::run(async |test| {
        let mut earth = earth(test).await;
        let ada = earth.member("Ada", earth.tree.root, 1_000).await;
        let first = earth.places(earth.tree.a, &ada, 1, 200).await;
        let second = earth.places(earth.tree.a, &ada, 1, 100).await;
        drain(&earth.app).await;
        let (a, a1) = (earth.tree.a, earth.tree.a1);
        earth.split(a, "t0", "s0", &[a1]).await;
        earth.settle(&id(&first), "t0", &["cancel"]).await;
        earth.settle(&id(&second), "t0", &["confirm", "ship", "deliver", "pay", "complete"]).await;
        let acme = earth.app.tenant("acme").await.unwrap();
        earth.plans.set_read_only(acme.id(), true);
        let root = earth.tree.root.as_uuid();
        earth.unite("t0", "acme", root).await;
        pass(&earth.app, Duration::from_days(1)).await;
        earth.plans.set_read_only(acme.id(), false);
        pass(&earth.app, Duration::from_hours(3)).await;
        assert_eq!(points(&earth.app, "acme", &ada).await, 1_000 - 100 + 9);
    })
    .await
    .unwrap();
}

/// Lần đặt đứt giữa chừng (đã lấy điểm, chưa thành đơn) đúng lúc tách; gửi lại ở bên kia, gộp về, gửi lại lần nữa. Khách và đơn ở mọi tổ hợp bên.
#[tokio::test]
async fn dat_do_luc_tach() {
    TestDatabase::run(async |test| {
        let mut earth = earth(test).await;
        let (root, a, a1) = (earth.tree.root, earth.tree.a, earth.tree.a1);
        let mut cases = Vec::new();
        for (name, home, unit) in
            [("goc-a", root, a), ("a-goc", a, root), ("a-a", a, a), ("goc-goc", root, root)]
        {
            for again in [false, true] {
                let who = earth.member(name, home, 1_000).await;
                let goods = earth.at[&unit.as_uuid()].1.clone();
                let body = entered(
                    &format!("{name}-{again}"),
                    unit.as_uuid(),
                    &goods,
                    json!({"customer_id": who, "points": 100}),
                );
                let made = ok(&earth.app, "acme", "POST", "/orders", Some(body.clone())).await;
                cases.push((name, again, who, unit, body, made));
            }
        }
        let acme = earth.app.tenant("acme").await.unwrap();
        let now = Timestamp::now();
        for (.., made) in &cases {
            crate::tests::splitting::force!(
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
        earth.split(a, "t0", "s0", &[a1]).await;
        for (_, again, _, unit, body, _) in &cases {
            if *again {
                let (status, answer) = call(
                    &earth.app,
                    &earth.slug(unit.as_uuid()),
                    "POST",
                    "/orders",
                    Some(body.clone()),
                )
                .await;
                assert!(!status.is_server_error(), "{answer}");
            }
        }
        earth.unite("t0", "acme", root.as_uuid()).await;
        for (_, again, _, _, body, _) in &cases {
            if *again {
                let (status, answer) =
                    call(&earth.app, "acme", "POST", "/orders", Some(body.clone())).await;
                assert!(!status.is_server_error(), "{answer}");
            }
        }
        drain(&earth.app).await;
        for _ in 0..3 {
            pass(&earth.app, Duration::from_mins(30)).await;
        }
        let acme = earth.app.tenant("acme").await.unwrap();
        let mut wrong = Vec::new();
        for (name, again, who, _, _, _) in &cases {
            let read = acme.db().read_latest();
            let find = read
                .find::<Order>()
                .filter(Order::CUSTOMER_ID.eq(Some(uuid(who))))
                .all()
                .await
                .unwrap();
            let open = find.iter().filter(|one| one.status != status::CANCELLED).count() as i64;
            let states: Vec<_> = find.iter().map(|one| one.status.clone()).collect();
            let there = points(&earth.app, "acme", who).await;
            if there != 1_000 - 100 * open {
                wrong.push((name, again, there, states));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    })
    .await
    .unwrap();
}

/// `orders` tắt THẬT trên máy chủ đúng lúc gộp, rồi bật lại.
#[tokio::test]
async fn orders_tat_that() {
    TestDatabase::run(async |test| {
        let (ada, first, second, root, clock) = {
            let mut earth = earth(test).await;
            let ada = earth.member("Ada", earth.tree.root, 1_000).await;
            let first = earth.places(earth.tree.a, &ada, 1, 200).await;
            let second = earth.places(earth.tree.a, &ada, 1, 100).await;
            drain(&earth.app).await;
            let (a, a1) = (earth.tree.a, earth.tree.a1);
            earth.split(a, "t0", "s0", &[a1]).await;
            earth.settle(&id(&first), "t0", &["cancel"]).await;
            earth
                .settle(&id(&second), "t0", &["confirm", "ship", "deliver", "pay", "complete"])
                .await;
            drain(&earth.app).await;
            (ada, first, second, earth.tree.root, Timestamp::now())
        };
        let _ = (&first, &second);
        let enter = async |app: &TestApp| {
            app.clock().set(clock + Duration::from_mins(1));
            let acme = app.tenant("acme").await.unwrap();
            app.users().set("acme", host_principal().in_tenant(acme.id()));
        };
        {
            let core = TestApp::builder(test)
                .module(Named("auth"))
                .module(Named("address"))
                .module(Named("mail"));
            let app = depended(core)
                .module_turned_off(crate::module())
                .multi_tenant()
                .publish_users()
                .build()
                .await
                .unwrap();
            enter(&app).await;
            app.merge_tenant("t0", "acme", root).await.unwrap();
            drain(&app).await;
            assert_eq!(points(&app, "acme", &ada).await, 700);
        }
        let app = builder(test).multi_tenant().publish_users().build().await.unwrap();
        enter(&app).await;
        app.clock().set(clock + Duration::from_mins(5));
        drain(&app).await;
        pass(&app, Duration::from_hours(2)).await;
        assert_eq!(points(&app, "acme", &ada).await, 909);
    })
    .await
    .unwrap();
}

/// Hồ sơ gộp ở bên giữ khách trong lúc đơn ở bên kia: gộp về rồi đơn có theo hồ sơ ở lại để lọc và xoá dữ liệu không.
#[tokio::test]
async fn gop_ho_so_luc_tach_don_con_ten_cu() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::privacy::{Subject, SubjectData as _};
        let mut earth = earth(test).await;
        let old = earth.member("Ada", earth.tree.root, 1_000).await;
        let kept = earth.member("Ada B", earth.tree.root, 1_000).await;
        let order = earth.places(earth.tree.a, &old, 1, 200).await;
        drain(&earth.app).await;
        let (a, a1) = (earth.tree.a, earth.tree.a1);
        earth.split(a, "t0", "s0", &[a1]).await;
        ok(
            &earth.app,
            "acme",
            "POST",
            &format!("/customers/{kept}/merge"),
            Some(json!({"source_id": old, "source_version": "*"})),
        )
        .await;
        earth.settle(&id(&order), "t0", &["cancel"]).await;
        let root = earth.tree.root.as_uuid();
        earth.unite("t0", "acme", root).await;
        drain(&earth.app).await;
        pass(&earth.app, Duration::from_days(1)).await;
        assert_eq!(points(&earth.app, "acme", &kept).await, 2_000);
        let listed =
            ok(&earth.app, "acme", "GET", &format!("/orders?customer_id={kept}"), None).await;
        let acme = earth.app.tenant("acme").await.unwrap();
        crate::people::People.erase(&acme, &Subject::Contact(uuid(&kept))).await.unwrap();
        let left = row(&acme, &order).await.unwrap();
        assert_eq!((listed.as_array().unwrap().len(), left.buyer_phone), (1, None));
    })
    .await
    .unwrap();
}

/// Đơn hoàn tất đã lâu, dữ liệu người mua trên đơn đã xoá theo email, trả hàng trong lúc khách và đơn ở hai khách thuê; gộp về. `erased = false` để so.
#[tokio::test]
async fn don_da_bo_ten_tra_hang_luc_tach() {
    let mut seen = Vec::new();
    for erased in [false, true] {
        TestDatabase::run(async |test| {
            use autoxide_kernel::privacy::{Subject, SubjectData as _};
            let mut earth = earth(test).await;
            let ada = earth.member("Ada", earth.tree.root, 1_000).await;
            let order = earth.places(earth.tree.a, &ada, 1, 200).await;
            let done = ["confirm", "ship", "deliver", "pay", "complete"];
            earth.settle(&id(&order), "acme", &done).await;
            drain(&earth.app).await;
            let (a, a1) = (earth.tree.a, earth.tree.a1);
            earth.split(a, "t0", "s0", &[a1]).await;
            let north = earth.app.tenant("t0").await.unwrap();
            if erased {
                let who = Subject::Email("ada@example.com".into());
                crate::people::People.erase(&north, &who).await.unwrap();
            }
            pass(&earth.app, Duration::from_days(60)).await;
            earth.settle(&id(&order), "t0", &["return"]).await;
            drain(&earth.app).await;
            let root = earth.tree.root.as_uuid();
            earth.unite("t0", "acme", root).await;
            drain(&earth.app).await;
            for _ in 0..3 {
                pass(&earth.app, Duration::from_days(1)).await;
            }
            seen.push(points(&earth.app, "acme", &ada).await);
        })
        .await
        .unwrap();
    }
    assert_eq!(seen, [1_000, 1_000], "(không xoá, có xoá)");
}

/// Đảo khoản tiền, ngăn điểm hết hạn, ghi lại khoản tiền, rồi trả hàng: đơn đã trả hết mà điểm của nó còn dùng được.
#[tokio::test]
async fn dao_tien_qua_han_roi_tra() {
    TestDatabase::run(async |test| {
        let earth = earth(test).await;
        let tomorrow = (vietnam_day().parse::<autoxide_kernel::time::Date>().unwrap())
            .checked_add_days(1)
            .unwrap();
        let mut body = rules(&tomorrow.format("%Y-%m-%d").to_string());
        body["expiry_months"] = json!(1);
        ok(&earth.app, "acme", "POST", "/customers/loyalty/versions", Some(body)).await;
        pass(&earth.app, Duration::from_days(1)).await;
        let ada = earth.member("Ada", earth.tree.a, 0).await;
        let done = ["confirm", "ship", "deliver", "pay", "complete"];
        let first = earth.places(earth.tree.a, &ada, 1, 0).await;
        let second = earth.places(earth.tree.a, &ada, 1, 0).await;
        for order in [&first, &second] {
            earth.settle(&id(order), "acme", &done).await;
        }
        drain(&earth.app).await;
        let both = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), "acme", &["reverse"]).await;
        drain(&earth.app).await;
        let one = points(&earth.app, "acme", &ada).await;
        pass(&earth.app, Duration::from_days(63)).await;
        let expired = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), "acme", &["pay"]).await;
        drain(&earth.app).await;
        let again = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), "acme", &["return"]).await;
        drain(&earth.app).await;
        let last = points(&earth.app, "acme", &ada).await;
        assert_eq!(last, 0, "{both} {one} {expired} {again}");
    })
    .await
    .unwrap();
}
