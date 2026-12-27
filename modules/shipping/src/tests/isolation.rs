//! Cách ly: khách thuê này không chạm được kiện của khách thuê kia, nhánh này không chạm được kiện của nhánh kia. Câu trả lời luôn như thể nó không tồn tại.

use autoxide_kernel::access::Scope;
use autoxide_testkit::{branch_leak_check, cursor_leak_check, leak_check, tool};

use super::*;

/// Dấu của dữ liệu không được lộ: không thể trùng ngẫu nhiên với một UUID.
const SECRET: &str = "BIMATCUAA";

/// Mọi thứ của module mang [`SECRET`], do `who` lập ở nút `org`. ID theo tên tham số đường dẫn.
struct Seeded {
    service: String,
    tariff: String,
    zone: String,
    parcel: String,
    order: String,
    cash: String,
}

async fn seed(app: &TestApp, who: &str, org: Uuid) -> Seeded {
    let sender = json!({"sender": {"name": SECRET, "phone": "0900000009", "province_code": "01", "commune_code": "00004", "line": SECRET}});
    ok(app, who, "PUT", &format!("/shipping/senders/{org}"), Some(sender)).await;
    let service = json!({"org_id": org, "service": {"kind": "carrier", "carrier": "fake", "name": SECRET, "description": SECRET}});
    let service = id(&ok(app, who, "POST", "/shipping/services", Some(service)).await);
    let mut zone = String::new();
    // Hai cái mỗi thứ, để danh sách nào cũng có con trỏ trang.
    for _ in 0..2 {
        let body =
            json!({"org_id": org, "zone": {"name": SECRET, "areas": [{"province_code": "01"}]}});
        zone = id(&ok(app, who, "POST", "/shipping/zones", Some(body)).await);
    }
    let other = service_body(org, SECRET, "own");
    ok(app, who, "POST", "/shipping/services", Some(other)).await;
    let mut tariff = String::new();
    for start in ["2027-01-01T00:00:00Z", "2027-02-01T00:00:00Z"] {
        let body = json!({"starts_at": start, "note": SECRET, "rates": [{"fee_minor": 5_000, "min_days": 1, "max_days": 3, "zone_id": zone}]});
        let uri = format!("/shipping/services/{service}/tariffs");
        tariff = id(&ok(app, who, "POST", &uri, Some(body)).await);
    }
    ok(app, who, "POST", &format!("/shipping/services/{service}/tariffs"), Some(flat(9_000))).await;
    let product = json!({"kind": "physical", "org_id": org, "translations": [{"locale": "vi", "name": SECRET}],
        "variants": [{"sku": SECRET, "price": {"amount_minor": 100_000}}]});
    let made = ok(app, who, "POST", "/catalog/products", Some(product)).await;
    ok(app, who, "POST", &format!("/catalog/products/{}/put-on-sale", id(&made)), None).await;
    let variant = id(&made["variants"][0]);
    let house = json!({"code": "KX", "name": SECRET, "org_id": org});
    let house = id(&ok(app, who, "POST", "/inventory/warehouses", Some(house)).await);
    let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": variant, "quantity": 9}]});
    ok(app, who, "POST", "/inventory/movements", Some(body)).await;
    let (mut parcel, mut order) = (String::new(), String::new());
    for key in ["1", "2"] {
        let sold = order_at(app, who, key, org, &service, &[(&variant, 1)]).await;
        order = id(&sold);
        let body =
            json!({"order_id": order, "note": SECRET, "tracking_code": format!("{SECRET}{key}")});
        parcel = id(&ok(app, who, "POST", "/shipping/parcels", Some(body)).await);
        let step = json!({"status": "failed", "reason": "other", "note": SECRET});
        ok(app, who, "POST", &format!("/shipping/parcels/{parcel}/status"), Some(step)).await;
    }
    let hook = hook_of(app, who).await;
    for turn in ["1", "2"] {
        let news = json!([{"id": format!("{SECRET}{turn}"), "code": format!("{SECRET}LA"), "status": "failed", "at": "2026-12-20T02:00:00Z", "place": SECRET}]);
        let tenant = app.tenant_of(who).await;
        assert_eq!(send(app, &hook, tenant, &news).await.0.as_u16(), 200);
    }
    let (_, page) =
        call(app, who, "GET", &format!("/shipping/collections?parcel_id={parcel}"), None).await;
    let cash = id(&page["data"][0]);
    Seeded { service, tariff, zone, parcel, order, cash }
}

