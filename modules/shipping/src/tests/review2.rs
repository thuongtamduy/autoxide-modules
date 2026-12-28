//! Phản ví dụ của lượt kiểm độc lập thứ nhất: tách, gộp, địa chỉ nhận tin, dữ liệu cá nhân.

use autoxide_kernel::access::Principal;
use autoxide_testkit::MemoryStorage;

use self::kit_a::{SqlQueries as _, Storage};
use super::carrier::{FakeCarrier, Mood};
use super::*;
use crate::entity::{Parcel, Update};

#[cfg(test)]
mod kit_a {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
}

/// Một cửa hàng đủ mọi thứ ở nút `org`.
struct Shop {
    org: Uuid,
    own: String,
    fake: String,
    pan: String,
}

async fn world(test: &TestDatabase) -> World {
    let app = builder(test)
        .tenant("acme")
        .placement("spare")
        .placement("spare2")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .provide::<dyn Storage>(std::sync::Arc::new(MemoryStorage::new()))
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::plant(&acme).await;
    World { app, acme, tree }
}

fn news(id: &str, code: &Value, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

impl World {
    async fn shop(&self, org: Uuid, name: &str) -> Shop {
        let app = &self.app;
        let house = json!({"code": name, "name": name, "org_id": org});
        let house = id(&ok(app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        let pan = goods_at(app, &format!("SP{name}"), 100_000, Some(500), Some(org)).await;
        receive(app, &house, &pan, 50).await;
        let sender = json!({"sender": {"name": name, "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
        ok(app, "boss", "PUT", &format!("/shipping/senders/{org}"), Some(sender)).await;
        let mut made = Vec::new();
        for (title, kind) in [("Tự giao", "own"), ("Qua hãng", "carrier")] {
            let body = service_body(org, title, kind);
            let service = id(&ok(app, "boss", "POST", "/shipping/services", Some(body)).await);
            let uri = format!("/shipping/services/{service}/tariffs");
            ok(app, "boss", "POST", &uri, Some(flat(25_000))).await;
            made.push(service);
        }
        let [own, fake] = made.try_into().unwrap();
        Shop { org, own, fake, pan }
    }

    async fn packed(&self, who: &str, shop: &Shop, service: &str) -> (Value, Value) {
        let key = Uuid::now_v7().to_string();
        let order = order_at(&self.app, who, &key, shop.org, service, &[(&shop.pan, 1)]).await;
        let body = json!({"order_id": order["id"]});
        let parcel = ok(&self.app, who, "POST", "/shipping/parcels", Some(body)).await;
        (order, parcel)
    }

    async fn split(&self, org: OrgId, name: &str, place: &str) -> TenantContext {
        let made = self.app.split_tenant("acme", org, name, place).await.unwrap();
        self.app.users().set(name, boss().in_tenant(made.id()));
        made
    }

    async fn seen(&self, who: &str, parcel: &Value) -> Value {
        ok(&self.app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
    }

    fn carrier(&self) -> std::sync::Arc<FakeCarrier> {
        self.app.api::<FakeCarrier>().unwrap()
    }
}

/// Vận đơn `elsewhere`, gộp về: người bấm huỷ thì kiện huỷ mà hãng không hề được gọi.
#[tokio::test]
async fn gop_ve_huy_khong_goi_hang() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let shop = world.shop(world.tree.a.as_uuid(), "A").await;
        let (_, parcel) = world.packed("boss", &shop, &shop.fake).await;
        world.carrier().set(Mood::Down);
        let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
        ok(app, "boss", "POST", &uri, Some(json!({}))).await;
        world.split(world.tree.a, "north", "spare").await;
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("north", &parcel).await["booking"], "elsewhere");
        world.carrier().set(Mood::Kind);
        app.merge_tenant("north", "acme", world.tree.root).await.unwrap();
        pass(app, Duration::from_mins(20)).await;
        call(app, "boss", "POST", &uri, Some(json!({}))).await;
        let seen = world.seen("boss", &parcel).await;
        assert!(
            seen["status"] != "cancelled" || world.carrier().live() == 0,
            "kiện đã huỷ mà vận đơn còn sống ở hãng: {seen}"
        );
    })
    .await
    .unwrap();
}

/// Như trên, không ai bấm gì ở kiện: gộp về rồi người mua huỷ đơn thì máy tự huỷ kiện, hết vướng, vận đơn còn sống ở hãng.
#[tokio::test]
async fn gop_ve_tu_huy_im_lang() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let shop = world.shop(world.tree.a.as_uuid(), "A").await;
        world.carrier().set(Mood::LostAnswer);
        let (order, parcel) = world.packed("boss", &shop, &shop.fake).await;
        world.split(world.tree.a, "north", "spare").await;
        world.carrier().set(Mood::Kind);
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("north", &parcel).await["booking"], "elsewhere");
        app.merge_tenant("north", "acme", world.tree.root).await.unwrap();
        pass(app, Duration::from_mins(20)).await;
        let uri = format!("/orders/{}/cancel", id(&order));
        ok(app, "boss", "POST", &uri, Some(json!({"reason": "buyer_asked"}))).await;
        pass(app, Duration::from_mins(20)).await;
        let seen = world.seen("boss", &parcel).await;
        assert!(
            world.carrier().live() == 0 || !seen["problem"].is_null(),
            "vận đơn còn sống mà không ai được nhắc: {seen}"
        );
    })
    .await
    .unwrap();
}

