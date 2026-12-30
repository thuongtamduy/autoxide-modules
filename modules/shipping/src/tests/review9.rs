//! Phản ví dụ của lượt kiểm độc lập thứ tư: mã vận đơn gõ tay, tin gửi lại cùng lúc với job, khách chỉ đọc, hai lệnh đặt chồng nhau.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundRequest, InboundWebhook};
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::carrier::{FakeCarrier, Mood};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, CarrierUpdate,
    MessageCheck, QuoteRequest,
};
use crate::entity::Parcel;

fn news(id: &str, code: &str, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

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

/// Tin tới trước khi có kiện nào mang mã, nên chờ; mã được gõ, rồi hãng gửi lại đúng các tin đó đúng lúc job đưa chúng đi: tiền một lần, đúng kiện.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gui_lai_cung_luc_voi_job() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 50).await;
        let mut all = Vec::new();
        for turn in 0..4 {
            all.push(typed(&store, &pan, &format!("T{turn}")).await);
        }
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let tell = |turn: usize| {
            let (id, code) = (format!("{turn}"), format!("C{turn}"));
            news(&id, &code, "delivered", "2026-12-20T08:00:00Z", Some(125_000))
        };
        for (turn, (_, parcel)) in all.iter().enumerate() {
            store.tells(tell(turn)).await;
            assert_eq!(store.seen(parcel).await["status"], "waiting");
        }
        // Gõ mã thẳng vào bảng, để tin còn chờ tới lúc hai bên cùng chạy.
        let write = store.default_tenant().db().begin_write().await.unwrap();
        for (turn, (_, parcel)) in all.iter().enumerate() {
            let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(parcel))));
            let update = update.set(Parcel::TRACKING_CODE, Some(format!("C{turn}")));
            let update = update.set(Parcel::TRACKING_KEY, Some(format!("C{turn}")));
            assert_eq!(update.exec().await.unwrap(), 1);
        }
        write.commit().await.unwrap();
        store.app.clock().advance(Duration::from_mins(20));
        let mut tasks = Vec::new();
        for turn in 0..12 {
            let (store, clock, said) = (store.clone(), store.clock().clone(), tell(turn % 4));
            tasks.push(tokio::spawn(async move {
                clock
                    .run(async {
                        if turn < 2 {
                            drain(&store).await;
                        } else {
                            store.tells(said).await;
                        }
                    })
                    .await;
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        pass(&store, Duration::from_mins(20)).await;
        for (order, parcel) in &all {
            assert_eq!(store.seen(parcel).await["status"], "delivered");
            assert_eq!(paid(&store, order).await, 125_000);
        }
        assert_eq!(audit(&store).await, 4);
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc chỉ chặn việc của người: vận đơn đang chờ hãng trả lời, và tin đã nhận từ trước, vẫn được job làm nốt.
#[tokio::test]
async fn khach_chi_doc_job_van_chay() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = super::shop::acme(test).await;
        let a = super::shop::shop(&app, tree.a.as_uuid(), "A").await;
        let hook = hook_of(&app, "boss").await;
        let carrier = app.api::<FakeCarrier>().unwrap();
        let (sold, one) = super::shop::packed(&app, "boss", &a, Some("X1")).await;
        carrier.set(Mood::Down);
        let (_, two) = super::shop::packed(&app, "boss", &a, None).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        // Kiện đang bận, nên tin đã nhận mà chưa làm.
        super::shop::busy(&app, &acme, &one).await;
        let said = super::shop::delivered();
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        assert_eq!(super::shop::rows(&acme).await[0].0, "waiting");
        app.set_read_only("acme", true).await.unwrap();
        carrier.set(Mood::Kind);
        for _ in 0..2 {
            pass(&app, Duration::from_mins(20)).await;
        }
        assert_eq!(super::shop::see(&app, "boss", &two).await["booking"], "booked");
        assert_eq!(super::shop::see(&app, "boss", &one).await["status"], "delivered");
        assert_eq!(super::shop::paid(&app, "boss", &sold).await, 125_000);
        assert_eq!(carrier.live(), 1);
    })
    .await
    .unwrap();
}
