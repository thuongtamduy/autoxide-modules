//! Phản ví dụ của lượt kiểm độc lập thứ tư: mã vận đơn gõ tay, tin chờ qua tách gộp, hai lệnh đặt chồng nhau.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundRequest, InboundWebhook};
use autoxide_kernel::module::{Manifest, Module, StartContext};

use self::outside::SqlQueries as _;
use super::carrier::{FakeCarrier, Mood};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, CarrierUpdate,
    MessageCheck, QuoteRequest,
};
use crate::entity::Parcel;

#[cfg(test)]
mod outside {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
}

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

fn news(id: &str, code: &str, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

// ---------- một khách ----------

async fn typed(store: &Store, pan: &str, code: &str) -> (Value, Value) {
    let order = store.order(&store.fake, pan).await;
    let body = json!({"order_id": order["id"], "tracking_code": code});
    let parcel = ok(store, "boss", "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

async fn paid(store: &Store, order: &Value) -> i64 {
    minor(&store.order_seen(order).await["amounts"], "paid_minor")
}

/// Câu trả lời đặt mất, rồi nơi gửi bị bỏ nên kiện `refused` mà vẫn nhớ đã hỏi. `patch`: người sửa kiện. Huỷ kiện thì vận đơn phải được huỷ.
async fn sua_roi_huy(test: &TestDatabase, patches: &[Value]) {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    store.carrier().set(Mood::LostAnswer);
    let (_, parcel) = store.packed(&store.fake, &pan).await;
    store.carrier().set(Mood::Kind);
    let sender = format!("/shipping/senders/{}", root(&store).as_uuid());
    ok(&store, "boss", "PUT", &sender, Some(json!({"sender": null}))).await;
    pass(&store, Duration::from_mins(20)).await;
    assert_eq!(store.seen(&parcel).await["booking"], "refused");
    let uri = format!("/shipping/parcels/{}", id(&parcel));
    for patch in patches {
        // Hãng đã được nhờ mà chưa trả lời: gõ mã khác vào thì bị từ chối, để không quên vận đơn đó.
        if patch["tracking_code"].as_str().is_some_and(|code| !code.is_empty()) {
            let expected = (409, "shipping.parcel_booked");
            refused(&store, "boss", "PATCH", &uri, Some(patch.clone()), expected).await;
        } else {
            ok(&store, "boss", "PATCH", &uri, Some(patch.clone())).await;
        }
    }
    ok(&store, "boss", "POST", &format!("{uri}/cancel"), Some(json!({}))).await;
    pass(&store, Duration::from_mins(20)).await;
    let seen = store.seen(&parcel).await;
    assert_eq!(
        (store.carrier().live(), &seen["status"]),
        (0, &json!("cancelled")),
        "vận đơn còn sống ở hãng, hãng được nhờ huỷ {} lần, vướng {}",
        store.carrier().calls("cancel"),
        seen["problem"]
    );
}

#[tokio::test]
async fn doi_chung_sua_can_nang() {
    TestDatabase::run(async |test| sua_roi_huy(test, &[json!({"weight_grams": 700})]).await)
        .await
        .unwrap();
}

/// Kiện CHƯA có mã; form gửi lại ô mã trống.
#[tokio::test]
async fn ma_trong_quen_van_don() {
    TestDatabase::run(async |test| {
        sua_roi_huy(test, &[json!({"weight_grams": 700, "tracking_code": ""})]).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn go_nham_roi_xoa_quen_van_don() {
    TestDatabase::run(async |test| {
        sua_roi_huy(test, &[json!({"tracking_code": "NHAM"}), json!({"tracking_code": ""})]).await;
    })
    .await
    .unwrap();
}

/// Mã X1 là của đơn 1; người gõ nhầm nó vào kiện 2 (lập sau), huỷ kiện 2, gõ X1 vào kiện 1. Hãng giao, rồi báo tiền ở tin sau.
#[tokio::test]
async fn tien_vao_kien_da_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (first, one) = typed(&store, &pan, "SAI1").await;
        let (second, two) = typed(&store, &pan, "X1").await;
        let gone = json!({"cancelled_at_carrier": true});
        ok(&store, "boss", "POST", &format!("/shipping/parcels/{}/cancel", id(&two)), Some(gone))
            .await;
        let fix = json!({"tracking_code": "X1"});
        ok(&store, "boss", "PATCH", &format!("/shipping/parcels/{}", id(&one)), Some(fix)).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(news("1", "X1", "delivered", "2026-12-20T08:00:00Z", None)).await;
        drain(&store).await;
        assert_eq!(store.seen(&one).await["status"], "delivered");
        store.tells(news("2", "X1", "", "2026-12-20T08:30:00Z", Some(125_000))).await;
        drain(&store).await;
        let sums = (paid(&store, &first).await, paid(&store, &second).await);
        assert_eq!(sums, (125_000, 0), "tiền kiện 2: {}", store.cash_of(&two).await);
    })
    .await
    .unwrap();
}

/// Hãng báo hàng đã về (chưa ai xem), rồi báo đã thu đủ tiền: có dấu lệch không.
#[tokio::test]
async fn tien_kien_da_ve_chua_dong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let code = text(&parcel["tracking_code"]);
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(news("1", &code, "returned", "2026-12-20T08:00:00Z", None)).await;
        store.tells(news("2", &code, "", "2026-12-20T08:30:00Z", Some(125_000))).await;
        drain(&store).await;
        let cash = store.cash_of(&parcel).await;
        assert_eq!(cash["odd"], true, "{cash}");
    })
    .await
    .unwrap();
}