/// Đơn huỷ, hãng không chịu huỷ, người tự huỷ ở trang của hãng rồi ghi lại: hết việc thì phải hết vướng.
#[tokio::test]
async fn huy_xong_van_vuong_mai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        let uri = format!("/orders/{}/cancel", id(&order));
        ok(&store, "boss", "POST", &uri, Some(json!({"reason": "buyer_asked"}))).await;
        drain(&store).await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.order_cancelled");
        store.carrier().set(Mood::Kind);
        let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
        ok(&store, "boss", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
        ok(&store, "boss", "POST", &format!("/shipping/parcels/{}/retry", id(&parcel)), None).await;
        pass(&store, Duration::from_days(2)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["problem"]), (&json!("cancelled"), &Value::Null));
    })
    .await
    .unwrap();
}

/// Gộp xong, đổi địa chỉ ở hãng sang của khách nhận, đúng như tài liệu dặn: tin về kiện cũ của khách bị gộp phải tới.
#[tokio::test]
async fn doi_dia_chi_sang_khach_nhan() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let shop = world.shop(world.tree.a.as_uuid(), "A").await;
        world.split(world.tree.a, "north", "spare").await;
        drain(app).await;
        let (_, parcel) = world.packed("north", &shop, &shop.fake).await;
        app.merge_tenant("north", "acme", world.tree.root).await.unwrap();
        drain(app).await;
        app.clock().set(at("2026-12-20T07:00:00Z"));
        let hook = hook_of(app, "boss").await;
        let said =
            news("1", &parcel["tracking_code"], "delivered", "2026-12-20T06:00:00Z", Some(125_000));
        send(app, &hook, world.acme.id(), &said).await;
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("boss", &parcel).await["status"], "delivered");
    })
    .await
    .unwrap();
}

/// Khách tách chép vùng của nút trên, hai bên cùng sửa / một bên sửa tên: gộp về phải được, và vùng của khách nhận giữ nguyên.
async fn zones(test: &TestDatabase, areas: Value) {
    let world = world(test).await;
    let app = &world.app;
    let shop = world.shop(world.tree.a.as_uuid(), "A").await;
    let zone = json!({"org_id": world.tree.root.as_uuid(), "zone": {"name": "Gần", "areas": [{"province_code": "01"}]}});
    let (status, made) = call(app, "boss", "POST", "/shipping/zones", Some(zone)).await;
    assert!(status.is_success(), "{made}");
    let zone = id(&made["data"]);
    let uri = format!("/shipping/services/{}/tariffs", shop.own);
    app.clock().advance(Duration::from_mins(5));
    let body = json!({"rates": [{"zone_id": zone, "fee_minor": 10_000, "min_days": 1, "max_days": 3}, {"fee_minor": 50_000, "min_days": 1, "max_days": 3}]});
    ok(app, "boss", "POST", &uri, Some(body)).await;
    world.split(world.tree.a, "north", "spare").await;
    drain(app).await;
    let before = ok(app, "boss", "GET", &format!("/shipping/zones/{zone}"), None).await;
    let body = json!({"zone": {"name": "Gần nhà", "areas": areas}});
    ok(app, "north", "PUT", &format!("/shipping/zones/{zone}"), Some(body)).await;
    drain(app).await;
    let merged = app.merge_tenant("north", "acme", world.tree.root).await;
    if let Err(error) = &merged {
        panic!("gộp bị chặn: {error}");
    }
    drain(app).await;
    let after = ok(app, "boss", "GET", &format!("/shipping/zones/{zone}"), None).await;
    assert_eq!(before["areas"], after["areas"], "vùng của khách nhận đổi sau khi gộp");
}

