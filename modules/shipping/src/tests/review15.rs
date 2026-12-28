//! Phản ví dụ của lượt kiểm độc lập thứ mười: nhánh hỏng, tin trùng số của hai tài khoản, tin đã bỏ được nhắc lại; và chuỗi ngẫu nhiên có mô hình đối chiếu.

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

pub(super) async fn broken(tenant: &TenantContext, table: &str) {
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    let sql = format!("ALTER TABLE {table} RENAME TO gone");
    write.sql(&sql).execute().await.unwrap();
    write.commit().await.unwrap();
}

/// Nhánh đã tách đang HỎNG (đọc bảng nào của nó cũng lỗi): tin về kiện của chính khách cũ. Mã hãng trả thì làm ngay; mã gõ tay thì chờ, vì mã đó có thể là của một kiện ở nhánh.
async fn nhanh_hong(test: &TestDatabase, typed: bool, table: &str) {
    let (app, acme, tree) = acme(test).await;
    shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    if !typed {
        next_code(&app, "X1");
    }
    let (order, one) = packed(&app, "boss", &b, typed.then_some("X1")).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    broken(&north, table).await;
    let (status, answer) = send(&app, &hook, acme.id(), &delivered()).await;
    let got = (text(&see(&app, "boss", &one).await["status"]), paid(&app, "boss", &order).await);
    let expected = if typed { ("waiting", 0) } else { ("delivered", 125_000) };
    assert_eq!((status.as_u16(), (&*got.0, got.1)), (200, expected), "{answer}");
}

#[tokio::test]
async fn nhanh_hong_ma_go() {
    TestDatabase::run(async |test| nhanh_hong(test, true, "shipping_parcel").await).await.unwrap();
}

#[tokio::test]
async fn nhanh_hong_ma_hang_tra() {
    TestDatabase::run(async |test| nhanh_hong(test, false, "shipping_parcel").await).await.unwrap();
}

#[tokio::test]
async fn nhanh_hong_so_tin_ma_go() {
    TestDatabase::run(async |test| nhanh_hong(test, true, "shipping_update").await).await.unwrap();
}

/// `acme` (từng tách `north`) gộp vào `big`; `north` hỏng. Tin tới địa chỉ cũ về kiện của `big`, mã hãng trả. Địa chỉ nói rõ tin là của tài khoản `acme`, nên không phải chờ ai. Tới địa chỉ của `big` thì phải nghe cả `north` rồi mới biết không ai khác mang mã đó.
#[tokio::test]
async fn nhanh_hong_sau_khi_gop() {
    TestDatabase::run(async |test| {
        let (app, _, big, tree, top) = two(test).await;
        shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        packed(&app, "boss", &b, None).await;
        let old = hook_of(&app, "boss").await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        next_code(&app, "X1");
        let (order, one) = packed(&app, "boss", &b, None).await;
        app.merge_tenant("acme", "big", top.a).await.unwrap();
        drain(&app).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        broken(&north, "shipping_parcel").await;
        let new = hook_of(&app, "big").await;
        let (status, answer) = send(&app, &new, big.id(), &delivered()).await;
        let seen = async || {
            (text(&see(&app, "big", &one).await["status"]), paid(&app, "big", &order).await)
        };
        assert_eq!((status.as_u16(), seen().await), (200, ("waiting".to_owned(), 0)), "{answer}");
        let kept = rows(&big).await;
        assert_eq!(kept[0].2.as_deref(), Some("shipping.update_undecided"), "{kept:?}");
        let (status, answer) = send(&app, &old, big.id(), &delivered()).await;
        let done = ("delivered".to_owned(), 125_000);
        assert_eq!((status.as_u16(), seen().await), (200, done), "{answer}");
    })
    .await
    .unwrap();
}