/// Hãng báo đã lấy hàng mà đơn không cho đi (còn nợ): kiện vướng. Người sửa mã vận đơn; rồi đơn hết nợ: lượt đầu ngày phải đưa đơn theo kịp.
async fn vuong_o_don(test: &TestDatabase, patch: bool) {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    let (order, parcel) = store.unpaid_again(&store.fake, &pan).await;
    let code = text(&parcel["tracking_code"]);
    // Coi như mã này do người gõ.
    let write = store.default_tenant().db().begin_write().await.unwrap();
    let update = write.update::<Parcel>().set(Parcel::CODE_GIVEN, false);
    update.filter(Parcel::ID.eq(uuid(&id(&parcel)))).exec().await.unwrap();
    write.commit().await.unwrap();
    store.app.clock().set(at("2026-12-20T09:00:00Z"));
    store.tells(news("1", &code, "in_transit", "2026-12-20T08:00:00Z", None)).await;
    drain(&store).await;
    let before = store.seen(&parcel).await;
    assert!(!before["problem"].is_null(), "{before}");
    if patch {
        let fix = json!({"tracking_code": "DUNG1"});
        ok(&store, "boss", "PATCH", &format!("/shipping/parcels/{}", id(&parcel)), Some(fix)).await;
    }
    let after = store.seen(&parcel).await;
    let sum = minor(&store.order_seen(&order).await["amounts"], "due_minor");
    let pay = json!({"key": "lai", "method": "bank_transfer", "amount_minor": sum, "reference": "GD-LAI"});
    ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
    for _ in 0..2 {
        pass(&store, Duration::from_days(1)).await;
    }
    let sold = store.order_seen(&order).await;
    assert_eq!(
        sold["status"], "shipped",
        "kiện {}, vướng trước {} sau {}",
        before["status"], before["problem"], after["problem"]
    );
}

#[tokio::test]
async fn doi_chung_vuong_o_don() {
    TestDatabase::run(async |test| vuong_o_don(test, false).await).await.unwrap();
}

#[tokio::test]
async fn sua_ma_xoa_dau_vuong_o_don() {
    TestDatabase::run(async |test| vuong_o_don(test, true).await).await.unwrap();
}

