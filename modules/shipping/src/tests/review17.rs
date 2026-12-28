//! Phản ví dụ của lượt kiểm độc lập thứ mười một, phần tin của hãng: tin trùng số nói khác nhau, kiện đã huỷ nhận thay, nhánh không ghi được, nhiều nhánh cùng đứng; và chuỗi có mô hình với nhánh chỉ đọc, bảo trì, hỏng.

use autoxide_kernel::access::Principal;

use self::outside::SqlQueries as _;
use super::carrier::FakeCarrier;
use super::*;
use crate::api::ParcelStatus as Status;
use crate::entity::{History, Parcel, Update};
use crate::moves::Step;

#[cfg(test)]
mod outside {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
}

fn news(id: &str, code: &str, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

fn delivered() -> Value {
    news("1", "X1", "delivered", "2026-12-20T08:00:00Z", Some(125_000))
}

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

/// (khách ghi, trạng thái, kiện, mã lỗi) của mọi tin ở khách.
async fn rows(tenant: &TenantContext) -> Vec<(String, Option<Uuid>, Option<String>)> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Update>().order_asc(Update::ID).all().await.unwrap();
    rows.into_iter().map(|row| (row.state, row.parcel_id, row.problem)).collect()
}

/// Ý định `step` đã ghi vào kiện, chưa xong (đang gọi `orders`, hay máy chủ vừa dừng).
async fn doing(app: &TestApp, tenant: &TenantContext, parcel: &Value, step: &Step, kind: &str) {
    app.clock()
        .run(async {
            let write = tenant.db().begin_write().await.unwrap();
            let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
            let who = (kind == "user").then(|| Uuid::from_u128(BOSS));
            let update = update
                .set(Parcel::DOING, Some(serde_json::to_string(step).unwrap()))
                .set(Parcel::DOING_BY, who)
                .set(Parcel::DOING_BY_KIND, Some(kind.to_owned()))
                .set(Parcel::DOING_AT, Some(Timestamp::now()));
            assert_eq!(update.exec().await.unwrap(), 1);
            // Tin của hãng gắn vào kiện trong chính transaction ghi ý định của nó.
            if kind == "carrier" {
                let update = write.update::<Update>();
                let update = update.set(Update::PARCEL_ID, Some(uuid(&id(parcel))));
                let update = update.filter(Update::STATE.eq("waiting".to_owned()));
                assert_eq!(update.exec().await.unwrap(), 1);
            }
            write.commit().await.unwrap();
        })
        .await;
}

/// Giữ ý định của kiện là "vừa ghi" cho mọi lượt job (`until`), hay bỏ nó (đơn từ chối bước đó).
async fn held(tenant: &TenantContext, parcel: &Value, until: Option<Timestamp>) {
    let write = tenant.db().begin_write().await.unwrap();
    let mut update = write.update::<Parcel>().set(Parcel::DOING_AT, until);
    if until.is_none() {
        update = update.set(Parcel::DOING, None).set(Parcel::DOING_BY, None);
        update = update.set(Parcel::DOING_BY_KIND, None);
    }
    update.filter(Parcel::ID.eq(uuid(&id(parcel)))).exec().await.unwrap();
    write.commit().await.unwrap();
}

/// Nhân viên vừa bấm "đã lấy".
async fn busy(app: &TestApp, tenant: &TenantContext, parcel: &Value) {
    let step = Step::new(Status::PickedUp, at("2026-12-20T07:00:00Z"));
    doing(app, tenant, parcel, &step, "user").await;
}

#[allow(dead_code)]
async fn see(app: &TestApp, who: &str, parcel: &Value) -> Value {
    ok(app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
}

async fn paid(app: &TestApp, who: &str, order: &Value) -> i64 {
    let seen = ok(app, who, "GET", &format!("/orders/{}", id(order)), None).await;
    minor(&seen["amounts"], "paid_minor")
}

struct Shop {
    org: Uuid,
    fake: String,
    pan: String,
}

async fn goods_as(
    app: &TestApp,
    who: &str,
    sku: &str,
    price: i64,
    grams: Option<i64>,
    org: Option<Uuid>,
) -> String {
    let body = json!({
        "kind": "physical",
        "org_id": org,
        "tax_category": "vat.standard_reducible",
        "translations": [{"locale": "vi", "name": format!("Hàng {sku}"), "unit": "cái"}],
        "variants": [{"sku": sku, "price": {"amount_minor": price}, "weight_grams": grams}],
    });
    let made = ok(app, who, "POST", "/catalog/products", Some(body)).await;
    ok(app, who, "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    id(&made["variants"][0])
}

async fn receive_as(app: &TestApp, who: &str, house: &str, variant: &str, count: i64) {
    let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase",
        "lines": [{"variant_id": variant, "quantity": count}]});
    ok(app, who, "POST", "/inventory/movements", Some(body)).await;
}