#[tokio::test]
async fn vung_doi_ten_roi_gop() {
    TestDatabase::run(async |test| zones(test, json!([{"province_code": "01"}])).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn vung_doi_tinh_roi_gop() {
    TestDatabase::run(async |test| zones(test, json!([{"province_code": "79"}])).await)
        .await
        .unwrap();
}

async fn import(app: &TestApp, who: &str, csv: &str) -> (i64, Vec<String>) {
    let uri = "/api/v1/kernel/imports?importer=shipping.parcel_updates&dry_run=false";
    let made = app.post(uri).token(who).bytes(csv.as_bytes().to_vec()).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    let own = format!("/kernel/imports/{}", id(&made.json()["data"]));
    drain(app).await;
    let (_, view) = call(app, who, "GET", &own, None).await;
    let (_, errors) = call(app, who, "GET", &format!("{own}/errors?limit=100"), None).await;
    let errors = errors["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|error| format!("{} {} {}", error["row"], error["column"], error["code"]));
    (view["data"]["rows_written"].as_i64().unwrap(), errors.collect())
}

/// Gộp hai khách có trùng số đơn: file nêu số của kiện ĐÃ giao thì không được giao kiện của đơn KHÁC cùng số.
#[tokio::test]
async fn nhap_file_trung_so() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let b = world.shop(world.tree.b.as_uuid(), "B").await;
        world.split(world.tree.a, "north", "spare").await;
        drain(app).await;
        let (_, north) = world.packed("north", &a, &a.own).await;
        let (_, south) = world.packed("boss", &b, &b.own).await;
        assert_eq!(north["number"], south["number"]);
        app.merge_tenant("north", "acme", world.tree.root).await.unwrap();
        drain(app).await;
        app.clock().set(at("2026-12-20T07:00:00Z"));
        let uri = format!("/shipping/parcels/{}/status", id(&south));
        ok(app, "boss", "POST", &uri, Some(json!({"status": "delivered"}))).await;
        // Bảng kê của người giao tới sau, có đúng một dòng về kiện vừa giao.
        let csv = format!(
            "parcel,status,at,collected\n{},delivered,2026-12-20T06:30:00Z,125000\n",
            text(&south["number"])
        );
        import(app, "boss", &csv).await;
        let seen = world.seen("boss", &north).await;
        assert_eq!(seen["status"], "waiting", "đơn của người khác bị ghi là đã giao");
    })
    .await
    .unwrap();
}

/// Khách cũ `acme` đã tách ra hai khách `north` (trước) và `south` (sau), mỗi bên một kiện đặt bằng tài khoản cũ; `acme` nay đang ngừng phục vụ.
async fn two_children(test: &TestDatabase, status: &str) -> (World, String, Value, Value, Value) {
    let world = world(test).await;
    let app = &world.app;
    let a = world.shop(world.tree.a.as_uuid(), "A").await;
    let b = world.shop(world.tree.b.as_uuid(), "B").await;
    let old = hook_of(app, "boss").await;
    let (order, pa) = world.packed("boss", &a, &a.fake).await;
    let (_, pb) = world.packed("boss", &b, &b.fake).await;
    world.split(world.tree.a, "north", "spare").await;
    app.clock().advance(Duration::from_hours(1));
    world.split(world.tree.b, "south", "spare2").await;
    drain(app).await;
    app.clock().set(at("2026-12-20T07:00:00Z"));
    // Như lõi làm khi khách đang được tách, gộp hay dời: trạng thái `maintenance` không đặt được qua REST.
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = "UPDATE kernel_tenants SET status = :status WHERE id = :id";
    let sql =
        write.sql(sql).bind("status", status.to_owned()).bind("id", world.acme.id().as_uuid());
    assert_eq!(sql.execute().await.unwrap(), 1);
    write.commit().await.unwrap();
    app.registry().invalidate(world.acme.id());
    (world, old, order, pa, pb)
}

