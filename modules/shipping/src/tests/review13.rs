//! Phản ví dụ của lượt kiểm độc lập thứ tám: một tin làm ở đúng một kiện, kể cả khi khách tách, gộp; tin ký bằng khoá này không nói về tài khoản kia.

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

fn cash_only() -> Value {
    json!([{"id": "1", "code": "X1", "status": null, "at": "2026-12-20T08:00:00Z", "collected": 125_000}])
}

async fn fix(app: &TestApp, who: &str, parcel: &Value, code: &str) {
    let uri = format!("/shipping/parcels/{}", id(parcel));
    ok(app, who, "PATCH", &uri, Some(json!({"tracking_code": code}))).await;
}

/// RANH GIỚI: tin ký bằng khoá `acme`, đang chờ ở `north` (kiện 1 bận). Mã được sửa: X1 nay ở kiện 2 của `acme`. `acme` gộp vào `big`, kiện 2 bận lúc tin tới. Kiện 3 của tài khoản `big` tình cờ trùng mã X1:
/// "tin đang chờ lúc gộp chỉ nói được về tài khoản đã gửi nó". `through` = false: tin chờ ngay ở `acme` lúc gộp (đối chứng).
async fn khoa_cu(test: &TestDatabase, through: bool) {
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
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let c = shop_as(&app, "big", top.a.as_uuid(), "C").await;
    app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some("X1".to_owned());
    let (order, three) = packed(&app, "big", &c, None).await;
    assert_eq!(three["tracking_code"], "X1");
    let hook = hook_of(&app, "boss").await;
    let (_, one) = packed(&app, "boss", &a, Some("X1")).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    drain(&app).await;
    let far = Some(at("2027-12-20T10:00:00Z"));
    if through {
        busy(&app, &north, &one).await;
        held(&north, &one, far).await;
        send(&app, &hook, acme.id(), &delivered()).await;
        held(&north, &one, None).await;
    }
    fix(&app, "north", &one, "Y1").await;
    let (_, two) = packed(&app, "boss", &b, Some("X1")).await;
    busy(&app, &acme, &two).await;
    held(&acme, &two, far).await;
    if !through {
        send(&app, &hook, acme.id(), &delivered()).await;
    }
    app.merge_tenant("acme", "big", top.a).await.unwrap();
    for _ in 0..3 {
        pass(&app, Duration::from_mins(20)).await;
    }
    let got = (text(&see(&app, "big", &three).await["status"]), paid(&app, "big", &order).await);
    assert_eq!(
        got,
        ("waiting".to_owned(), 0),
        "north {:?} big {:?}",
        rows(&north).await,
        rows(&big).await
    );
}

#[tokio::test]
async fn tin_khoa_cu_noi_ve_tai_khoan_khac() {
    TestDatabase::run(async |test| khoa_cu(test, true).await).await.unwrap();
}

#[tokio::test]
async fn tin_khoa_cu_doi_chung() {
    TestDatabase::run(async |test| khoa_cu(test, false).await).await.unwrap();
}

/// Tin đã làm ở kiện 1 (gõ nhầm, nhánh A). Tách A, sửa mã kiện 1, gõ X1 vào kiện 2 ở khách cũ, nhờ hãng gửi lại. `apart` = false: cùng việc mà không tách (đối chứng).
async fn gui_lai(test: &TestDatabase, apart: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (one_order, one) = packed(&app, "boss", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    send(&app, &hook, acme.id(), &cash_only()).await;
    drain(&app).await;
    let mut who = "boss";
    if apart {
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        who = "north";
    }
    assert_eq!(paid(&app, who, &one_order).await, 125_000);
    fix(&app, who, &one, "Y1").await;
    let (two_order, _) = packed(&app, "boss", &b, Some("X1")).await;
    send(&app, &hook, acme.id(), &cash_only()).await;
    pass(&app, Duration::from_mins(20)).await;
    let sums = (paid(&app, who, &one_order).await, paid(&app, "boss", &two_order).await);
    assert_eq!(sums.0 + sums.1, 125_000, "một tin, tiền ở hai đơn: {sums:?}");
}

#[tokio::test]
async fn gui_lai_sau_khi_tach() {
    TestDatabase::run(async |test| gui_lai(test, true).await).await.unwrap();
}

#[tokio::test]
async fn gui_lai_khong_tach() {
    TestDatabase::run(async |test| gui_lai(test, false).await).await.unwrap();
}

/// Trong MỘT khách, sau khi gộp: kiện 1 gõ mã bằng tài khoản `north`, làm xong tin; sửa mã, gõ vào kiện 2 (tài khoản `acme`), hãng gửi lại.
#[tokio::test]
async fn gui_lai_sau_khi_gop() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        let (one_order, one) = packed(&app, "north", &a, Some("X1")).await;
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        send(&app, &hook, acme.id(), &cash_only()).await;
        drain(&app).await;
        assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
        fix(&app, "boss", &one, "Y1").await;
        let (two_order, _) = packed(&app, "boss", &b, Some("X1")).await;
        send(&app, &hook, acme.id(), &cash_only()).await;
        pass(&app, Duration::from_mins(20)).await;
        let sums = (paid(&app, "boss", &one_order).await, paid(&app, "boss", &two_order).await);
        assert_eq!(
            sums.0 + sums.1,
            125_000,
            "một tin, tiền ở hai đơn: {sums:?} {:?}",
            rows(&acme).await
        );
    })
    .await
    .unwrap();
}