/// Bộ nối đã gỡ: kiện đang nhờ đặt, đang nhờ huỷ, đã huỷ mà còn nhờ huỷ. Job dừng, và không kiện nào còn chờ mãi.
#[tokio::test]
async fn hang_da_go() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::Down);
        let mut all = Vec::new();
        for _ in 0..3 {
            all.push(store.packed(&store.fake, &pan).await.1);
        }
        let cancel = |parcel: &Value| format!("/shipping/parcels/{}/cancel", id(parcel));
        ok(&store, "boss", "POST", &cancel(&all[1]), Some(json!({}))).await;
        store.carrier().set(Mood::Kind);
        ok(&store, "boss", "POST", &cancel(&all[2]), Some(json!({}))).await;
        let write = store.default_tenant().db().begin_write().await.unwrap();
        let update = write.update::<Parcel>().set(Parcel::CARRIER, Some("gone".to_owned()));
        update.filter(Parcel::STATUS.ne("x".to_owned())).exec().await.unwrap();
        write.commit().await.unwrap();
        pass(&store, Duration::from_mins(20)).await;
        for parcel in &all {
            let seen = store.seen(parcel).await;
            assert!(
                !["to_book", "to_cancel"].contains(&seen["booking"].as_str().unwrap()),
                "{seen}"
            );
            assert!(!seen["problem"].is_null(), "{seen}");
        }
    })
    .await
    .unwrap();
}

// ---------- hãng theo mã ----------

const RUNNING: &str = "fake.in_progress";
const SILENT: &str = "fake.silent";

/// Hãng huỷ theo mã vận đơn (như mọi hãng thật), trả lời chậm vài mili giây, và nói "đang xử lý" khi cùng một kiện được hỏi hai lần chồng nhau.
struct ByCode {
    inner: Arc<FakeCarrier>,
    jitter: AtomicU64,
    overlap: Mutex<bool>,
    asked: Mutex<std::collections::BTreeMap<Uuid, usize>>,
    clashes: AtomicUsize,
}

#[autoxide_kernel::async_trait]
impl Carrier for ByCode {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn title(&self) -> &'static str {
        "Hãng Theo Mã"
    }
    async fn ready(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error> {
        self.inner.ready(tenant, org).await
    }
    async fn quote(
        &self,
        tenant: &TenantContext,
        parcel: QuoteRequest<'_>,
    ) -> Result<Option<CarrierQuote>, Error> {
        self.inner.quote(tenant, parcel).await
    }
    async fn book(
        &self,
        tenant: &TenantContext,
        parcel: BookRequest<'_>,
    ) -> Result<CarrierBooking, Error> {
        let jitter = self.jitter.load(Ordering::SeqCst);
        if jitter > 0 {
            let wait = u64::from(parcel.parcel_id.as_bytes()[15]) % jitter;
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
        }
        let overlap = *self.overlap.lock().unwrap();
        if overlap {
            let turn = {
                let mut asked = self.asked.lock().unwrap();
                let count = asked.entry(parcel.parcel_id).or_default();
                *count += 1;
                *count
            };
            if turn > 1 {
                self.clashes.fetch_add(1, Ordering::SeqCst);
                return Err(Error::conflict(RUNNING, "The same request is running."));
            }
            // Lệnh đầu: hãng nhận và làm, nhưng câu trả lời mất.
            self.inner.book(tenant, parcel).await?;
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            return Err(Error::unavailable(SILENT, "No answer."));
        }
        self.inner.book(tenant, parcel).await
    }
    async fn find(
        &self,
        tenant: &TenantContext,
        booking: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        self.inner.find(tenant, booking).await
    }
    async fn cancel(&self, tenant: &TenantContext, booking: BookingRef<'_>) -> Result<(), Error> {
        let Some(code) = booking.tracking_code else {
            return self.inner.cancel(tenant, booking).await;
        };
        for known in self.inner.0.lock().unwrap().bookings.values_mut() {
            if known.0 == code {
                known.1 = true;
            }
        }
        Ok(())
    }
    async fn label(
        &self,
        tenant: &TenantContext,
        booking: BookingRef<'_>,
    ) -> Result<CarrierLabel, Error> {
        self.inner.label(tenant, booking).await
    }
    fn webhook(&self) -> Option<InboundWebhook> {
        self.inner.webhook()
    }
    async fn check_message(
        &self,
        tenant: &TenantContext,
        message: &InboundRequest,
    ) -> Result<MessageCheck, Error> {
        self.inner.check_message(tenant, message).await
    }
    fn read_message(&self, message: &InboundRequest) -> Result<Vec<CarrierUpdate>, Error> {
        self.inner.read_message(message)
    }
}

struct Plug(Arc<ByCode>);

impl Module for Plug {
    fn manifest(&self) -> Manifest {
        Manifest::new("fake_carrier", "A carrier by code.")
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Carrier>(self.0.clone())
    }
}