/// Tin ký bằng khoá của `south` không được nói về kiện của `north`.
#[tokio::test]
async fn khoa_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let (world, old, _, pa, _) = two_children(test, "suspended").await;
        let app = &world.app;
        let south = app.tenant("south").await.unwrap().id();
        let said =
            news("1", &pa["tracking_code"], "delivered", "2026-12-20T06:00:00Z", Some(125_000));
        send(app, &old, south, &said).await;
        assert_eq!(
            world.seen("north", &pa).await["status"],
            "waiting",
            "khoá của south ghi được kiện của north"
        );
    })
    .await
    .unwrap();
}

/// Tin thật, ký đúng, trong lúc khách cũ bảo trì: hãng phải được bảo gửi lại (503), không phải là "sai chữ ký".
#[tokio::test]
async fn tin_that_phai_duoc_bao_gui_lai() {
    TestDatabase::run(async |test| {
        let (world, old, _, pa, _) = two_children(test, "maintenance").await;
        let said =
            news("1", &pa["tracking_code"], "delivered", "2026-12-20T06:00:00Z", Some(125_000));
        let (status, answer) = send(&world.app, &old, world.acme.id(), &said).await;
        assert_eq!(status.as_u16(), 503, "{answer}");
    })
    .await
    .unwrap();
}

/// Vận đơn đã đặt bằng tài khoản cũ mà chưa kịp biết mã; tách rồi người ở khách mới muốn gõ mã. Không ai ở đây kiểm được đó là mã của họ, nên không gõ được, tin tới địa chỉ cũ không vào kiện: nó chờ ở khách cũ, và người
/// ghi trạng thái, tiền bằng tay.
#[tokio::test]
async fn go_ma_cua_tai_khoan_cu() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let shop = world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        world.carrier().set(Mood::LostAnswer);
        let (_, parcel) = world.packed("boss", &shop, &shop.fake).await;
        world.split(world.tree.a, "north", "spare").await;
        world.carrier().set(Mood::Kind);
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("north", &parcel).await["booking"], "elsewhere");
        let code = world.carrier().0.lock().unwrap().bookings[&uuid(&id(&parcel))].0.clone();
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let typed = Some(json!({"tracking_code": code}));
        refused(app, "north", "PATCH", &uri, typed, (409, "shipping.parcel_booked")).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", &json!(code), "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        assert_eq!(send(app, &old, world.acme.id(), &said).await.0.as_u16(), 200);
        assert_eq!(world.seen("north", &parcel).await["status"], "waiting");
        let (_, kept) = call(app, "boss", "GET", "/shipping/updates?state=waiting", None).await;
        assert_eq!(kept["data"][0]["collected_minor"], 125_000, "{kept}");
        let step = json!({"status": "delivered", "at": "2026-12-20T08:00:00Z", "collected_minor": 125_000});
        ok(app, "north", "POST", &format!("{uri}/status"), Some(step)).await;
        let north = app.tenant("north").await.unwrap();
        assert_eq!(audit_tenant(app, &north).await, 1);
    })
    .await
    .unwrap();
}

/// Tách, gộp, tách lại nút dưới: kiện đặt bằng cả hai tài khoản nghe đúng tin ở đúng địa chỉ.
#[tokio::test]
async fn tach_gop_tach_lai() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let shop = world.shop(world.tree.a1.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        let (_, one) = world.packed("boss", &shop, &shop.fake).await;
        world.split(world.tree.a, "north", "spare").await;
        drain(app).await;
        let new = hook_of(app, "north").await;
        let (_, two) = world.packed("north", &shop, &shop.fake).await;
        app.merge_tenant("north", "acme", world.tree.root).await.unwrap();
        drain(app).await;
        let last = world.split(world.tree.a1, "again", "spare2").await;
        drain(app).await;
        app.clock().set(at("2026-12-20T07:00:00Z"));
        for (hook, parcel, event) in [(&old, &one, "1"), (&new, &two, "2")] {
            let said = news(
                event,
                &parcel["tracking_code"],
                "delivered",
                "2026-12-20T06:00:00Z",
                Some(125_000),
            );
            let (status, answer) = send(app, hook, world.acme.id(), &said).await;
            assert_eq!(status.as_u16(), 200, "{answer}");
            assert_eq!(world.seen("again", parcel).await["status"], "delivered");
        }
        assert_eq!(audit_tenant(app, &last).await, 2);
    })
    .await
    .unwrap();
}

