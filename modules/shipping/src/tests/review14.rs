//! Phản ví dụ của lượt kiểm độc lập thứ chín: thế nào là cùng một tin khi đổi địa chỉ, gộp khách; nhánh hỏng không chặn khách cũ.

use autoxide_kernel::access::Principal;

use self::outside::SqlQueries as _;
use super::carrier::FakeCarrier;
use super::*;
use crate::api::ParcelStatus as Status;
use crate::entity::{Parcel, Update};
use crate::moves::Step;

#[cfg(test)]
mod outside {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
}

pub(super) fn news(id: &str, code: &str, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

pub(super) fn delivered() -> Value {
    news("1", "X1", "delivered", "2026-12-20T08:00:00Z", Some(125_000))
}

pub(super) fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

/// (khách ghi, trạng thái, kiện, mã lỗi) của mọi tin ở khách.
pub(super) async fn rows(tenant: &TenantContext) -> Vec<(String, Option<Uuid>, Option<String>)> {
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

pub(super) async fn see(app: &TestApp, who: &str, parcel: &Value) -> Value {
    ok(app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
}

pub(super) async fn paid(app: &TestApp, who: &str, order: &Value) -> i64 {
    let seen = ok(app, who, "GET", &format!("/orders/{}", id(order)), None).await;
    minor(&seen["amounts"], "paid_minor")
}

pub(super) struct Shop {
    pub org: Uuid,
    pub fake: String,
    pub pan: String,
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

pub(super) async fn shop(app: &TestApp, org: Uuid, name: &str) -> Shop {
    shop_as(app, "boss", org, name).await
}

pub(super) async fn packed(
    app: &TestApp,
    who: &str,
    shop: &Shop,
    code: Option<&str>,
) -> (Value, Value) {
    let key = Uuid::now_v7().to_string();
    let order = order_at(app, who, &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
    let mut body = json!({"order_id": order["id"]});
    if let Some(code) = code {
        body["tracking_code"] = json!(code);
    }
    let parcel = ok(app, who, "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

pub(super) async fn acme(test: &TestDatabase) -> (TestApp, TenantContext, Tree) {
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

pub(super) async fn split(
    app: &TestApp,
    from: &str,
    org: OrgId,
    name: &str,
    place: &str,
) -> TenantContext {
    let made = app.split_tenant(from, org, name, place).await.unwrap();
    app.users().set(name, boss().in_tenant(made.id()));
    made
}

pub(super) async fn turn(app: &TestApp, tenant: &TenantContext, status: &str) {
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

pub(super) async fn fix(app: &TestApp, who: &str, parcel: &Value, code: &str) {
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

pub(super) fn next_code(app: &TestApp, code: &str) {
    app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some(code.to_owned());
}

/// Tin đã làm ở nhánh; nhánh tạm nghỉ, hãng gửi lại (200, giữ ở khách cũ); nhánh trở lại, mọi job chạy xong; gộp về.
/// `asleep` = false: đối chứng, gửi lại lúc nhánh vẫn mở.
async fn gop_ve(test: &TestDatabase, asleep: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let hook = hook_of(&app, "boss").await;
    let (order, _) = packed(&app, "boss", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    send(&app, &hook, acme.id(), &cash_only()).await;
    drain(&app).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    assert_eq!(paid(&app, "north", &order).await, 125_000);
    if asleep {
        turn(&app, &north, "suspended").await;
    }
    let (status, _) = send(&app, &hook, acme.id(), &cash_only()).await;
    assert_eq!(status.as_u16(), 200);
    turn(&app, &north, "active").await;
    pass(&app, Duration::from_mins(20)).await;
    let merged = app.merge_tenant("north", "acme", tree.root).await;
    assert!(
        merged.is_ok(),
        "gộp bị chặn: {:?}; acme {:?} north {:?}",
        merged.err(),
        rows(&acme).await,
        rows(&north).await
    );
}

#[tokio::test]
async fn gop_ve_sau_khi_gui_lai_luc_nghi() {
    TestDatabase::run(async |test| gop_ve(test, true).await).await.unwrap();
}

#[tokio::test]
async fn gop_ve_doi_chung() {
    TestDatabase::run(async |test| gop_ve(test, false).await).await.unwrap();
}

/// `acme` đã gộp vào `big`; hãng còn gửi tới địa chỉ cũ (khoá của big). Tin làm ở kiện 1 (gõ nhầm). Người vận hành đổi địa chỉ ở hãng sang của `big` như tài liệu dặn, sửa mã, nhờ gửi lại.
/// `moved` = false: đối chứng, địa chỉ không đổi.
async fn doi_dia_chi(test: &TestDatabase, moved: bool) {
    let (app, _, big, tree, top) = two(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    // Khách nào cũng phải từng dùng tài khoản của mình.
    packed(&app, "boss", &a, None).await;
    let old = hook_of(&app, "boss").await;
    app.merge_tenant("acme", "big", top.a).await.unwrap();
    drain(&app).await;
    let new = hook_of(&app, "big").await;
    assert_ne!(old, new);
    let (one_order, one) = packed(&app, "big", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    assert_eq!(send(&app, &old, big.id(), &cash_only()).await.0.as_u16(), 200);
    drain(&app).await;
    assert_eq!(paid(&app, "big", &one_order).await, 125_000);
    fix(&app, "big", &one, "Y1").await;
    let (two_order, _) = packed(&app, "big", &b, Some("X1")).await;
    let hook = if moved { &new } else { &old };
    assert_eq!(send(&app, hook, big.id(), &cash_only()).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let sums = (paid(&app, "big", &one_order).await, paid(&app, "big", &two_order).await);
    assert_eq!(sums.0 + sums.1, 125_000, "một tin, tiền ở hai đơn: {sums:?}");
}

#[tokio::test]
async fn gui_lai_toi_dia_chi_moi() {
    TestDatabase::run(async |test| doi_dia_chi(test, true).await).await.unwrap();
}

#[tokio::test]
async fn gui_lai_toi_dia_chi_cu_doi_chung() {
    TestDatabase::run(async |test| doi_dia_chi(test, false).await).await.unwrap();
}

/// Hai tài khoản trùng mã vận đơn và mã tin. Tin của tài khoản `acme` làm xong ở kiện 1 (gõ tay). `north` gộp vào, địa chỉ tài khoản `north` ở hãng đổi sang của `acme`. Tin của tài khoản `north` về kiện 2 (mã hãng trả).
/// Tin không nói nó của tài khoản nào, và cả hai kiện mang mã đó, nên máy không được chọn thay: người xem phải thấy.
async fn trung_ca_hai(test: &TestDatabase, event: &str) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let (one_order, _) = packed(&app, "boss", &b, Some("X1")).await;
    next_code(&app, "X1");
    let (two_order, two) = packed(&app, "north", &a, None).await;
    assert_eq!(two["tracking_code"], "X1");
    app.clock().set(at("2026-12-20T09:00:00Z"));
    send(&app, &hook, acme.id(), &cash_only()).await;
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    app.merge_tenant("north", "acme", tree.root).await.unwrap();
    drain(&app).await;
    let mut said = delivered();
    said[0]["id"] = json!(event);
    assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let got =
        (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &two_order).await);
    assert_eq!(got, ("waiting".to_owned(), 0), "{:?}", rows(&acme).await);
    let undecided = ("waiting".to_owned(), None, Some("shipping.update_undecided".to_owned()));
    assert!(rows(&acme).await.contains(&undecided), "{:?}", rows(&acme).await);
}

#[tokio::test]
async fn hai_tai_khoan_trung_ma_tin() {
    TestDatabase::run(async |test| trung_ca_hai(test, "1").await).await.unwrap();
}

#[tokio::test]
async fn hai_tai_khoan_doi_chung() {
    TestDatabase::run(async |test| trung_ca_hai(test, "2").await).await.unwrap();
}

/// Tin tới `acme` trước khi `north` gộp vào (chưa nói được về tài khoản `north`), nên chờ. Gộp xong, hãng gửi lại: nay nói được, kiện tìm thấy, mà đang bận. Hãng nhận 200. Kiện hết bận.
/// `kept` = false: đối chứng, tin chỉ tới lần đầu sau khi gộp.
async fn gui_lai_luc_ban(test: &TestDatabase, kept: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let hook = hook_of(&app, "boss").await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let (order, one) = packed(&app, "north", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    if kept {
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    }
    app.merge_tenant("north", "acme", tree.root).await.unwrap();
    drain(&app).await;
    busy(&app, &acme, &one).await;
    held(&acme, &one, Some(at("2027-12-20T10:00:00Z"))).await;
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    held(&acme, &one, None).await;
    for _ in 0..5 {
        pass(&app, Duration::from_days(1)).await;
    }
    let got = (text(&see(&app, "boss", &one).await["status"]), paid(&app, "boss", &order).await);
    assert_eq!(got, ("delivered".to_owned(), 125_000), "{:?}", rows(&acme).await);
}

#[tokio::test]
async fn gui_lai_sau_khi_gop_luc_ban() {
    TestDatabase::run(async |test| gui_lai_luc_ban(test, true).await).await.unwrap();
}

#[tokio::test]
async fn gui_lai_sau_khi_gop_luc_ban_doi_chung() {
    TestDatabase::run(async |test| gui_lai_luc_ban(test, false).await).await.unwrap();
}

/// Nhánh đã tách ra đang hỏng: tin về kiện của CHÍNH khách cũ (mã hãng trả) phải vẫn làm được.
async fn nhanh_hong(test: &TestDatabase, how: &str) {
    let (app, acme, tree) = acme(test).await;
    shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    next_code(&app, "X1");
    let (order, one) = packed(&app, "boss", &b, None).await;
    assert_eq!(one["tracking_code"], "X1");
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    match how {
        "table" => {
            let write =
                autoxide_testkit::all_tenants(north.database()).begin_write().await.unwrap();
            let sql = "ALTER TABLE shipping_update RENAME TO gone";
            write.sql(sql).execute().await.unwrap();
            write.commit().await.unwrap();
        }
        status => turn(&app, &north, status).await,
    }
    let (status, answer) = send(&app, &hook, acme.id(), &delivered()).await;
    let got = (text(&see(&app, "boss", &one).await["status"]), paid(&app, "boss", &order).await);
    assert_eq!(
        (status.as_u16(), got),
        (200, ("delivered".to_owned(), 125_000)),
        "nhánh {how}: {answer}"
    );
}

#[tokio::test]
async fn nhanh_bao_tri_chan_khach_cu() {
    TestDatabase::run(async |test| nhanh_hong(test, "maintenance").await).await.unwrap();
}

#[tokio::test]
async fn nhanh_hong_database_chan_khach_cu() {
    TestDatabase::run(async |test| nhanh_hong(test, "table").await).await.unwrap();
}

#[tokio::test]
async fn nhanh_tam_nghi_doi_chung() {
    TestDatabase::run(async |test| nhanh_hong(test, "suspended").await).await.unwrap();
}

/// Hãng báo trước cả câu trả lời đặt; trong lúc đó nhánh cũ bảo trì. Lệnh đặt vẫn xong; tin (của chính khách này) có được làm không, và sau khi nhánh trở lại thì sao.
async fn bao_truoc_khi_dat(test: &TestDatabase, status: &str) {
    let (app, acme, tree) = acme(test).await;
    shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    packed(&app, "boss", &b, None).await;
    let hook = hook_of(&app, "boss").await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    // Tin kể chuyện của lúc này, không phải của lúc chưa có kiện (tin như vậy phải chờ nhánh trả lời).
    let mut said = delivered();
    said[0]["at"] = json!("2026-12-20T09:00:00Z");
    assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
    turn(&app, &north, status).await;
    next_code(&app, "X1");
    let (order, one) = packed(&app, "boss", &b, None).await;
    assert_eq!((&one["tracking_code"], &one["booking"]), (&json!("X1"), &json!("booked")));
    let soon = paid(&app, "boss", &order).await;
    pass(&app, Duration::from_mins(20)).await;
    let later = paid(&app, "boss", &order).await;
    turn(&app, &north, "active").await;
    pass(&app, Duration::from_mins(20)).await;
    let end = paid(&app, "boss", &order).await;
    assert_eq!((soon, later, end), (125_000, 125_000, 125_000), "{:?}", rows(&acme).await);
}

#[tokio::test]
async fn bao_truoc_nhanh_bao_tri() {
    TestDatabase::run(async |test| bao_truoc_khi_dat(test, "maintenance").await).await.unwrap();
}

#[tokio::test]
async fn bao_truoc_doi_chung() {
    TestDatabase::run(async |test| bao_truoc_khi_dat(test, "suspended").await).await.unwrap();
}

/// Tin được đưa sang nhánh rồi bị bỏ ở đó sau ba ngày (mã đã sửa). Người gõ mã muộn ở khách cũ, nhờ hãng gửi lại: "gõ mã sau đó rồi nhờ hãng gửi lại thì tin được làm".
/// `forward` = false: đối chứng, tin tới thẳng nhánh.
async fn bo_roi_gui_lai(test: &TestDatabase, forward: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (_, one) = packed(&app, "boss", &a, Some("X1")).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    drain(&app).await;
    busy(&app, &north, &one).await;
    held(&north, &one, Some(at("2027-12-20T10:00:00Z"))).await;
    if forward {
        turn(&app, &north, "suspended").await;
    }
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    if forward {
        turn(&app, &north, "active").await;
        app.clock().advance(Duration::from_mins(16));
        drain(&app).await;
    }
    held(&north, &one, None).await;
    fix(&app, "north", &one, "Y1").await;
    for _ in 0..5 {
        pass(&app, Duration::from_days(1)).await;
    }
    let now = (rows(&acme).await, rows(&north).await);
    let (order, _) = packed(&app, "boss", &b, Some("X1")).await;
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    assert_eq!(
        paid(&app, "boss", &order).await,
        125_000,
        "trước khi gửi lại {now:?}; acme {:?} north {:?}",
        rows(&acme).await,
        rows(&north).await
    );
}

#[tokio::test]
async fn dua_sang_bo_roi_gui_lai() {
    TestDatabase::run(async |test| bo_roi_gui_lai(test, true).await).await.unwrap();
}

#[tokio::test]
async fn dua_sang_bo_roi_gui_lai_doi_chung() {
    TestDatabase::run(async |test| bo_roi_gui_lai(test, false).await).await.unwrap();
}

/// Hãng báo trước `count` tin; database của nhánh cũ đứng (không trả lời) đúng lúc khách cũ đặt vận đơn. Người đang gói hàng chờ bao lâu.
#[tokio::test]
async fn dat_van_don_luc_database_nhanh_dung() {
    TestDatabase::run(async |test| {
        if test.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite {
            return;
        }
        let (app, acme, tree) = acme(test).await;
        shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        packed(&app, "boss", &b, None).await;
        let hook = hook_of(&app, "boss").await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        for (event, status, hour) in
            [("1", "picked_up", 5), ("2", "in_transit", 6), ("3", "in_transit", 7)]
        {
            let said = news(event, "X1", status, &format!("2026-12-20T0{hour}:00:00Z"), None);
            assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        }
        let write = autoxide_testkit::all_tenants(north.database()).begin_write().await.unwrap();
        write.sql("LOCK TABLE shipping_update IN ACCESS EXCLUSIVE MODE").execute().await.unwrap();
        next_code(&app, "X1");
        let key = Uuid::now_v7().to_string();
        let order = order_at(&app, "boss", &key, b.org, &b.fake, &[(&b.pan, 1)]).await;
        let body = json!({"order_id": order["id"]});
        let asked = call(&app, "boss", "POST", "/shipping/parcels", Some(body));
        // Bảng còn bị khoá suốt lúc hỏi: có câu trả lời thành công nghĩa là không ai đứng chờ nhánh đó.
        let answer = tokio::time::timeout(std::time::Duration::from_secs(120), asked).await;
        drop(write);
        let (status, answer) = answer.expect("đứng chờ nhánh không trả lời");
        assert!(status.is_success(), "{status} {answer}");
    })
    .await
    .unwrap();
}