/// `north` tạm nghỉ lúc hãng báo: tin chờ ở `acme`. `north` trở lại, hãng gửi lại (chưa ai sửa gì): làm ở kiện 1. Rồi mới sửa mã, trước lượt job của `acme`. KHÔNG gửi lại sau khi sửa.
#[tokio::test]
async fn cho_o_khach_cu_ma_da_lam_o_nhanh() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (one_order, one) = packed(&app, "boss", &a, Some("X1")).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        drain(&app).await;
        turn(&app, &north, "suspended").await;
        send(&app, &hook, acme.id(), &cash_only()).await;
        turn(&app, &north, "active").await;
        // Core đã nhận tin này rồi, nên lần gửi lại chỉ được trả lời; lượt job tới mới đưa tin sang `north`.
        send(&app, &hook, acme.id(), &cash_only()).await;
        app.clock().advance(Duration::from_mins(16));
        drain(&app).await;
        assert_eq!(paid(&app, "north", &one_order).await, 125_000);
        fix(&app, "north", &one, "Y1").await;
        let (two_order, _) = packed(&app, "boss", &b, Some("X1")).await;
        for _ in 0..2 {
            pass(&app, Duration::from_mins(20)).await;
        }
        let sums = (paid(&app, "north", &one_order).await, paid(&app, "boss", &two_order).await);
        assert_eq!(
            sums.0 + sums.1,
            125_000,
            "{sums:?} acme {:?} north {:?}",
            rows(&acme).await,
            rows(&north).await
        );
    })
    .await
    .unwrap();
}

/// Webhook vừa ghi tin (chưa kịp làm) thì đứng lại; nhánh giữ kiện tách ra; webhook chạy tiếp. Tin không được mất.
#[tokio::test]
async fn tach_giua_luc_ghi_va_lam() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let hook = hook_of(&app, "boss").await;
        let (order, one) = packed(&app, "boss", &a, Some("X1")).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        drain(&app).await;
        let (id_of, said) = (acme.id(), delivered());
        let mut sending = Box::pin(send(&app, &hook, id_of, &said));
        let mut answer = None;
        loop {
            let poll =
                std::future::poll_fn(|cx| std::task::Poll::Ready(sending.as_mut().poll(cx))).await;
            if let std::task::Poll::Ready(done) = poll {
                answer = Some(done);
                break;
            }
            // Đã ghi, và đã trả kết nối ghi: đứng đúng giữa lúc ghi và lúc làm. Mỗi lần chạy tiếp chỉ đi tới lần chờ database kế, nên không vượt qua khe này được.
            if !rows(&acme).await.is_empty() {
                let wait = std::time::Duration::from_millis(300);
                if let Ok(write) = tokio::time::timeout(wait, acme.db().begin_write()).await {
                    drop(write.unwrap());
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        assert!(answer.is_none(), "không dừng được đúng chỗ");
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        let answer = sending.await;
        for _ in 0..5 {
            pass(&app, Duration::from_days(1)).await;
        }
        let got =
            (text(&see(&app, "north", &one).await["status"]), paid(&app, "north", &order).await);
        assert_eq!(
            got,
            ("delivered".to_owned(), 125_000),
            "{answer:?} acme {:?} north {:?}",
            rows(&acme).await,
            rows(&north).await
        );
    })
    .await
    .unwrap();
}

/// Mỗi hạt vài giây; tìm lỗi mới thì tăng lên.
const SEEDS: u64 = 8;

/// Số ngẫu nhiên lặp lại được.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 =
            self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

/// Mỗi chặng của mỗi kiện do hãng báo: lúc xảy ra (mỗi tin một lúc riêng) → số lần.
async fn told(tenant: &TenantContext) -> Vec<Timestamp> {
    let read = tenant.db().read_latest();
    let rows = read.find::<History>().filter(History::CREATED_BY_KIND.eq("carrier".to_owned()));
    rows.all().await.unwrap().into_iter().map(|row| row.happened_at).collect()
}