/// Ghi chú viết thêm sau lượt dọn 90 ngày: không bao giờ được dọn nữa.
#[tokio::test]
async fn ghi_chu_sau_khi_da_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "delivered"})).await;
        pass(&store, Duration::from_days(92)).await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        ok(&store, "boss", "PATCH", &uri, Some(json!({"note": "Chị Ada 0912345678 gọi lại"})))
            .await;
        for _ in 0..10 {
            pass(&store, Duration::from_days(40)).await;
        }
        assert_eq!(store.seen(&parcel).await["note"], Value::Null);
    })
    .await
    .unwrap();
}

/// Tin chờ mã ở khách cũ, vận đơn đã đặt xong nhưng đi sang khách mới: dùng để xem trạng thái (không khẳng định gì ngoài việc không mồ côi).
#[tokio::test]
async fn khong_mo_coi() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        let (_, parcel) = world.packed("boss", &a, &a.fake).await;
        app.clock().set(at("2026-12-20T07:00:00Z"));
        let csv = format!("parcel,status\n{},in_transit\n", text(&parcel["number"]));
        let uri = "/api/v1/kernel/imports?importer=shipping.parcel_updates&dry_run=false";
        app.post(uri).token("boss").bytes(csv.into_bytes()).send().await.unwrap();
        let north = world.split(world.tree.a, "north", "spare").await;
        pass(app, Duration::from_mins(20)).await;
        for (event, status) in [("1", "failed"), ("2", "in_transit"), ("2", "in_transit")] {
            let said = news(event, &parcel["tracking_code"], status, "2026-12-20T06:59:00Z", None);
            send(app, &old, world.acme.id(), &said).await;
        }
        let read = world.acme.db().read_latest();
        // Khách nắm tài khoản nhận tin, đưa nó đi rồi đóng dòng của mình.
        let told = read.find::<Update>().all().await.unwrap();
        assert!(
            told.iter().all(|row| row.state == "applied" && row.parcel_id.is_none()),
            "{told:?}"
        );
        assert_eq!((told.len(), read.find::<Parcel>().count().await.unwrap()), (2, 0));
        assert_eq!(audit_tenant(app, &north).await, 1);
    })
    .await
    .unwrap();
}

/// Địa chỉ nhận tin là của cả khách thuê: người chỉ quản lý một nhánh không được thấy.
#[tokio::test]
async fn nhanh_xem_dia_chi_nhan_tin() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::access::{Grant, Scope};
        let world = world(test).await;
        let app = &world.app;
        let grant = |name: &str| (name.to_owned(), Grant::new(world.tree.a, Scope::Subtree));
        let grants: Vec<_> = everything().into_iter().map(grant).collect();
        let branch =
            Principal::with_grants(Uuid::from_u128(0x10), grants).in_tenant(world.acme.id());
        app.users().set("branch", branch);
        let uri = format!("/shipping/carriers?org_id={}", world.tree.a.as_uuid());
        let (status, page) = call(app, "branch", "GET", &uri, None).await;
        assert!(status.is_success(), "{page}");
        assert_eq!(page["data"][0]["webhook_url"], Value::Null, "{page}");
    })
    .await
    .unwrap();
}

/// Đơn người mua đã chọn giao qua hãng, cách giao ở nút trên; tách rồi mới lập kiện.
#[tokio::test]
async fn lap_kien_sau_khi_tach() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let body = service_body(world.tree.root.as_uuid(), "Hãng ở gốc", "carrier");
        let above = id(&ok(app, "boss", "POST", "/shipping/services", Some(body)).await);
        ok(app, "boss", "POST", &format!("/shipping/services/{above}/tariffs"), Some(flat(25_000)))
            .await;
        let key = Uuid::now_v7().to_string();
        let order = order_at(app, "boss", &key, a.org, &above, &[(&a.pan, 1)]).await;
        world.split(world.tree.a, "north", "spare").await;
        drain(app).await;
        let body = json!({"order_id": order["id"]});
        let gone = (409, "shipping.service_gone");
        refused(app, "north", "POST", "/shipping/parcels", Some(body), gone).await;
        let body = json!({"order_id": order["id"], "service_id": a.fake});
        let parcel = ok(app, "north", "POST", "/shipping/parcels", Some(body)).await;
        assert_eq!((&parcel["kind"], &parcel["booking"]), (&json!("carrier"), &json!("booked")));
    })
    .await
    .unwrap();
}