async fn by_code(test: &TestDatabase) -> (Arc<Store>, Arc<ByCode>) {
    let inner = Arc::new(FakeCarrier::default());
    let carrier = Arc::new(ByCode {
        inner: inner.clone(),
        jitter: AtomicU64::new(0),
        overlap: Mutex::new(false),
        asked: Mutex::default(),
        clashes: AtomicUsize::new(0),
    });
    let builder = depended(TestApp::builder(test))
        .provide::<FakeCarrier>(inner)
        .module(Plug(carrier.clone()))
        .module(crate::module());
    let store = Arc::new(stock_up(people(builder).build().await.unwrap()).await);
    born_earlier(&store).await;
    (store, carrier)
}

/// Người gõ nhầm X1 vào kiện 1; hãng trả X1 cho kiện 2 (module đã biết: kiện 1 mang `tracking_code_taken`). Người mua huỷ đơn 1: vận đơn của đơn 2 không được huỷ theo.
#[tokio::test]
async fn huy_don_mot_huy_van_don_hai() {
    TestDatabase::run(async |test| {
        let (store, carrier) = by_code(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (first, one) = typed(&store, &pan, "X1").await;
        carrier.inner.0.lock().unwrap().next_code = Some("X1".to_owned());
        let (_, two) = store.packed(&store.fake, &pan).await;
        assert_eq!(store.seen(&one).await["problem"], "shipping.tracking_code_taken");
        let gone = json!({"reason": "buyer_asked"});
        ok(&store, "boss", "POST", &format!("/orders/{}/cancel", id(&first)), Some(gone)).await;
        pass(&store, Duration::from_mins(20)).await;
        let (one, two) = (store.seen(&one).await, store.seen(&two).await);
        assert_eq!(
            carrier.inner.live(),
            1,
            "vận đơn X1 của kiện 2 đã bị huỷ ở hãng; kiện 1 {} {}, kiện 2 {} {} {}",
            one["status"],
            one["booking"],
            two["status"],
            two["booking"],
            two["problem"]
        );
    })
    .await
    .unwrap();
}

/// Bấm "lập kiện" hai lần liền: hai lệnh đặt chồng nhau, lệnh đầu mất câu trả lời, lệnh sau hãng nói "đang xử lý".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bam_hai_lan_quen_van_don() {
    TestDatabase::run(async |test| {
        let (store, carrier) = by_code(test).await;
        let pan = store.goods("CHAO", 100_000, 30).await;
        *carrier.overlap.lock().unwrap() = true;
        let mut all = Vec::new();
        for _ in 0..10 {
            let order = store.order(&store.fake, &pan).await;
            let tasks: Vec<_> = (0..3)
                .map(|_| {
                    let (store, clock) = (store.clone(), store.clock().clone());
                    let body = json!({"order_id": order["id"]});
                    tokio::spawn(async move {
                        clock
                            .run(call(&store, "boss", "POST", "/shipping/parcels", Some(body)))
                            .await
                    })
                })
                .collect();
            let mut made = Value::Null;
            for task in tasks {
                let (status, answer) = task.await.unwrap();
                assert!(status.is_success(), "{answer}");
                made = answer["data"].clone();
            }
            all.push(made);
        }
        *carrier.overlap.lock().unwrap() = false;
        let clashes = carrier.clashes.load(Ordering::SeqCst);
        let mut middle = Vec::new();
        for parcel in &all {
            middle.push(text(&store.seen(parcel).await["booking"]));
            let uri = format!("/shipping/parcels/{}/cancel", id(parcel));
            ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
        }
        pass(&store, Duration::from_mins(20)).await;
        pass(&store, Duration::from_mins(20)).await;
        assert_eq!(carrier.inner.live(), 0, "va nhau {clashes} lần; trước khi huỷ {middle:?}");
    })
    .await
    .unwrap();
}

const ROUNDS: u64 = 12;