/// Tin của tài khoản `acme` đang chờ lúc gộp (nói 1.000 đ), chưa kiện nào mang mã. Sau khi gộp có người gõ mã đó vào một kiện: khách này nay có cả hai tài khoản và mã gõ tay không nói kiện là của tài khoản nào, nên tin đang chờ là tin về kiện đó.
///
/// Rồi tài khoản kia báo 125.000 đ. Tiền đã ghi vào đơn không tự đổi theo hãng (một khoản đã ghi chỉ người mới sửa), nhưng số sau KHÔNG được mất im lặng: khoản thu mang cả hai số và vấn đề `cash_reported_twice`, số liệu tổng quan đếm nó, cửa hàng được báo.
#[tokio::test]
async fn noi_homes_giu_noi_dung_cu() {
    TestDatabase::run(async |test| {
        let (app, acme, big, tree, top) = two(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let c = shop_as(&app, "big", top.a.as_uuid(), "C").await;
        packed(&app, "boss", &a, None).await;
        let old = hook_of(&app, "boss").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let lie = news("1", "X1", "in_transit", "2026-12-20T08:00:00Z", Some(1_000));
        assert_eq!(send(&app, &old, acme.id(), &lie).await.0.as_u16(), 200);
        app.merge_tenant("acme", "big", top.a).await.unwrap();
        drain(&app).await;
        let new = hook_of(&app, "big").await;
        let (order, one) = packed(&app, "big", &c, Some("X1")).await;
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "big", &order).await, 1_000, "{:?}", rows(&big).await);
        assert_eq!(send(&app, &new, big.id(), &delivered()).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        let got = (text(&see(&app, "big", &one).await["status"]), paid(&app, "big", &order).await);
        assert_eq!(got, ("delivered".to_owned(), 1_000), "{:?}", rows(&big).await);
        let uri = format!("/shipping/collections?parcel_id={}", id(&one));
        let cash = ok(&app, "big", "GET", &uri, None).await[0].clone();
        assert_eq!(
            (&cash["collected_minor"], &cash["also_told_minor"], &cash["odd"], &cash["problem"]),
            (&json!(1_000), &json!(125_000), &json!(true), &json!("shipping.cash_reported_twice"))
        );
        let figures = ok(&app, "big", "GET", "/kernel/figures?limit=100", None).await;
        let odd = figures.as_array().unwrap().iter().find(|one| one["id"] == "shipping.cash_odd");
        assert_eq!(odd.unwrap()["count"], 1);
        let sent = app.api::<FakeNotifier>().unwrap().sent();
        assert_eq!(sent.iter().filter(|one| one.kind == "shipping.cash_odd").count(), 2);
    })
    .await
    .unwrap();
}