async fn shop_as(app: &TestApp, who: &str, org: Uuid, name: &str) -> Shop {
    let house = json!({"code": name, "name": name, "org_id": org});
    let house = id(&ok(app, who, "POST", "/inventory/warehouses", Some(house)).await);
    let pan = goods_as(app, who, &format!("SP{name}"), 100_000, Some(500), Some(org)).await;
    receive_as(app, who, &house, &pan, 50).await;
    let sender = json!({"sender": {"name": name, "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
    ok(app, who, "PUT", &format!("/shipping/senders/{org}"), Some(sender)).await;
    let body = service_body(org, "Qua hãng", "carrier");
    let fake = id(&ok(app, who, "POST", "/shipping/services", Some(body)).await);
    let uri = format!("/shipping/services/{fake}/tariffs");
    ok(app, who, "POST", &uri, Some(flat(25_000))).await;
    Shop { org, fake, pan }
}

async fn shop(app: &TestApp, org: Uuid, name: &str) -> Shop {
    shop_as(app, "boss", org, name).await
}

async fn packed(app: &TestApp, who: &str, shop: &Shop, code: Option<&str>) -> (Value, Value) {
    let key = Uuid::now_v7().to_string();
    let order = order_at(app, who, &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
    let mut body = json!({"order_id": order["id"]});
    if let Some(code) = code {
        body["tracking_code"] = json!(code);
    }
    let parcel = ok(app, who, "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

async fn acme(test: &TestDatabase) -> (TestApp, TenantContext, Tree) {
    let app = builder(test)
        .tenant("acme")
        .placement("spare")
        .placement("spare2")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::plant(&acme).await;
    (app, acme, tree)
}

async fn split(app: &TestApp, from: &str, org: OrgId, name: &str, place: &str) -> TenantContext {
    let made = app.split_tenant(from, org, name, place).await.unwrap();
    app.users().set(name, boss().in_tenant(made.id()));
    made
}

async fn turn(app: &TestApp, tenant: &TenantContext, status: &str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = write
        .sql("UPDATE kernel_tenants SET status = :status WHERE id = :id")
        .bind("status", status.to_owned())
        .bind("id", tenant.id().as_uuid());
    assert_eq!(sql.execute().await.unwrap(), 1);
    write.commit().await.unwrap();
    app.registry().invalidate(tenant.id());
}

/// Hai khách không họ hàng: `acme` (nhánh A, B) và `big`, dựng để gộp `acme` vào `big`.
async fn two(test: &TestDatabase) -> (TestApp, TenantContext, TenantContext, Tree, Tree) {
    let app = builder(test)
        .tenant("acme")
        .tenant("other")
        .placement("spare")
        .placement("spare2")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let other = app.tenant("other").await.unwrap();
    let tree = Tree::plant(&acme).await;
    let top = Tree::plant(&other).await;
    let big = split(&app, "other", top.a, "big", "spare2").await;
    (app, acme, big, tree, top)
}

fn next_code(app: &TestApp, code: &str) {
    app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some(code.to_owned());
}

async fn read_only(app: &TestApp, tenant: &TenantContext, yes: bool) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = write
        .sql("UPDATE kernel_tenants SET read_only = :yes WHERE id = :id")
        .bind("yes", yes)
        .bind("id", tenant.id().as_uuid());
    assert_eq!(sql.execute().await.unwrap(), 1);
    write.commit().await.unwrap();
    app.registry().invalidate(tenant.id());
}

async fn rename(tenant: &TenantContext, from: &str, to: &str) {
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    write.sql(&format!("ALTER TABLE {from} RENAME TO {to}")).execute().await.unwrap();
    write.commit().await.unwrap();
}

/// Số ngẫu nhiên lặp lại được.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

/// Một tin trong mô hình.
struct Told {
    name: String,
    said: Value,
    cash: Option<i64>,
    /// Các tài khoản mà chữ ký nói được ở những lần gửi.
    allowed: Vec<Uuid>,
    /// Do tài khoản của nhánh báo: nhiều nhất một lần, chỉ ở kiện của nhánh.
    foreign: bool,
}

struct World {
    app: TestApp,
    acme: TenantContext,
    big: TenantContext,
    tree: Tree,
    top: Tree,
    old: String,
    new: String,
    /// `acme` đã gộp vào `big`.
    merged: bool,
    north: Option<(String, TenantContext, String)>,
    asleep: bool,
    /// "", ro (chỉ đọc), maint (bảo trì), broken (đọc kiện là lỗi)
    mode: &'static str,
    /// Tài khoản của các nhánh đã gộp về.
    back: Vec<Uuid>,
    /// (đơn, kiện, ở nhánh A)
    parcels: Vec<(Value, Value, bool)>,
    sent: Vec<Told>,
    log: Vec<String>,
    seen: std::collections::BTreeSet<Uuid>,
    parts: usize,
}

impl World {
    fn holder(&self) -> (&'static str, TenantContext, &'static str) {
        if self.merged {
            ("big", self.big.clone(), "big")
        } else {
            ("boss", self.acme.clone(), "acme")
        }
    }
    fn home(&self, in_a: bool) -> (String, TenantContext) {
        match &self.north {
            Some((name, north, _)) if in_a == (self.parts == 1) => (name.clone(), north.clone()),
            _ => (self.holder().0.to_owned(), self.holder().1),
        }
    }
    /// Nhánh A có đang ở khách giữ tài khoản không (nếu không thì là nhánh B).
    fn at_holder(&self) -> bool {
        self.north.is_none() || self.parts == 2
    }
    fn tenants(&self) -> Vec<TenantContext> {
        let mut all = vec![self.holder().1];
        all.extend(self.north.iter().map(|(_, north, _)| north.clone()));
        all
    }
    fn homes(&self) -> Vec<Uuid> {
        let mut all = vec![self.acme.id().as_uuid()];
        if self.merged {
            all.push(self.big.id().as_uuid());
        }
        all.extend(self.back.iter().copied());
        all
    }
    async fn deliver(&mut self, index: usize, dice: &mut Dice, twice: bool) -> Result<(), String> {
        self.deliver_with(index, dice, twice, false).await
    }
    async fn deliver_with(
        &mut self,
        index: usize,
        dice: &mut Dice,
        twice: bool,
        job: bool,
    ) -> Result<(), String> {
        let hook = if self.merged && dice.roll(2) == 0 { &self.new } else { &self.old };
        let signer = self.holder().1.id();
        let said = &self.sent[index].said;
        let mut answers = Vec::new();
        if job {
            self.app.clock().advance(Duration::from_mins(16));
            let (one, two, jobs) = tokio::join!(
                send(&self.app, hook, signer, said),
                send(&self.app, hook, signer, said),
                async {
                    for _ in 0..3 {
                        self.app.run_jobs().await.unwrap();
                    }
                }
            );
            let () = jobs;
            answers.extend([one, two]);
        } else if twice {
            let (one, two) = tokio::join!(
                send(&self.app, hook, signer, said),
                send(&self.app, hook, signer, said)
            );
            answers.extend([one, two]);
        } else {
            answers.push(send(&self.app, hook, signer, said).await);
        }
        for (status, answer) in answers {
            if status.as_u16() != 200 {
                if self.mode == "maint" && status.as_u16() == 503 {
                    self.log.push("503".to_owned());
                    continue;
                }
                return Err(format!("{status} {answer}"));
            }
        }
        let homes = self.homes();
        self.sent[index].allowed.extend(homes);
        Ok(())
    }
    async fn job(&self) {
        self.app.clock().advance(Duration::from_mins(16));
        drain(&self.app).await;
    }
    fn away(&self, in_a: bool) -> bool {
        self.north.is_some() && in_a == (self.parts == 1)
    }
    async fn set_mode(&mut self, mode: &'static str) {
        let north = self.north.as_ref().unwrap().1.clone();
        match (self.mode, mode) {
            ("ro", "") => read_only(&self.app, &north, false).await,
            ("", "ro") => read_only(&self.app, &north, true).await,
            ("maint", "") => turn(&self.app, &north, "active").await,
            ("", "maint") => turn(&self.app, &north, "maintenance").await,
            ("broken", "") => rename(&north, "gone", "shipping_parcel").await,
            ("", "broken") => rename(&north, "shipping_parcel", "gone").await,
            _ => {}
        }
        self.mode = mode;
        self.log.push(format!("kiểu={mode}"));
    }
    async fn free(&self) {
        for (_, parcel, in_a) in &self.parcels {
            held(&self.home(*in_a).1, parcel, None).await;
        }
    }
    async fn retype(&mut self, which: usize, code: &str) -> u16 {
        let (_, parcel, in_a) = &self.parcels[which];
        let uri = format!("/shipping/parcels/{}", id(parcel));
        let who = self.home(*in_a).0;
        let body = json!({"tracking_code": code});
        call(&self.app, &who, "PATCH", &uri, Some(body)).await.0.as_u16()
    }
    async fn pack(&mut self, a: &Shop, b: &Shop, code: &str, in_a: bool) {
        next_code(&self.app, code);
        let who = self.holder().0;
        let (order, parcel) = packed(&self.app, who, if in_a { a } else { b }, None).await;
        assert_eq!(parcel["tracking_code"], code);
        self.parcels.push((order, parcel, in_a));
    }
    /// Mọi chặng mới từ lần xem trước: tin có được nói về tài khoản của kiện đó không.
    async fn look(&mut self) -> Result<(), String> {
        for tenant in self.tenants() {
            let read = tenant.db().read_latest();
            let find =
                read.find::<History>().filter(History::CREATED_BY_KIND.eq("carrier".to_owned()));
            for row in find.all().await.unwrap() {
                if !self.seen.insert(row.id) {
                    continue;
                }
                let name = row.place.unwrap_or_default();
                let find = read.find::<Parcel>().filter(Parcel::ID.eq(row.parcel_id));
                let parcel = find.one().await.unwrap().unwrap();
                let told = self.sent.iter().find(|told| told.name == name).unwrap();
                if !told.allowed.contains(&parcel.booked_in.unwrap()) {
                    return Err(format!("{name} nói về tài khoản khác"));
                }
            }
        }
        Ok(())
    }
}

async fn model(test: &TestDatabase, seed: u64) -> Result<(), String> {
    let (app, acme, big, tree, top) = two(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let (old, new) = (hook_of(&app, "boss").await, hook_of(&app, "big").await);
    let (o1, p1) = packed(&app, "boss", &a, Some("X1")).await;
    let (o2, p2) = packed(&app, "boss", &b, Some("Z0")).await;
    app.clock().set(at("2026-12-20T03:30:00Z"));
    drain(&app).await;
    let mut world = World {
        app,
        acme,
        big,
        tree,
        top,
        old,
        new,
        merged: false,
        north: None,
        asleep: false,
        mode: "",
        back: Vec::new(),
        parcels: vec![(o1, p1, true), (o2, p2, false)],
        sent: Vec::new(),
        log: Vec::new(),
        seen: Default::default(),
        parts: 0,
    };
    let done = steps(&mut world, seed, &a, &b).await;
    let mut left = Vec::new();
    for tenant in world.tenants() {
        left.push(rows(&tenant).await);
    }
    done.map_err(|what| format!("hạt {seed}: {what}\n  {}\n  {left:?}", world.log.join("; ")))
}

async fn steps(world: &mut World, seed: u64, a: &Shop, b: &Shop) -> Result<(), String> {
    let mut dice = Dice(seed * 7919 + 13);
    let mut waiting_codes = vec!["G1", "G2"];
    for turn_no in 0..40_u64 {
        world.app.clock().advance(Duration::from_mins(1));
        let now = world.app.clock().run(async { Timestamp::now() }).await;
        let now = Timestamp::from_unix_seconds(now.as_unix_micros() / 1_000_000).unwrap();
        match dice.roll(27) {
            0..=4 => {
                let last = if world.merged { "G3" } else { "G2" };
                let code = ["X1", "X1", "X1", "G1", last][dice.roll(5) as usize];
                let cash = (dice.roll(3) == 0).then(|| 1_000 * (turn_no as i64 + 1));
                let name = format!("m{turn_no}");
                let said = json!([{"id": name, "code": code, "status": "in_transit", "at": now, "place": name, "collected": cash}]);
                world.sent.push(Told {
                    name: name.clone(),
                    said,
                    cash,
                    allowed: Vec::new(),
                    foreign: false,
                });
                let twice = dice.roll(4) == 0;
                world.log.push(format!("{name} {code} {cash:?} đôi={twice}"));
                world.deliver(world.sent.len() - 1, &mut dice, twice).await?;
            }
            5..=7 => {
                let which = dice.roll(2) as usize;
                let own = format!("Y{turn_no}");
                let code = ["X1", "X1", "G1", if world.merged { "G3" } else { "G2" }, &own]
                    [dice.roll(5) as usize]
                    .to_owned();
                if !((world.asleep || ["maint", "broken"].contains(&world.mode))
                    && world.away(which == 0))
                {
                    let status = world.retype(which, &code).await;
                    world.log.push(format!("P{} := {code} {status}", which + 1));
                }
            }
            8 => {
                let which = dice.roll(world.parcels.len() as u64) as usize;
                let (_, parcel, in_a) = &world.parcels[which];
                if !((world.asleep || !world.mode.is_empty()) && world.away(*in_a)) {
                    let tenant = world.home(*in_a).1;
                    busy(&world.app, &tenant, parcel).await;
                    held(&tenant, parcel, Some(at("2027-12-20T10:00:00Z"))).await;
                    world.log.push(format!("P{} bận", which + 1));
                }
            }
            9 => {
                if !world.asleep && world.mode.is_empty() {
                    world.free().await;
                    world.log.push("hết bận".to_owned());
                }
            }
            10 if world.mode.is_empty() => {
                if let Some((_, north, _)) = &world.north {
                    if !world.asleep {
                        world.job().await;
                    }
                    turn(&world.app, north, if world.asleep { "active" } else { "suspended" })
                        .await;
                    world.asleep = !world.asleep;
                    world.log.push(format!("nghỉ={}", world.asleep));
                }
            }
            11 | 12 if world.mode.is_empty() => {
                let (_, _, slug) = world.holder();
                match world.north.take() {
                    None if world.parts == 2 => {}
                    None => {
                        world.parts += 1;
                        let org = if world.parts == 1 { world.tree.a } else { world.tree.b };
                        let name = format!("north{}", world.parts);
                        let made = world.app.split_tenant(slug, org, &name, "spare").await;
                        let made = made.map_err(|error| format!("tách: {error:?}"))?;
                        world.app.users().set(&name, boss().in_tenant(made.id()));
                        let (status, page) =
                            call(&world.app, &name, "GET", "/shipping/carriers", None).await;
                        if page["data"][0]["webhook_url"].is_null() {
                            return Err(format!("không có địa chỉ: {status} {page}"));
                        }
                        let hook = hook_of(&world.app, &name).await;
                        world.north = Some((name, made, hook));
                        world.log.push("tách".to_owned());
                    }
                    Some(north) if world.asleep => world.north = Some(north),
                    Some((name, north, _)) => {
                        let under = if world.merged { world.top.a } else { world.tree.root };
                        let made = world.app.merge_tenant(&name, slug, under).await;
                        made.map_err(|error| format!("gộp: {error:?}"))?;
                        world.back.push(north.id().as_uuid());
                        world.log.push("gộp nhánh".to_owned());
                    }
                }
            }
            13 => {
                if !world.merged && turn_no > 8 && world.mode.is_empty() {
                    // Mã đã được báo bằng tài khoản `acme` thì chính tài khoản đó đặt.
                    for code in std::mem::take(&mut waiting_codes) {
                        let in_a = world.at_holder();
                        world.pack(a, b, code, in_a).await;
                    }
                    waiting_codes.push("G3");
                    let made = world.app.merge_tenant("acme", "big", world.top.a).await;
                    made.map_err(|error| format!("gộp lớn: {error:?}"))?;
                    world.merged = true;
                    world.log.push("acme vào big".to_owned());
                }
            }
            14 => {
                if let Some(code) = waiting_codes.pop() {
                    let in_a =
                        if world.north.is_some() { world.at_holder() } else { dice.roll(2) == 0 };
                    world.pack(a, b, code, in_a).await;
                    world.log.push(format!("P{} hãng trả {code}, A={in_a}", world.parcels.len()));
                }
            }
            15 | 16 if !world.asleep && world.mode != "maint" && !world.sent.is_empty() => {
                let index = dice.roll(world.sent.len() as u64) as usize;
                if !world.sent[index].foreign {
                    world.log.push(format!("lại {}", world.sent[index].name));
                    let twice = dice.roll(4) == 0;
                    world.deliver(index, &mut dice, twice).await?;
                }
            }
            17 if !world.asleep && world.mode.is_empty() => {
                if let Some((_, north, hook)) = &world.north {
                    let name = format!("n{turn_no}");
                    let cash = (dice.roll(3) == 0).then(|| 1_000 * (turn_no as i64 + 1));
                    let said = json!([{"id": name, "code": "X1", "status": "in_transit", "at": now, "place": name, "collected": cash}]);
                    let (status, answer) = send(&world.app, hook, north.id(), &said).await;
                    if status.as_u16() != 200 {
                        return Err(format!("{status} {answer}"));
                    }
                    world.log.push(format!("{name} {cash:?}"));
                    let allowed = vec![north.id().as_uuid()];
                    world.sent.push(Told { name, said, cash, allowed, foreign: true });
                }
            }
            20..=22 if world.north.is_some() && !world.asleep => {
                let mode = ["ro", "maint", "broken"][dice.roll(3) as usize];
                let mode = if world.mode.is_empty() { mode } else { "" };
                world.set_mode(mode).await;
            }
            23 | 24 if !world.sent.is_empty() && !world.asleep && world.mode != "maint" => {
                let index = world.sent.len() - 1;
                if !world.sent[index].foreign {
                    world.log.push(format!("lại {} cùng job", world.sent[index].name));
                    world.deliver_with(index, &mut dice, true, true).await?;
                }
            }
            25 => {
                let code = ["X1", "X1", "G1"][dice.roll(3) as usize];
                let cash = (dice.roll(3) == 0).then(|| 1_000 * (turn_no as i64 + 1));
                let name = format!("j{turn_no}");
                let said = json!([{"id": name, "code": code, "status": "in_transit", "at": now, "place": name, "collected": cash}]);
                world.sent.push(Told {
                    name: name.clone(),
                    said,
                    cash,
                    allowed: Vec::new(),
                    foreign: false,
                });
                world.log.push(format!("{name} {code} {cash:?} cùng job"));
                world.deliver_with(world.sent.len() - 1, &mut dice, true, true).await?;
            }
            _ => {
                world.job().await;
                world.log.push("job".to_owned());
            }
        }
        world.look().await?;
    }
    if !world.mode.is_empty() {
        world.set_mode("").await;
    }
    // Kết: mọi khách mở, không kiện nào bận, mã nào cũng có đúng kiện của nó; hãng gửi lại hết.
    if let (Some((_, north, _)), true) = (&world.north, world.asleep) {
        turn(&world.app, north, "active").await;
        world.asleep = false;
    }
    world.free().await;
    let here = usize::from(!world.at_holder());
    let first = world.retype(1 - here, "END").await;
    let second = world.retype(here, "X1").await;
    world.log.push(format!("kết {first} {second}"));
    for code in waiting_codes {
        let in_a = world.at_holder();
        world.pack(a, b, code, in_a).await;
    }
    world.job().await;
    world.job().await;
    world.look().await?;
    for index in 0..world.sent.len() {
        if !world.sent[index].foreign {
            world.deliver(index, &mut dice, false).await?;
        }
    }
    for _ in 0..5 {
        pass(&world.app, Duration::from_days(1)).await;
    }
    world.look().await?;
    let mut steps = Vec::new();
    for tenant in world.tenants() {
        let read = tenant.db().read_latest();
        let find = read.find::<History>().filter(History::CREATED_BY_KIND.eq("carrier".to_owned()));
        steps.extend(find.order_asc(History::ID).all().await.unwrap());
        for row in read.find::<Update>().all().await.unwrap() {
            if row.state == "waiting" {
                return Err(format!("{} chờ mãi", row.event_key));
            }
        }
    }
    for told in &world.sent {
        let count = steps.iter().filter(|row| row.place.as_deref() == Some(&told.name)).count();
        if count != 1 && !(told.foreign && count == 0) {
            return Err(format!("{} làm {count} lần", told.name));
        }
    }
    for (index, (order, parcel, in_a)) in world.parcels.iter().enumerate() {
        let mine = steps.iter().filter(|row| row.parcel_id == uuid(&id(parcel)));
        let cash = |row: &History| {
            world.sent.iter().find(|told| Some(told.name.as_str()) == row.place.as_deref())?.cash
        };
        let expected = mine.filter_map(cash).next().unwrap_or(0);
        let got = paid(&world.app, &world.home(*in_a).0, order).await;
        if got != expected {
            return Err(format!("P{} thu {got}, hãng nói {expected}", index + 1));
        }
    }
    audit_tenant(&world.app, &world.holder().1).await;
    Ok(())
}

/// Mỗi hạt vài giây; tìm lỗi mới thì tăng lên.
const SEEDS: u64 = 4;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mo_hinh_rong() {
    let mut wrong = Vec::new();
    for seed in 5000..5000 + SEEDS {
        let wrong = &mut wrong;
        TestDatabase::run(async |test| {
            if let Err(what) = model(test, seed).await {
                wrong.push(what);
            }
        })
        .await
        .unwrap();
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// Hai tin trùng mã tin và mã vận đơn nói hai điều khác nhau, cả hai tới TRƯỚC khi có kiện nào mang mã. Rồi mã được gõ.
#[tokio::test]
async fn hai_tin_khac_cung_cho() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let hook = hook_of(&app, "boss").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let first = news("1", "X1", "in_transit", "2026-12-20T07:00:00Z", None);
        assert_eq!(send(&app, &hook, acme.id(), &first).await.0.as_u16(), 200);
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        let (order, one) = packed(&app, "boss", &a, Some("X1")).await;
        for _ in 0..2 {
            pass(&app, Duration::from_mins(20)).await;
        }
        let got =
            (text(&see(&app, "boss", &one).await["status"]), paid(&app, "boss", &order).await);
        assert_eq!(got, ("delivered".to_owned(), 125_000), "{:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Hai tài khoản (đã gộp) trùng số, nói khác nhau: tin của `acme` đang chờ, tin của `big` làm ở kiện mã GÕ của `big`; rồi hãng trả đúng mã đó cho kiện đặt bằng tài khoản `acme`.
#[tokio::test]
async fn tin_cho_bi_tin_trung_so_nuot() {
    TestDatabase::run(async |test| {
        let (app, acme, big, tree, top) = two(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let c = shop_as(&app, "big", top.a.as_uuid(), "C").await;
        let old = hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let (p_order, p) = packed(&app, "boss", &a, None).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        busy(&app, &acme, &p).await;
        held(&acme, &p, Some(at("2027-12-20T10:00:00Z"))).await;
        assert_eq!(send(&app, &old, acme.id(), &delivered()).await.0.as_u16(), 200);
        app.merge_tenant("acme", "big", top.a).await.unwrap();
        drain(&app).await;
        let new = hook_of(&app, "big").await;
        let (_, q) = packed(&app, "big", &c, None).await;
        let _ = q;
        let said = news("1", "X1", "in_transit", "2026-12-20T08:30:00Z", None);
        assert_eq!(send(&app, &new, big.id(), &said).await.0.as_u16(), 200);
        held(&big, &p, None).await;
        for _ in 0..2 {
            pass(&app, Duration::from_mins(20)).await;
        }
        let got = (text(&see(&app, "big", &p).await["status"]), paid(&app, "big", &p_order).await);
        assert_eq!(got, ("delivered".to_owned(), 125_000), "{:?}", rows(&big).await);
    })
    .await
    .unwrap();
}

/// Tin đã bỏ sau ba ngày, hãng nhắc lại (200), nhân viên gõ mã `later` phút sau đó.
async fn nhac_lai_roi_go(test: &TestDatabase, later: i64, resend: &str) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let hook = hook_of(&app, "boss").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    if resend == "old" {
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    }
    for _ in 0..5 {
        pass(&app, Duration::from_days(1)).await;
    }
    let first = rows(&acme).await;
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    let again = rows(&acme).await;
    if later > 0 {
        app.clock().advance(Duration::from_mins(later));
        drain(&app).await;
    }
    let waits = rows(&acme).await;
    let (order, one) = packed(&app, "boss", &a, Some("X1")).await;
    for _ in 0..2 {
        pass(&app, Duration::from_mins(20)).await;
    }
    let got = (text(&see(&app, "boss", &one).await["status"]), paid(&app, "boss", &order).await);
    assert_eq!(got, ("delivered".to_owned(), 125_000), "{first:?} {again:?} {waits:?}");
}

#[tokio::test]
async fn nhac_lai_roi_go_ngay() {
    TestDatabase::run(async |test| nhac_lai_roi_go(test, 0, "old").await).await.unwrap();
}

#[tokio::test]
async fn nhac_lai_roi_go_sau_20_phut() {
    TestDatabase::run(async |test| nhac_lai_roi_go(test, 20, "old").await).await.unwrap();
}

/// Đối chứng: tin tới lần đầu ngày thứ năm.
#[tokio::test]
async fn tin_moi_roi_go_sau_20_phut() {
    TestDatabase::run(async |test| nhac_lai_roi_go(test, 20, "new").await).await.unwrap();
}

/// Mã gõ nhầm vào kiện 1 (nhánh B), kiện đó huỷ, mã gõ vào kiện 2 (nhánh A). A tách ra. Lúc tin tới lần đầu, A không trả lời (hay tạm nghỉ), rồi trở lại; hãng gửi lại.
async fn kien_huy_nhan_thay(test: &TestDatabase, how: &str) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (one_order, one) = packed(&app, "boss", &b, Some("X1")).await;
    let uri = format!("/shipping/parcels/{}/cancel", id(&one));
    ok(&app, "boss", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
    let (two_order, two) = packed(&app, "boss", &a, Some("X1")).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    match how {
        "broken" => rename(&north, "shipping_parcel", "gone").await,
        "suspended" => turn(&app, &north, "suspended").await,
        _ => {}
    }
    let first = send(&app, &hook, acme.id(), &delivered()).await.0.as_u16();
    match how {
        "broken" => rename(&north, "gone", "shipping_parcel").await,
        "suspended" => turn(&app, &north, "active").await,
        _ => {}
    }
    let second = send(&app, &hook, acme.id(), &delivered()).await.0.as_u16();
    for _ in 0..2 {
        pass(&app, Duration::from_mins(20)).await;
    }
    let got = (
        text(&see(&app, "north", &two).await["status"]),
        paid(&app, "north", &two_order).await,
        paid(&app, "boss", &one_order).await,
    );
    assert_eq!(
        got,
        ("delivered".to_owned(), 125_000, 0),
        "{first} {second} {:?}",
        rows(&acme).await
    );
}

#[tokio::test]
async fn kien_huy_nhanh_hong() {
    TestDatabase::run(async |test| kien_huy_nhan_thay(test, "broken").await).await.unwrap();
}

#[tokio::test]
async fn kien_huy_nhanh_nghi() {
    TestDatabase::run(async |test| kien_huy_nhan_thay(test, "suspended").await).await.unwrap();
}

#[tokio::test]
async fn kien_huy_nhanh_mo() {
    TestDatabase::run(async |test| kien_huy_nhan_thay(test, "").await).await.unwrap();
}

/// Sổ tin của `north` hỏng, bảng kiện thì đọc được. Một tin nhắn mang hai tin, mã đều do người gõ: của `north` và của `south`. Không biết `north` đã làm tin nào chưa nên cả hai chờ, không tin nào mất, và làm khi `north` trả lời được.
async fn nhanh_khong_ghi_duoc(test: &TestDatabase, broken: bool, south_first: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    packed(&app, "boss", &a, Some("X1")).await;
    let (order, one) = packed(&app, "boss", &b, Some("X2")).await;
    if south_first {
        split(&app, "acme", tree.b, "south", "spare2").await;
        drain(&app).await;
    }
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    if !south_first {
        split(&app, "acme", tree.b, "south", "spare2").await;
        drain(&app).await;
    }
    app.clock().set(at("2026-12-20T09:00:00Z"));
    if broken {
        rename(&north, "shipping_update", "gone").await;
    }
    let said = json!([
        {"id": "1", "code": "X1", "status": "in_transit", "at": "2026-12-20T08:00:00Z", "collected": null},
        {"id": "2", "code": "X2", "status": "delivered", "at": "2026-12-20T08:00:00Z", "collected": 125_000}]);
    let mut codes = Vec::new();
    for _ in 0..3 {
        codes.push(send(&app, &hook, acme.id(), &said).await.0.as_u16());
        pass(&app, Duration::from_mins(20)).await;
    }
    let south = async || {
        let status = text(&see(&app, "south", &one).await["status"]);
        (status, paid(&app, "south", &order).await)
    };
    if broken {
        assert_eq!(south().await, ("waiting".to_owned(), 0), "{codes:?} {:?}", rows(&acme).await);
        rename(&north, "gone", "shipping_update").await;
        pass(&app, Duration::from_mins(20)).await;
    }
    let done = ("delivered".to_owned(), 125_000);
    assert_eq!(south().await, done, "{codes:?} {:?}", rows(&acme).await);
}

#[tokio::test]
async fn nhanh_doc_duoc_khong_ghi_duoc() {
    TestDatabase::run(async |test| nhanh_khong_ghi_duoc(test, true, true).await).await.unwrap();
}

#[tokio::test]
async fn nhanh_ghi_duoc() {
    TestDatabase::run(async |test| nhanh_khong_ghi_duoc(test, false, true).await).await.unwrap();
}

/// `count` nhánh nằm chung một database đang đứng. Tin về kiện mã gõ của khách cũ: hãng được trả lời ngay, tin chờ, rồi làm khi database đó chạy lại. Chỉ PostgreSQL.
async fn nhieu_nhanh_dung(test: &TestDatabase, count: usize) {
    if test.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite {
        return;
    }
    let (app, acme, tree) = acme(test).await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (order, _) = packed(&app, "boss", &b, Some("X1")).await;
    let mut last = None;
    for index in 0..count {
        let org = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        OrgTree::insert(&write, acme.id(), org, tree.root, 8).await.unwrap();
        write.commit().await.unwrap();
        last = Some(split(&app, "acme", org, &format!("n{index}"), "spare").await);
        drain(&app).await;
    }
    app.clock().set(at("2026-12-20T09:00:00Z"));
    let last = last.unwrap();
    let write = autoxide_testkit::all_tenants(last.database()).begin_write().await.unwrap();
    write
        .sql("LOCK TABLE shipping_parcel, shipping_update IN ACCESS EXCLUSIVE MODE")
        .execute()
        .await
        .unwrap();
    let said = delivered();
    let asked = send(&app, &hook, acme.id(), &said);
    // Bảng còn bị khoá suốt lúc hỏi: có câu trả lời 200 nghĩa là không cộng dồn hạn chờ của từng nhánh tới lúc máy chủ cắt request.
    let answer = tokio::time::timeout(std::time::Duration::from_secs(120), asked).await;
    drop(write);
    let (status, answer) = answer.expect("đứng chờ nhánh không trả lời");
    assert_eq!(status.as_u16(), 200, "{answer}");
    assert_eq!(paid(&app, "boss", &order).await, 0);
    pass(&app, Duration::from_mins(20)).await;
    assert_eq!(paid(&app, "boss", &order).await, 125_000);
}

#[tokio::test]
async fn hai_nhanh_dung() {
    TestDatabase::run(async |test| nhieu_nhanh_dung(test, 2).await).await.unwrap();
}

#[tokio::test]
async fn bon_nhanh_dung() {
    TestDatabase::run(async |test| nhieu_nhanh_dung(test, 4).await).await.unwrap();
}

#[tokio::test]
async fn nhanh_khong_ghi_duoc_hoi_sau() {
    TestDatabase::run(async |test| nhanh_khong_ghi_duoc(test, true, false).await).await.unwrap();
}

/// Hai tài khoản đã gộp, trùng mã tin và mã vận đơn, hai tin nói khác nhau, tới qua hai địa chỉ trước khi mã được gõ vào kiện của `big`.
#[tokio::test]
async fn hai_tai_khoan_cung_cho() {
    TestDatabase::run(async |test| {
        let (app, _, big, tree, top) = two(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let c = shop_as(&app, "big", top.a.as_uuid(), "C").await;
        packed(&app, "boss", &a, None).await;
        let old = hook_of(&app, "boss").await;
        app.merge_tenant("acme", "big", top.a).await.unwrap();
        drain(&app).await;
        let new = hook_of(&app, "big").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let first = news("1", "X1", "in_transit", "2026-12-20T07:00:00Z", Some(1_000));
        assert_eq!(send(&app, &old, big.id(), &first).await.0.as_u16(), 200);
        assert_eq!(send(&app, &new, big.id(), &delivered()).await.0.as_u16(), 200);
        let (order, one) = packed(&app, "big", &c, Some("X1")).await;
        for _ in 0..2 {
            pass(&app, Duration::from_mins(20)).await;
        }
        // Hãng gửi lại cũng không cứu được.
        let again = send(&app, &new, big.id(), &delivered()).await.0.as_u16();
        pass(&app, Duration::from_mins(20)).await;
        let seen = see(&app, "big", &one).await;
        assert_eq!(
            text(&seen["status"]),
            "delivered",
            "{again} thu {} {:?}",
            paid(&app, "big", &order).await,
            rows(&big).await
        );
    })
    .await
    .unwrap();
}