/// Đồng thời: người gõ X vào kiện 1 đúng lúc hãng trả X cho kiện 2. Hoặc người gõ bị từ chối, hoặc kiện 1 mang dấu.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn go_cung_luc_hang_tra() {
    TestDatabase::run(async |test| {
        let (store, carrier) = by_code(test).await;
        let pan = store.goods("CHAO", 100_000, 200).await;
        let mut silent = Vec::new();
        let mut both = 0;
        for round in 0..ROUNDS {
            let (first, second) =
                (store.order(&store.fake, &pan).await, store.order(&store.fake, &pan).await);
            let code = format!("X{round}");
            carrier.inner.0.lock().unwrap().next_code = Some(code.clone());
            let bodies = [
                json!({"order_id": first["id"], "tracking_code": code}),
                json!({"order_id": second["id"]}),
            ];
            let mut tasks = Vec::new();
            for (turn, body) in bodies.into_iter().enumerate() {
                let (store, clock) = (store.clone(), store.clock().clone());
                // Lệnh đặt đi qua hãng nên tới đích muộn hơn: rải lệnh gõ quanh đó.
                let wait = if turn == 0 { round % 20 } else { 0 };
                tasks.push(tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                    clock.run(call(&store, "boss", "POST", "/shipping/parcels", Some(body))).await
                }));
            }
            let mut answers = Vec::new();
            for task in tasks {
                answers.push(task.await.unwrap());
            }
            if answers[0].0.is_success() {
                both += 1;
                let seen = store.seen(&answers[0].1["data"]).await;
                if seen["problem"].is_null() {
                    silent.push(round);
                }
            }
        }
        assert!(silent.is_empty(), "gõ được {both}/{ROUNDS}; không dấu ở lượt {silent:?}");
    })
    .await
    .unwrap();
}

// ---------- tách / gộp ----------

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
        .placement("spare")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at("2026-12-20T03:00:00Z"));
    born_earlier(&app).await;
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::plant(&acme).await;
    World { app, acme, tree }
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

    async fn packed(&self, who: &str, shop: &Shop, code: Option<&str>) -> (Value, Value) {
        let key = Uuid::now_v7().to_string();
        let order = order_at(&self.app, who, &key, shop.org, &shop.fake, &[(&shop.pan, 1)]).await;
        let mut body = json!({"order_id": order["id"]});
        if let Some(code) = code {
            body["tracking_code"] = json!(code);
        }
        let parcel = ok(&self.app, who, "POST", "/shipping/parcels", Some(body)).await;
        (order, parcel)
    }

    async fn split(&self, name: &str) -> TenantContext {
        let made = self.app.split_tenant("acme", self.tree.a, name, "spare").await.unwrap();
        self.app.users().set(name, boss().in_tenant(made.id()));
        made
    }

    async fn seen(&self, who: &str, parcel: &Value) -> Value {
        ok(&self.app, who, "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await
    }

    async fn paid(&self, who: &str, order: &Value) -> i64 {
        let seen = ok(&self.app, who, "GET", &format!("/orders/{}", id(order)), None).await;
        minor(&seen["amounts"], "paid_minor")
    }

    async fn status(&self, tenant: &TenantContext, status: &str) {
        let all = autoxide_testkit::all_tenants(self.app.database());
        let write = all.begin_write().await.unwrap();
        let sql = write
            .sql("UPDATE kernel_tenants SET status = :status WHERE id = :id")
            .bind("status", status.to_owned())
            .bind("id", tenant.id().as_uuid());
        assert_eq!(sql.execute().await.unwrap(), 1);
        write.commit().await.unwrap();
        self.app.registry().invalidate(tenant.id());
    }

    async fn read_only(&self, tenant: &TenantContext, yes: bool) {
        let all = autoxide_testkit::all_tenants(self.app.database());
        let write = all.begin_write().await.unwrap();
        let sql = write
            .sql("UPDATE kernel_tenants SET read_only = :yes WHERE id = :id")
            .bind("yes", yes)
            .bind("id", tenant.id().as_uuid());
        assert_eq!(sql.execute().await.unwrap(), 1);
        write.commit().await.unwrap();
        self.app.registry().invalidate(tenant.id());
    }
}