/// Chuỗi ngẫu nhiên, hãng có lúc gửi lại tin cũ: đổi mã qua lại, kiện bận, tạm nghỉ, chỉ đọc, tách, gộp, job. Cuối cùng mỗi tin nằm ở đúng một kiện, một lần.
async fn random(test: &TestDatabase, seed: u64) -> Result<(), String> {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (_, one) = packed(&app, "boss", &a, Some("X1")).await;
    let (_, two) = packed(&app, "boss", &b, Some("Z0")).await;
    app.clock().set(at("2026-12-20T03:30:00Z"));
    drain(&app).await;
    let mut dice = Dice(seed * 7919 + 13);
    let mut north: Option<TenantContext> = None;
    let (mut log, mut sent, mut parts) = (Vec::new(), Vec::new(), 0);
    let mut stopped = false;
    let mut names = std::collections::BTreeMap::new();
    for turn_no in 0..22_u64 {
        let who = if north.is_some() { "north" } else { "boss" };
        let home = north.clone().unwrap_or_else(|| acme.clone());
        app.clock().advance(Duration::from_mins(1));
        let act = dice.roll(14);
        match act {
            0..=2 => {
                let when = app.clock().run(async { Timestamp::now() }).await;
                let when = Timestamp::from_unix_seconds(when.as_unix_micros() / 1_000_000).unwrap();
                let said = json!([{"id": format!("m{turn_no}"), "code": "X1", "status": "in_transit", "at": when}]);
                let (status, _) = send(&app, &hook, acme.id(), &said).await;
                if status.as_u16() == 200 {
                    sent.push(when);
                    names.insert(when, format!("m{turn_no}"));
                }
                log.push(format!("tin {when:?} {status}"));
            }
            3 | 4 => {
                let first = dice.roll(2) == 0;
                let (who, parcel) = if first { (who, &one) } else { ("boss", &two) };
                let code = if dice.roll(2) == 0 { "X1".to_owned() } else { format!("Y{turn_no}") };
                let uri = format!("/shipping/parcels/{}", id(parcel));
                let (status, _) =
                    call(&app, who, "PATCH", &uri, Some(json!({"tracking_code": code}))).await;
                log.push(format!("kiện {} = {code} {status}", if first { 1 } else { 2 }));
            }
            5 => {
                let (tenant, parcel) =
                    if dice.roll(2) == 0 { (&home, &one) } else { (&acme, &two) };
                let write = tenant.db().begin_write().await;
                if let Ok(write) = write {
                    drop(write);
                    if !stopped {
                        busy(&app, tenant, parcel).await;
                        held(tenant, parcel, Some(at("2027-12-20T10:00:00Z"))).await;
                        log.push("bận".to_owned());
                    }
                }
            }
            6 => {
                if !stopped {
                    held(&home, &one, None).await;
                    held(&acme, &two, None).await;
                    log.push("hết bận".to_owned());
                }
            }
            7 => {
                if let Some(north) = &north {
                    stopped = !stopped;
                    turn(&app, north, if stopped { "suspended" } else { "active" }).await;
                    log.push(format!("tạm nghỉ {stopped}"));
                }
            }
            8 | 9 => {
                if north.is_none() && parts < 1 {
                    parts += 1;
                    let place = if parts == 1 { "spare" } else { "spare2" };
                    let name = format!("north{parts}");
                    let made = app.split_tenant("acme", tree.a, &name, place).await.unwrap();
                    app.users().set("north", boss().in_tenant(made.id()));
                    north = Some(made);
                    log.push("tách".to_owned());
                } else if north.is_some() && !stopped {
                    app.merge_tenant(&format!("north{parts}"), "acme", tree.root).await.unwrap();
                    north = None;
                    log.push("gộp".to_owned());
                }
            }
            // Khách kia tạm nghỉ thì không ai hỏi được nó đã làm chưa: giới hạn đã ghi.
            12 | 13 if !stopped => {
                let Some(when) = sent.get(dice.roll(sent.len().max(1) as u64) as usize) else {
                    continue;
                };
                let name = &names[when];
                let said = json!([{"id": name, "code": "X1", "status": "in_transit", "at": when}]);
                let (status, _) = send(&app, &hook, acme.id(), &said).await;
                log.push(format!("gửi lại {name} {status}"));
            }
            _ => {
                app.clock().advance(Duration::from_mins(16));
                drain(&app).await;
                log.push("job".to_owned());
            }
        }
    }
    let home = north.clone().unwrap_or_else(|| acme.clone());
    if let Some(north) = &north {
        turn(&app, north, "active").await;
    }
    held(&home, &one, None).await;
    held(&acme, &two, None).await;
    // Cuối cùng kiện 2 mang mã X1.
    fix(&app, if north.is_some() { "north" } else { "boss" }, &one, "END").await;
    fix(&app, "boss", &two, "X1").await;
    for _ in 0..3 {
        app.clock().advance(Duration::from_mins(16));
        drain(&app).await;
    }
    let mut seen = told(&acme).await;
    let mut left = rows(&acme).await;
    if let Some(north) = &north {
        seen.extend(told(north).await);
        left.extend(rows(north).await);
    }
    seen.sort_unstable();
    sent.sort_unstable();
    if seen == sent {
        Ok(())
    } else {
        Err(format!("hạt {seed}: gửi {sent:?}, ghi {seen:?}; {log:?}; {left:?}"))
    }
}

#[tokio::test]
async fn chuoi_ngau_nhien() {
    let mut wrong = Vec::new();
    for seed in 0..SEEDS {
        let wrong = &mut wrong;
        TestDatabase::run(async |test| {
            if let Err(what) = random(test, seed).await {
                wrong.push(what);
            }
        })
        .await
        .unwrap();
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