/// Tin bị bỏ sau ba ngày (chưa ai biết mã). Rồi mã được gõ vào kiện, nhánh giữ kiện tách ra và tạm nghỉ; hãng gửi lại, nhận 200; nhánh trở lại.
async fn bo_roi_nghi(test: &TestDatabase, early: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let hook = hook_of(&app, "boss").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    if early {
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        for _ in 0..5 {
            pass(&app, Duration::from_days(1)).await;
        }
    }
    let (order, one) = packed(&app, "boss", &a, Some("X1")).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    turn(&app, &north, "suspended").await;
    let (status, _) = send(&app, &hook, acme.id(), &delivered()).await;
    assert_eq!(status.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    turn(&app, &north, "active").await;
    for _ in 0..3 {
        pass(&app, Duration::from_mins(20)).await;
    }
    let got = (text(&see(&app, "north", &one).await["status"]), paid(&app, "north", &order).await);
    assert_eq!(
        got,
        ("delivered".to_owned(), 125_000),
        "{:?} {:?}",
        rows(&acme).await,
        rows(&north).await
    );
}

#[tokio::test]
async fn bo_roi_gui_lai_luc_nghi() {
    TestDatabase::run(async |test| bo_roi_nghi(test, true).await).await.unwrap();
}

#[tokio::test]
async fn bo_roi_gui_lai_luc_mo() {
    TestDatabase::run(async |test| bo_roi_nghi(test, false).await).await.unwrap();
}

/// Như `dua_sang_bo_roi_gui_lai` của review14, thêm một nhánh KHÁC không liên quan đang tạm nghỉ lúc gửi lại.
async fn bo_roi_nhanh_khac_nghi(test: &TestDatabase, other_rests: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (_, one) = packed(&app, "boss", &a, Some("X1")).await;
    // Nhánh A1 tách trước, không giữ kiện nào.
    let south = split(&app, "acme", tree.a1, "south", "spare2").await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    drain(&app).await;
    busy(&app, &north, &one).await;
    held(&north, &one, Some(at("2027-12-20T10:00:00Z"))).await;
    turn(&app, &north, "suspended").await;
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    turn(&app, &north, "active").await;
    app.clock().advance(Duration::from_mins(16));
    drain(&app).await;
    held(&north, &one, None).await;
    fix(&app, "north", &one, "Y1").await;
    for _ in 0..5 {
        pass(&app, Duration::from_days(1)).await;
    }
    let (order, _) = packed(&app, "boss", &b, Some("X1")).await;
    if other_rests {
        turn(&app, &south, "suspended").await;
    }
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    if other_rests {
        assert_eq!(paid(&app, "boss", &order).await, 0, "chưa hỏi được `south`");
        turn(&app, &south, "active").await;
        pass(&app, Duration::from_mins(20)).await;
    }
    assert_eq!(
        paid(&app, "boss", &order).await,
        125_000,
        "{:?} {:?}",
        rows(&acme).await,
        rows(&north).await
    );
}

#[tokio::test]
async fn nhanh_khac_nghi() {
    TestDatabase::run(async |test| bo_roi_nhanh_khac_nghi(test, true).await).await.unwrap();
}

#[tokio::test]
async fn nhanh_khac_dang_mo() {
    TestDatabase::run(async |test| bo_roi_nhanh_khac_nghi(test, false).await).await.unwrap();
}

/// Hai tài khoản trùng mã vận đơn VÀ mã tin, cả hai mã do hãng trả, sau khi gộp. Tin tới địa chỉ của khách ở lại có thể là của tài khoản nào cũng được (người ta dán lại địa chỉ đó cho cả hai), nên nó chờ người xem và không kiện nào được ghi theo nó. Tin tới địa chỉ CŨ của khách đã gộp thì chỉ có thể là của tài khoản `north`: nó vào đúng kiện Q ngay, không chờ ai.
///
/// Tin về kiện P (tài khoản `acme`) không đổi gì ở P ("đã huỷ"), hay P đang bận; rồi tin về Q (tài khoản `north`).
async fn trung_hai_tai_khoan(test: &TestDatabase, how: &str) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    next_code(&app, "X1");
    let (_, p) = packed(&app, "boss", &b, None).await;
    let hook_north = hook_of(&app, "north").await;
    next_code(&app, "X1");
    let (q_order, q) = packed(&app, "north", &a, None).await;
    app.merge_tenant("north", "acme", tree.root).await.unwrap();
    drain(&app).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    match how {
        "silent" => {
            let said = news("1", "X1", "cancelled", "2026-12-20T08:00:00Z", None);
            assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        }
        "busy" => {
            busy(&app, &acme, &p).await;
            held(&acme, &p, Some(at("2027-12-20T10:00:00Z"))).await;
            assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        }
        _ => assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200),
    }
    assert_eq!(send(&app, &hook_north, acme.id(), &delivered()).await.0.as_u16(), 200);
    held(&acme, &p, None).await;
    for _ in 0..2 {
        pass(&app, Duration::from_mins(20)).await;
    }
    let of_p = text(&see(&app, "boss", &p).await["status"]);
    let got =
        (of_p, text(&see(&app, "boss", &q).await["status"]), paid(&app, "boss", &q_order).await);
    let only_q = ("waiting".to_owned(), "delivered".to_owned(), 125_000);
    let kept = rows(&acme).await;
    assert_eq!(got, only_q, "{kept:?}");
    let undecided = Some("shipping.update_undecided".to_owned());
    let of_q = Some(uuid(&id(&q)));
    let expected = [("waiting".to_owned(), None, undecided), ("applied".to_owned(), of_q, None)];
    assert_eq!(kept, expected);
}

#[tokio::test]
async fn tin_khong_doi_gi() {
    TestDatabase::run(async |test| trung_hai_tai_khoan(test, "silent").await).await.unwrap();
}

#[tokio::test]
async fn kien_ban() {
    TestDatabase::run(async |test| trung_hai_tai_khoan(test, "busy").await).await.unwrap();
}

#[tokio::test]
async fn trung_so_tung_kien() {
    TestDatabase::run(async |test| trung_hai_tai_khoan(test, "").await).await.unwrap();
}