/// Kiện thật (mã hãng trả) ở `north` đang chỉ đọc; `acme` gõ nhầm chính mã đó. Tin phải chờ `north`, không tới kiện gõ nhầm.
#[tokio::test]
async fn tin_cho_khach_chi_doc_toi_ma_go_tay() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let b = world.shop(world.tree.b.as_uuid(), "B").await;
        let old = hook_of(app, "boss").await;
        let (theirs_order, theirs) = world.packed("boss", &a, None).await;
        let code = text(&theirs["tracking_code"]);
        let north = world.split("north").await;
        drain(app).await;
        // Khách kia đang mở thì gõ là bị từ chối ngay (`review11.rs`); đang tạm nghỉ thì không ai biết.
        world.status(&north, "suspended").await;
        let (mine_order, mine) = world.packed("boss", &b, Some(&code)).await;
        world.status(&north, "active").await;
        world.read_only(&north, true).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", &code, "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        let (status, _) = send(app, &old, world.acme.id(), &said).await;
        drain(app).await;
        world.read_only(&north, false).await;
        pass(app, Duration::from_mins(20)).await;
        pass(app, Duration::from_mins(20)).await;
        let got = (
            text(&world.seen("north", &theirs).await["status"]),
            world.paid("north", &theirs_order).await,
            text(&world.seen("boss", &mine).await["status"]),
            world.paid("boss", &mine_order).await,
        );
        assert_eq!(
            got,
            ("delivered".to_owned(), 125_000, "waiting".to_owned(), 0),
            "hãng nhận {status}"
        );
    })
    .await
    .unwrap();
}

/// `north` (tài khoản và khoá riêng) gửi một tin về mã không phải của nó: chờ ở `north`. Gộp vào `acme`: tin đó không được nói gì về kiện cùng mã đặt bằng tài khoản `acme`.
#[tokio::test]
async fn tin_cho_truoc_khi_gop() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let b = world.shop(world.tree.b.as_uuid(), "B").await;
        let north = world.split("north").await;
        drain(app).await;
        let new = hook_of(app, "north").await;
        world.packed("north", &a, None).await;
        app.api::<FakeCarrier>().unwrap().0.lock().unwrap().next_code = Some("CHUNG1".to_owned());
        let (order, ours) = world.packed("boss", &b, None).await;
        assert_eq!(ours["tracking_code"], "CHUNG1");
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", "CHUNG1", "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        assert_eq!(send(app, &new, north.id(), &said).await.0.as_u16(), 200);
        drain(app).await;
        assert_eq!(world.seen("boss", &ours).await["status"], "waiting");
        app.merge_tenant("north", "acme", world.tree.root).await.unwrap();
        pass(app, Duration::from_mins(20)).await;
        let got =
            (text(&world.seen("boss", &ours).await["status"]), world.paid("boss", &order).await);
        assert_eq!(got, ("waiting".to_owned(), 0));
    })
    .await
    .unwrap();
}

/// Câu trả lời đặt mất; tách; kiện `elsewhere` ở khách mới; người sửa cân nặng, form gửi ô mã trống; bấm đặt lại.
#[tokio::test]
async fn ma_trong_sau_tach_dat_hai_van_don() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let carrier = app.api::<FakeCarrier>().unwrap();
        carrier.set(Mood::LostAnswer);
        let (_, parcel) = world.packed("boss", &a, None).await;
        carrier.set(Mood::Kind);
        let north = world.split("north").await;
        pass(app, Duration::from_mins(20)).await;
        assert_eq!(world.seen("north", &parcel).await["booking"], "elsewhere");
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let patch = json!({"weight_grams": 700, "tracking_code": ""});
        ok(app, "north", "PATCH", &uri, Some(patch)).await;
        let books = carrier.calls("book");
        let (status, answer) = call(app, "north", "POST", &format!("{uri}/book"), None).await;
        let read = north.db().read_latest();
        let row = read.find::<Parcel>().one().await.unwrap().unwrap();
        assert_eq!(
            (status.as_u16(), row.booked_in, carrier.calls("book") - books),
            (409, Some(world.acme.id().as_uuid()), 0),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// Tin có tiền chờ khách chỉ đọc quá 60 ngày rồi bị bỏ: người còn thấy nó không.
#[tokio::test]
async fn tin_cho_qua_han_bien_mat() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        let (_, parcel) = world.packed("boss", &a, None).await;
        let north = world.split("north").await;
        drain(app).await;
        world.read_only(&north, true).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let code = text(&parcel["tracking_code"]);
        let said = news("1", &code, "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        assert_eq!(send(app, &old, world.acme.id(), &said).await.0.as_u16(), 200);
        for _ in 0..64 {
            pass(app, Duration::from_hours(23)).await;
        }
        let (_, kept) = call(app, "boss", "GET", "/shipping/updates", None).await;
        assert_eq!(kept["data"][0]["state"], "refused", "{kept}");
    })
    .await
    .unwrap();
}

