//! Phản ví dụ của lượt kiểm độc lập thứ hai: cách ly khách, khách tạm nghỉ hay chỉ đọc, quyền của agent.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::{MemoryStorage, tool};

use self::outside::Storage;
use super::*;
use crate::entity::Update;

#[cfg(test)]
mod outside {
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

struct Shop {
    org: Uuid,
    fake: String,
    pan: String,
}

async fn world(test: &TestDatabase) -> World {
    let app = builder(test)
        .tenant("acme")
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
        let body = service_body(org, "Qua hãng", "carrier");
        let fake = id(&ok(app, "boss", "POST", "/shipping/services", Some(body)).await);
        let uri = format!("/shipping/services/{fake}/tariffs");
        ok(app, "boss", "POST", &uri, Some(flat(25_000))).await;
        Shop { org, fake, pan }
    }

    async fn packed(&self, who: &str, shop: &Shop) -> (Value, Value) {
        let key = Uuid::now_v7().to_string();
        let order = order_at(&self.app, who, &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
        let body = json!({"order_id": order["id"]});
        let parcel = ok(&self.app, who, "POST", "/shipping/parcels", Some(body)).await;
        (order, parcel)
    }

    async fn seen(&self, who: &str, parcel: &Value) -> Value {
        ok(&self.app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
    }
}

/// Agent có `shipping.write` và `shipping.cash.write`: ghi tiền thu hộ phải chờ người duyệt, kể cả khi số tiền đi kèm bước "đã giao". Qua MCP.
#[tokio::test]
async fn agent_ghi_tien_kem_buoc_giao_mcp() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let robot = Principal::new(Uuid::from_u128(0xa1), ALL.map(str::to_owned))
            .via_api_key(Uuid::from_u128(0xa2))
            .with_actor_kind(ActorKind::Agent);
        store.users().set("robot", robot);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "in_transit"})).await;
        let cash = id(&store.cash_of(&parcel).await);
        let client = store.mcp("robot").await.unwrap();
        // Đường chính thức bị chặn đúng.
        let args = json!({"id": cash, "cash": {"collected_minor": 125_000}});
        let answer = client.call_tool(tool("shipping.record_collection", args)).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["code"], "approval_required");
        let args =
            json!({"id": parcel["id"], "step": {"status": "delivered", "collected_minor": 125_000}});
        let answer = client.call_tool(tool("shipping.record_parcel_status", args)).await.unwrap();
        let shown = format!("{:?}", answer.structured_content);
        client.cancel().await.unwrap();
        let paid = minor(&store.order_seen(&order).await["amounts"], "paid_minor");
        assert_eq!(paid, 0, "agent tự ghi tiền vào đơn, không ai duyệt: {shown}");
    })
    .await
    .unwrap();
}

/// Như trên, qua REST.
#[tokio::test]
async fn agent_ghi_tien_kem_buoc_giao_rest() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let robot = Principal::new(Uuid::from_u128(0xa1), ALL.map(str::to_owned))
            .via_api_key(Uuid::from_u128(0xa2))
            .with_actor_kind(ActorKind::Agent);
        store.users().set("robot", robot);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "in_transit"})).await;
        let cash = id(&store.cash_of(&parcel).await);
        let send = async |uri: String, body: Value| {
            let answer = store
                .post(&format!("/api/v1{uri}"))
                .token("robot")
                .header("Idempotency-Key", &Uuid::now_v7().to_string())
                .json(body)
                .send()
                .await
                .unwrap();
            answer.status_code().as_u16()
        };
        let uri = format!("/shipping/collections/{cash}/record");
        assert_eq!(send(uri, json!({"collected_minor": 125_000})).await, 202);
        let uri = format!("/shipping/parcels/{}/status", id(&parcel));
        let status = send(uri, json!({"status": "delivered", "collected_minor": 125_000})).await;
        let paid = minor(&store.order_seen(&order).await["amounts"], "paid_minor");
        assert_eq!((status, paid), (403, 0), "agent tự ghi tiền vào đơn, không ai duyệt");
    })
    .await
    .unwrap();
}