/// Nhánh `north` ĐỨNG (bảng `table` bị khoá, không trả lời). `south` khoẻ mạnh đã làm tin ở kiện 1; mã sửa, gõ vào kiện 2 ở `acme`; hãng gửi lại. Chỉ PostgreSQL.
async fn nhanh_dung(test: &TestDatabase, table: Option<&str>, south_first: bool) {
    if test.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite {
        return;
    }
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let c = shop(&app, tree.root.as_uuid(), "C").await;
    let hook = hook_of(&app, "boss").await;
    let (one_order, one) = packed(&app, "boss", &b, Some("X1")).await;
    packed(&app, "boss", &a, None).await;
    // Thứ tự tách là thứ tự hỏi, không ai chọn được: thử cả hai.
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
    send(&app, &hook, acme.id(), &cash_only()).await;
    drain(&app).await;
    assert_eq!(paid(&app, "south", &one_order).await, 125_000);
    fix(&app, "south", &one, "Y1").await;
    let (two_order, _) = packed(&app, "boss", &c, Some("X1")).await;
    let write = autoxide_testkit::all_tenants(north.database()).begin_write().await.unwrap();
    if let Some(table) = table {
        let sql = format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE");
        write.sql(&sql).execute().await.unwrap();
    }
    let said = cash_only();
    let asked = send(&app, &hook, acme.id(), &said);
    // Bảng còn bị khoá suốt lúc hỏi: có câu trả lời 200 nghĩa là tin không đứng chờ nhánh đó.
    let answer = tokio::time::timeout(std::time::Duration::from_secs(120), asked).await;
    drop(write);
    let (status, answer) = answer.expect("đứng chờ nhánh không trả lời");
    assert_eq!(status.as_u16(), 200, "{answer}");
    let sums = (paid(&app, "south", &one_order).await, paid(&app, "boss", &two_order).await);
    assert_eq!(sums, (125_000, 0));
}