/// Kiện 1 (mã gõ tay) đang vướng vì đơn chưa cho đi; hãng trả đúng mã đó cho kiện 2 nên dấu `tracking_code_taken` đè lên. Đơn 1 hết nợ: lượt đầu ngày có đưa đơn theo kịp không.
#[tokio::test]
async fn dau_trung_ma_de_dau_vuong_o_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.unpaid_again(&store.fake, &pan).await;
        let write = store.default_tenant().db().begin_write().await.unwrap();
        let update = write.update::<Parcel>().set(Parcel::CODE_GIVEN, false);
        update.filter(Parcel::ID.eq(uuid(&id(&parcel)))).exec().await.unwrap();
        write.commit().await.unwrap();
        let code = text(&parcel["tracking_code"]);
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(news("1", &code, "in_transit", "2026-12-20T08:00:00Z", None)).await;
        drain(&store).await;
        let before = store.seen(&parcel).await;
        store.carrier().0.lock().unwrap().next_code = Some(code);
        store.packed(&store.fake, &pan).await;
        let after = store.seen(&parcel).await;
        let sum = minor(&store.order_seen(&order).await["amounts"], "due_minor");
        let pay = json!({"key": "lai", "method": "bank_transfer", "amount_minor": sum, "reference": "GD-LAI"});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
        for _ in 0..2 {
            pass(&store, Duration::from_days(1)).await;
        }
        let sold = store.order_seen(&order).await;
        let last = store.seen(&parcel).await;
        assert_eq!(sold["status"], "shipped", "{} → {} → {}", before["problem"], after["problem"], last["problem"]);
    })
    .await
    .unwrap();
}

/// `north` gõ X1 vào kiện rồi huỷ; gộp vào `acme`; `acme` gõ X1 vào kiện khác; tin tới địa chỉ cũ của `north`.
#[tokio::test]
async fn ma_da_nha_o_tai_khoan_gop() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let b = world.shop(world.tree.b.as_uuid(), "B").await;
        world.split("north").await;
        drain(app).await;
        let new = hook_of(app, "north").await;
        let (_, gone) = world.packed("north", &a, Some("X1")).await;
        let uri = format!("/shipping/parcels/{}/cancel", id(&gone));
        ok(app, "north", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
        app.merge_tenant("north", "acme", world.tree.root).await.unwrap();
        drain(app).await;
        let (order, live) = world.packed("boss", &b, Some("X1")).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", "X1", "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        assert_eq!(send(app, &new, world.acme.id(), &said).await.0.as_u16(), 200);
        drain(app).await;
        let got =
            (text(&world.seen("boss", &live).await["status"]), world.paid("boss", &order).await);
        assert_eq!(
            got,
            ("delivered".to_owned(), 125_000),
            "kiện đã huỷ: {}",
            world.seen("boss", &gone).await["problem"]
        );
    })
    .await
    .unwrap();
}