/// Khách của địa chỉ đang tạm nghỉ: hãng được bảo là không nhận, và không có gì được ghi.
#[tokio::test]
async fn khach_tam_nghi_bao_gui_lai() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        let (_, parcel) = world.packed("boss", &a).await;
        drain(app).await;
        super::shop::turn(app, &world.acme, "suspended").await;
        let said = news("1", &parcel["tracking_code"], "picked_up", "2026-12-20T03:00:00Z", None);
        let (status, answer) = send(app, &old, world.acme.id(), &said).await;
        assert_eq!(status.as_u16(), 403, "{answer}");
        assert_eq!(world.acme.db().read_latest().find::<Update>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc (người vận hành đặt): không tin nào được ghi, và hãng nhận 403 để gửi lại sau.
#[tokio::test]
async fn khach_chi_doc() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        let (_, parcel) = world.packed("boss", &a).await;
        drain(app).await;
        app.set_read_only("acme", true).await.unwrap();
        app.clock().set(at("2026-12-20T07:00:00Z"));
        let uri = format!("/shipping/parcels/{}/status", id(&parcel));
        let step = json!({"status": "in_transit"});
        refused(app, "boss", "POST", &uri, Some(step), (403, "tenant_read_only")).await;
        let said =
            news("1", &parcel["tracking_code"], "delivered", "2026-12-20T06:00:00Z", Some(125_000));
        let (status, answer) = send(app, &old, world.acme.id(), &said).await;
        assert_eq!(
            (status.as_u16(), &world.seen("boss", &parcel).await["status"]),
            (403, &json!("waiting")),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// Hai nhánh, quyền theo nút: người của B không đóng được kiện, không nhập, không xuất, không thấy tin của A; thông báo về kiện của A chỉ tới người giữ quyền ở A.
#[tokio::test]
async fn nhanh_kia_qua_file_va_thong_bao() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::access::{Grant, Scope};
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let (_, parcel) = world.packed("boss", &a).await;
        let grant = |name: &str| (name.to_owned(), Grant::new(world.tree.b, Scope::Subtree));
        let grants: Vec<_> = everything().into_iter().map(grant).collect();
        let south =
            Principal::with_grants(Uuid::from_u128(0x20), grants).in_tenant(world.acme.id());
        app.users().set("south", south);
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let gone = (404, "shipping.parcel_not_found");
        refused(app, "south", "POST", &format!("{uri}/close"), Some(json!({"note": "x"})), gone)
            .await;
        app.clock().set(at("2026-12-20T07:00:00Z"));
        for name in
            [&parcel["tracking_code"], &parcel["number"], &parcel["order_number"], &parcel["id"]]
        {
            let csv = format!("parcel,status\n{},in_transit\n", text(name));
            let uri = "/api/v1/kernel/imports?importer=shipping.parcel_updates&dry_run=false";
            app.post(uri).token("south").bytes(csv.into_bytes()).send().await.unwrap();
        }
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("boss", &parcel).await["status"], "waiting");
        for uri in
            ["/shipping/parcels", "/shipping/updates", "/shipping/collections", "/kernel/figures"]
        {
            let (_, page) = call(app, "south", "GET", uri, None).await;
            assert!(!page.to_string().contains(&id(&parcel)), "{page}");
        }
    })
    .await
    .unwrap();
}

/// Đường thứ ba: agent nhập file có cột `collected`.
#[tokio::test]
async fn agent_ghi_tien_bang_file() {
    TestDatabase::run(async |test| {
        let app = people(builder(test))
            .publish_users()
            .provide::<dyn Storage>(std::sync::Arc::new(MemoryStorage::new()))
            .build()
            .await
            .unwrap();
        let store = stock_up(app).await;
        let robot = Principal::new(Uuid::from_u128(0xa1), ALL.map(str::to_owned))
            .via_api_key(Uuid::from_u128(0xa2))
            .with_actor_kind(ActorKind::Agent);
        store.users().set("robot", robot);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "in_transit"})).await;
        store.app.clock().advance(Duration::from_mins(5));
        let csv =
            format!("parcel,status,collected\n{},delivered,125000\n", text(&parcel["number"]));
        let uri = "/api/v1/kernel/imports?importer=shipping.parcel_updates&dry_run=false";
        let answer = store
            .post(uri)
            .token("robot")
            .header("Idempotency-Key", &Uuid::now_v7().to_string())
            .bytes(csv.into_bytes())
            .send()
            .await
            .unwrap();
        drain(&store).await;
        let paid = minor(&store.order_seen(&order).await["amounts"], "paid_minor");
        let run = answer.json()["data"]["id"].as_str().unwrap_or("-").to_owned();
        let (_, wrong) =
            call(&store, "robot", "GET", &format!("/kernel/imports/{run}/errors"), None).await;
        assert!(wrong.to_string().contains("cash_needs_person"), "{wrong}");
        assert_eq!(paid, 0, "agent ghi tiền bằng file: {} {}", answer.status_code(), answer.text());
    })
    .await
    .unwrap();
}