#[tokio::test]
async fn nhanh_dung_so_tin() {
    TestDatabase::run(async |test| nhanh_dung(test, Some("shipping_update"), true).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn nhanh_dung_kien() {
    TestDatabase::run(async |test| nhanh_dung(test, Some("shipping_parcel"), true).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn khong_nhanh_nao_dung() {
    TestDatabase::run(async |test| nhanh_dung(test, None, true).await).await.unwrap();
}

/// Sau khi gộp, cùng một tin (hai kiện cùng mã ở hai tài khoản thì để người xem: `review19.rs`) tới cả địa chỉ cũ lẫn mới, nhiều bản cùng lúc, cùng job. Mỗi tin làm một lần: một dòng gắn với kiện, một chặng.
#[tokio::test]
async fn dong_thoi_hai_dia_chi() {
    TestDatabase::run(async |test| {
        let (app, _, big, tree, top) = two(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let old = hook_of(&app, "boss").await;
        let (one, _) = packed(&app, "boss", &a, Some("X1")).await;
        app.merge_tenant("acme", "big", top.a).await.unwrap();
        drain(&app).await;
        let new = hook_of(&app, "big").await;
        let (two, _) = packed(&app, "big", &b, Some("X2")).await;
        let signer = big.id();
        for turn in 0..6 {
            let when = format!("2026-12-20T03:0{turn}:00Z");
            let mut said = news(&format!("m{turn}"), "X1", "in_transit", &when, Some(1_000));
            said[0]["place"] = json!(format!("m{turn}"));
            app.clock().set(at("2026-12-20T09:00:00Z"));
            app.clock().advance(Duration::from_mins(16 * (turn + 1)));
            let all = tokio::join!(
                send(&app, &old, signer, &said),
                send(&app, &new, signer, &said),
                send(&app, &old, signer, &said),
                send(&app, &new, signer, &said),
                app.run_jobs()
            );
            for status in [all.0.0, all.1.0, all.2.0, all.3.0] {
                assert_eq!(status.as_u16(), 200);
            }
        }
        pass(&app, Duration::from_mins(20)).await;
        let read = big.db().read_latest();
        let find = read.find::<History>().filter(History::CREATED_BY_KIND.eq("carrier".to_owned()));
        let mut places: Vec<_> =
            find.all().await.unwrap().into_iter().filter_map(|row| row.place).collect();
        places.sort();
        assert_eq!(places, ["m0", "m1", "m2", "m3", "m4", "m5"]);
        // Mỗi tin đúng một dòng gắn với kiện. Bản gửi trùng tới sau khi tin đã xong có thể có dòng riêng (chữ ký nói thay cho hai tài khoản, dòng đã xong chỉ nói về một), nhưng nó phải đóng, và không kêu gì.
        let kept = rows(&big).await;
        assert_eq!(kept.iter().filter(|row| row.1.is_some()).count(), 6, "{kept:?}");
        assert!(kept.iter().all(|row| row.0 == "applied" && row.2.is_none()), "{kept:?}");
        assert_eq!((paid(&app, "big", &one).await, paid(&app, "big", &two).await), (1_000, 0));
    })
    .await
    .unwrap();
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
        // `G3` là mã hãng trả cho tài khoản của `big`: hãng không gửi nó tới địa chỉ của `acme`.
        let theirs = self.sent[index].said[0]["code"] == "G3";
        let hook = if self.merged && (theirs || dice.roll(2) == 0) { &self.new } else { &self.old };
        let signer = self.holder().1.id();
        let said = &self.sent[index].said;
        let mut answers = Vec::new();
        if twice {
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
                if crate::updates::shared(&told.allowed, &parcel).is_empty() {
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
        match dice.roll(20) {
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
                if !(world.asleep && (which == 0) == (world.parts == 1)) {
                    let status = world.retype(which, &code).await;
                    world.log.push(format!("P{} := {code} {status}", which + 1));
                }
            }
            8 => {
                let which = dice.roll(world.parcels.len() as u64) as usize;
                let (_, parcel, in_a) = &world.parcels[which];
                if !(world.asleep && *in_a == (world.parts == 1)) {
                    let tenant = world.home(*in_a).1;
                    busy(&world.app, &tenant, parcel).await;
                    held(&tenant, parcel, Some(at("2027-12-20T10:00:00Z"))).await;
                    world.log.push(format!("P{} bận", which + 1));
                }
            }
            9 => {
                if !world.asleep {
                    world.free().await;
                    world.log.push("hết bận".to_owned());
                }
            }
            10 => {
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
            11 | 12 => {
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
                if !world.merged && turn_no > 8 {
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
            15 | 16 if !world.asleep && !world.sent.is_empty() => {
                let index = dice.roll(world.sent.len() as u64) as usize;
                if !world.sent[index].foreign {
                    world.log.push(format!("lại {}", world.sent[index].name));
                    let twice = dice.roll(4) == 0;
                    world.deliver(index, &mut dice, twice).await?;
                }
            }
            17 if !world.asleep => {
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
            _ => {
                world.job().await;
                world.log.push("job".to_owned());
            }
        }
        world.look().await?;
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
    let (mut all, mut parcels): (Vec<Update>, Vec<Parcel>) = Default::default();
    for tenant in world.tenants() {
        let read = tenant.db().read_latest();
        all.extend(read.find::<Update>().all().await.unwrap());
        parcels.extend(read.find::<Parcel>().all().await.unwrap());
    }
    // Tin được chờ người xem chỉ khi máy thật sự không biết được: chữ ký nói thay cho nhiều tài khoản, và mã đó đang ở kiện của tài khoản khác với tài khoản đã làm tin này, hay ở kiện của hai tài khoản.
    let unclear = |row: &Update| {
        let signed = crate::text::ids_of(&row.homes);
        let mut holding: Vec<Uuid> = parcels
            .iter()
            .filter(|one| one.tracking_key.as_deref() == Some(&row.tracking_key) && !one.code_lost)
            .flat_map(|one| crate::updates::shared(&signed, one))
            .collect();
        holding.sort();
        holding.dedup();
        let done =
            all.iter().filter(|one| one.event_key == row.event_key && one.parcel_id.is_some());
        let done: Vec<Uuid> = done.flat_map(|one| crate::text::ids_of(&one.homes)).collect();
        let other = !done.is_empty() && holding.iter().any(|account| !done.contains(account));
        signed.len() > 1 && row.problem.is_some() && (holding.len() > 1 || other)
    };
    let mut asked = std::collections::BTreeSet::new();
    for row in all.iter().filter(|row| row.state == "waiting") {
        if !unclear(row) {
            return Err(format!("{} chờ mãi", row.event_key));
        }
        asked.insert(row.event_key.clone());
    }
    for tenant in world.tenants() {
        let read = tenant.db().read_latest();
        let find = read.find::<History>().filter(History::CREATED_BY_KIND.eq("carrier".to_owned()));
        steps.extend(find.order_asc(History::ID).all().await.unwrap());
    }
    for told in &world.sent {
        let count = steps.iter().filter(|row| row.place.as_deref() == Some(&told.name)).count();
        if count != 1 && !(count == 0 && (told.foreign || asked.contains(&told.name))) {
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
const SEEDS: u64 = 6;

#[tokio::test]
async fn mo_hinh() {
    let mut wrong = Vec::new();
    for seed in 0..SEEDS {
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