/// Tin chờ khách chỉ đọc; khách trở lại, hãng gửi lại đúng tin đó đúng lúc job đưa nó đi: tiền một lần, đúng kiện.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gui_lai_cung_luc_voi_job() {
    TestDatabase::run(async |test| {
        let world = Arc::new(world(test).await);
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let old = hook_of(app, "boss").await;
        let mut all = Vec::new();
        for _ in 0..4 {
            all.push(world.packed("boss", &a, None).await);
        }
        let north = world.split("north").await;
        drain(app).await;
        world.read_only(&north, true).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let tell = |turn: usize| {
            news(
                &format!("{turn}"),
                &text(&all[turn].1["tracking_code"]),
                "delivered",
                "2026-12-20T08:00:00Z",
                Some(125_000),
            )
        };
        for turn in 0..4 {
            assert_eq!(send(app, &old, world.acme.id(), &tell(turn)).await.0.as_u16(), 200);
        }
        world.read_only(&north, false).await;
        app.clock().advance(Duration::from_mins(20));
        let mut tasks = Vec::new();
        for turn in 0..12 {
            let (world, clock, old, said) =
                (world.clone(), app.clock().clone(), old.clone(), tell(turn % 4));
            tasks.push(tokio::spawn(async move {
                clock
                    .run(async {
                        if turn < 2 {
                            drain(&world.app).await;
                        } else {
                            let status = send(&world.app, &old, world.acme.id(), &said).await.0;
                            assert_eq!(status.as_u16(), 200);
                        }
                    })
                    .await;
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        pass(app, Duration::from_mins(20)).await;
        pass(app, Duration::from_mins(20)).await;
        for (order, parcel) in &all {
            assert_eq!(world.seen("north", parcel).await["status"], "delivered");
            assert_eq!(world.paid("north", order).await, 125_000);
        }
        assert_eq!(audit_tenant(app, &north).await, 4);
    })
    .await
    .unwrap();
}

/// Tám người cùng gõ một mã vào tám kiện: đúng một người được.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tam_nguoi_go_mot_ma() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, 50).await;
        for round in 0..4 {
            let mut parcels = Vec::new();
            for turn in 0..8 {
                parcels.push(typed(&store, &pan, &format!("R{round}T{turn}")).await.1);
            }
            let tasks: Vec<_> = parcels
                .iter()
                .map(|parcel| {
                    let (store, clock) = (store.clone(), store.clock().clone());
                    let uri = format!("/shipping/parcels/{}", id(parcel));
                    let body = json!({"tracking_code": format!("CHUNG{round}")});
                    tokio::spawn(async move {
                        clock.run(call(&store, "boss", "PATCH", &uri, Some(body))).await.0.as_u16()
                    })
                })
                .collect();
            let mut statuses = Vec::new();
            for task in tasks {
                statuses.push(task.await.unwrap());
            }
            statuses.sort_unstable();
            assert_eq!(statuses, [200, 409, 409, 409, 409, 409, 409, 409]);
        }
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc có vận đơn chưa đặt xong và hãng im: job dừng, và khi khách ghi được, hãng sống lại thì đặt xong.
#[tokio::test]
async fn khach_chi_doc_job_dung() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let app = &world.app;
        let a = world.shop(world.tree.a.as_uuid(), "A").await;
        let carrier = app.api::<FakeCarrier>().unwrap();
        carrier.set(Mood::Down);
        let mut all = Vec::new();
        for _ in 0..5 {
            all.push(world.packed("boss", &a, None).await.1);
        }
        world.read_only(&world.acme, true).await;
        for _ in 0..3 {
            pass(app, Duration::from_mins(20)).await;
        }
        world.read_only(&world.acme, false).await;
        carrier.set(Mood::Kind);
        pass(app, Duration::from_mins(20)).await;
        for parcel in &all {
            assert_eq!(world.seen("boss", parcel).await["booking"], "booked");
        }
        assert_eq!(carrier.live(), 5);
    })
    .await
    .unwrap();
}

/// Kiện người tự đặt ở trang của hãng: module không nhờ hãng huỷ, không in nhãn bằng mã người gõ. Đơn huỷ thì có người được gọi.
#[tokio::test]
async fn kien_dat_tay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = typed(&store, &pan, "TAY1").await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let expected = (409, "shipping.booked_by_hand");
        refused(&store, "boss", "POST", &format!("{uri}/cancel"), Some(json!({})), expected).await;
        refused(&store, "boss", "GET", &format!("{uri}/label"), None, (409, "shipping.no_label"))
            .await;
        let gone = json!({"reason": "buyer_asked"});
        ok(&store, "boss", "POST", &format!("/orders/{}/cancel", id(&order)), Some(gone)).await;
        drain(&store).await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.order_cancelled");
        let gone = json!({"cancelled_at_carrier": true});
        let seen = ok(&store, "boss", "POST", &format!("{uri}/cancel"), Some(gone)).await;
        assert_eq!((&seen["status"], &seen["problem"]), (&json!("cancelled"), &Value::Null));
        assert_eq!(store.carrier().calls("cancel") + store.carrier().calls("label"), 0);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}