/// Khách thuê mà token `who` đăng nhập vào.
trait TenantOf {
    async fn tenant_of(&self, who: &str) -> TenantId;
}

impl TenantOf for TestApp {
    async fn tenant_of(&self, who: &str) -> TenantId {
        match who.strip_prefix("admin-") {
            Some(slug) => self.tenant(slug).await.unwrap().id(),
            None => self.default_tenant().id(),
        }
    }
}

/// Mọi lệnh trên đồ của người khác đều là "không có", bằng REST lẫn MCP; danh sách, tìm kiếm, thống kê không có dấu nào.
async fn untouchable(app: &TestApp, who: &str, them: &Seeded, org: Uuid) {
    let Seeded { service, tariff, zone, parcel, order, cash } = them;
    let service_change =
        json!({"service": {"kind": "carrier", "carrier": "fake", "name": "Chiếm"}});
    let zone_change = json!({"zone": {"name": "Chiếm", "areas": [{"province_code": "01"}]}});
    let delivered = json!({"status": "delivered", "collected_minor": 1});
    let commands = [
        ("GET", format!("/shipping/services/{service}"), None),
        ("PUT", format!("/shipping/services/{service}"), Some(service_change.clone())),
        ("DELETE", format!("/shipping/services/{service}"), None),
        ("GET", format!("/shipping/services/{service}/tariffs"), None),
        ("POST", format!("/shipping/services/{service}/tariffs"), Some(flat(1))),
        ("DELETE", format!("/shipping/services/{service}/tariffs/{tariff}"), None),
        (
            "PUT",
            format!("/shipping/services/{service}/units/{org}"),
            Some(json!({"active": false})),
        ),
        ("GET", format!("/shipping/zones/{zone}"), None),
        ("PUT", format!("/shipping/zones/{zone}"), Some(zone_change.clone())),
        ("DELETE", format!("/shipping/zones/{zone}"), None),
        ("POST", "/shipping/parcels".to_owned(), Some(json!({"order_id": order}))),
        ("GET", format!("/shipping/parcels/{parcel}"), None),
        ("PATCH", format!("/shipping/parcels/{parcel}"), Some(json!({"note": "x"}))),
        ("GET", format!("/shipping/parcels/{parcel}/history"), None),
        ("GET", format!("/shipping/parcels/{parcel}/label"), None),
        ("POST", format!("/shipping/parcels/{parcel}/status"), Some(delivered.clone())),
        ("POST", format!("/shipping/parcels/{parcel}/cancel"), Some(json!({}))),
        ("POST", format!("/shipping/parcels/{parcel}/book"), None),
        ("POST", format!("/shipping/parcels/{parcel}/retry"), None),
        ("GET", format!("/shipping/collections/{cash}"), None),
        (
            "POST",
            format!("/shipping/collections/{cash}/record"),
            Some(json!({"collected_minor": 1})),
        ),
        ("POST", format!("/shipping/collections/{cash}/check"), Some(json!({"note": "x"}))),
    ];
    for (verb, uri, body) in commands {
        let (status, answer) = call(app, who, verb, &uri, body).await;
        assert_eq!(status.as_u16(), 404, "{verb} {uri}: {answer}");
        assert!(!answer.to_string().contains(SECRET), "{answer}");
    }
    for uri in [
        "/shipping/services".to_owned(),
        "/shipping/zones".to_owned(),
        "/shipping/parcels".to_owned(),
        format!("/shipping/parcels?code={SECRET}1"),
        "/shipping/collections".to_owned(),
        "/shipping/updates".to_owned(),
        format!("/kernel/find?q={SECRET}1"),
    ] {
        let (status, page) = call(app, who, "GET", &uri, None).await;
        assert!(status.is_success(), "{uri}: {page}");
        assert!(!page.to_string().contains(SECRET), "{uri}: {page}");
    }
    let stats = ok(app, who, "GET", "/shipping/stats", None).await;
    assert_eq!((minor(&stats, "failed_attempts"), &stats["by_status"]), (0, &json!([])));
    let client = app.mcp(who).await.unwrap();
    for (name, args) in [
        ("get_service", json!({"id": service})),
        (
            "update_service",
            json!({"id": service, "version": "*", "service": service_change["service"]}),
        ),
        ("delete_service", json!({"id": service, "version": "*"})),
        ("list_tariffs", json!({"id": service})),
        ("create_tariff", json!({"id": service, "tariff": flat(1)})),
        ("delete_tariff", json!({"id": service, "tariff_id": tariff})),
        ("get_zone", json!({"id": zone})),
        ("update_zone", json!({"id": zone, "version": "*", "zone": zone_change["zone"]})),
        ("delete_zone", json!({"id": zone, "version": "*"})),
        ("create_parcel", json!({"order_id": order})),
        ("get_parcel", json!({"id": parcel})),
        ("update_parcel", json!({"id": parcel, "version": "*", "change": {"note": "x"}})),
        ("list_parcel_history", json!({"id": parcel})),
        ("record_parcel_status", json!({"id": parcel, "step": delivered})),
        ("cancel_parcel", json!({"id": parcel})),
        ("book_parcel", json!({"id": parcel})),
        ("retry_parcel", json!({"id": parcel})),
        ("get_collection", json!({"id": cash})),
        ("record_collection", json!({"id": cash, "cash": {"collected_minor": 1}})),
        ("check_collection", json!({"id": cash, "version": "*", "check": {"note": "x"}})),
    ] {
        let answer = client.call_tool(tool(&format!("shipping.{name}"), args)).await.unwrap();
        let shown = serde_json::to_string(&answer).unwrap();
        assert_eq!(answer.is_error, Some(true), "{name}: {shown}");
        assert!(shown.contains("_not_found") && !shown.contains(SECRET), "{name}: {shown}");
    }
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn khach_thue_nay_khong_cham_duoc_kien_cua_khach_thue_kia() {
    TestDatabase::run(async |test| {
        let all = everything();
        let app = builder(test)
            .tenant("a")
            .tenant("c")
            .tenant_dedicated("b")
            .user_in("a", "admin-a", 1, &all)
            .user_in("b", "admin-b", 1, &all)
            .user_in("c", "admin-c", 1, &all)
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let a = app.tenant("a").await.unwrap();
        let org = root_of(a.id()).as_uuid();
        let them = seed(&app, "admin-a", org).await;
        for other in ["admin-b", "admin-c"] {
            let sets = [
                vec![("id", them.parcel.clone()), ("org_id", org.to_string()), ("order_id", them.order.clone()), ("tariff_id", them.tariff.clone())],
                vec![("id", them.service.clone()), ("org_id", org.to_string()), ("tariff_id", them.tariff.clone())],
                vec![("id", them.zone.clone())],
                vec![("id", them.cash.clone())],
            ];
            for ids in &sets {
                assert_eq!(leak_check(&app, other, SECRET, ids).await.unwrap(), Vec::<String>::new());
            }
            for ids in &sets[..2] {
                let (leaks, tried) = cursor_leak_check(&app, "admin-a", other, SECRET, ids).await.unwrap();
                assert_eq!((leaks, tried > 0), (Vec::<String>::new(), true));
            }
            let own = root_of(app.tenant(&other[6..]).await.unwrap().id()).as_uuid();
            untouchable(&app, other, &them, own).await;
        }
        // Địa chỉ nhận tin của mỗi khách một khác; tin ký bằng khoá khách này gửi tới địa chỉ khách kia bị từ chối, và mã của A nêu ở địa chỉ C không đụng tới A.
        let (mine, theirs) = (hook_of(&app, "admin-a").await, hook_of(&app, "admin-c").await);
        assert_ne!(mine, theirs);
        let news = json!([{"id": "c1", "code": format!("{SECRET}2"), "status": "delivered", "at": "2026-12-20T03:00:00Z", "collected": 109_000}]);
        let c = app.tenant("c").await.unwrap().id();
        assert_eq!(send(&app, &mine, c, &news).await.0.as_u16(), 403);
        assert_eq!(send(&app, &theirs, c, &news).await.0.as_u16(), 200);
        let seen = ok(&app, "admin-a", "GET", &format!("/shipping/parcels/{}", them.parcel), None).await;
        assert_eq!(seen["status"], "failed");
        assert_eq!(audit_tenant(&app, &a).await, 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhanh_nay_khong_cham_duoc_kien_cua_nhanh_kia() {
    TestDatabase::run(async |test| {
        let store = stock_up(people(builder(test)).build().await.unwrap()).await;
        let tree = Tree::plant(&store.default_tenant()).await;
        let branch = |org: OrgId, user: u128| {
            let grant = |name: &str| {
                (name.to_owned(), autoxide_kernel::access::Grant::new(org, Scope::Subtree))
            };
            let grants: Vec<_> = everything().into_iter().map(grant).collect();
            autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(user), grants)
        };
        store.users().set("north", branch(tree.a, 0x10));
        store.users().set("south", branch(tree.b, 0x20));
        let (a, b) = (tree.a.as_uuid(), tree.b.as_uuid());
        // Địa chỉ nhận tin là của cả khách thuê: chỉ người ở gốc xem được, nên nhánh dựng dữ liệu mà không có tin của hãng.
        let them = seed_branch(&store, a).await;
        let ids = [
            ("id", them.parcel.clone()),
            ("org_id", a.to_string()),
            ("order_id", them.order.clone()),
        ];
        assert_eq!(
            branch_leak_check(&store, "south", SECRET, &ids).await.unwrap(),
            Vec::<String>::new()
        );
        untouchable(&store, "south", &them, b).await;
        for (method, body) in [("GET", None), ("PUT", Some(json!({"sender": null})))] {
            let uri = format!("/shipping/senders/{a}");
            let (status, answer) = call(&store, "south", method, &uri, body).await;
            assert!([403, 404].contains(&status.as_u16()), "{answer}");
        }
        for body in [service_body(a, "x", "own"), service_body(root(&store).as_uuid(), "x", "own")]
        {
            refused(
                &store,
                "south",
                "POST",
                "/shipping/services",
                Some(body),
                (403, "org_out_of_scope"),
            )
            .await;
        }
        let uri = format!("/shipping/services/{}/units/{a}", store.own);
        refused(
            &store,
            "south",
            "PUT",
            &uri,
            Some(json!({"active": false})),
            (403, "org_out_of_scope"),
        )
        .await;
        // Cách giao của gốc: nhánh bật tắt cho mình được, sửa thì không.
        let uri = format!("/shipping/services/{}/units/{b}", store.own);
        ok(&store, "south", "PUT", &uri, Some(json!({"active": false}))).await;
        let (status, answer) =
            call(&store, "south", "DELETE", &format!("/shipping/services/{}", store.own), None)
                .await;
        assert!([403, 404].contains(&status.as_u16()), "{answer}");
        assert_eq!(audit(&store).await, 2);
    })
    .await
    .unwrap();
}

/// Như [`seed`], do người ở gốc dựng cho nhánh.
async fn seed_branch(store: &Store, org: Uuid) -> Seeded {
    seed(store, "boss", org).await
}
