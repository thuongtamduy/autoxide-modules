//! Phản ví dụ của lượt kiểm độc lập thứ năm: tin tới trước khi gõ mã, kiện mất mã, hai lệnh đặt cách nhau lâu, lối ra của kiện đặt tay.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundRequest, InboundWebhook};
use autoxide_kernel::module::{Manifest, Module, StartContext};

use self::outside::SqlQueries as _;
use super::carrier::{FakeCarrier, Mood};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, CarrierUpdate,
    MessageCheck, ParcelStatus as Status, QuoteRequest,
};
use crate::entity::{Parcel, Update};
use crate::moves::Step;

#[cfg(test)]
mod outside {
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
}

fn news(id: &str, code: &str, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected}])
}

async fn typed(store: &Store, pan: &str, code: &str) -> (Value, Value) {
    let order = store.order(&store.fake, pan).await;
    let body = json!({"order_id": order["id"], "tracking_code": code});
    let parcel = ok(store, "boss", "POST", "/shipping/parcels", Some(body)).await;
    (order, parcel)
}

async fn updates_of(store: &Store) -> Vec<(String, bool, Option<String>)> {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let rows = read.find::<Update>().order_asc(Update::ID).all().await.unwrap();
    rows.into_iter().map(|row| (row.state, row.parcel_id.is_some(), row.problem)).collect()
}

/// Tin "đã giao, thu 125.000" tới trước khi người gõ mã. Đúng lúc job đưa tin đi thì kiện đang có một bước dở (`busy`).
async fn tin_truoc_ma(test: &TestDatabase, busy: bool) {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    store.app.clock().set(at("2026-12-20T09:00:00Z"));
    store.tells(news("1", "TAY9", "delivered", "2026-12-20T08:00:00Z", Some(125_000))).await;
    let (order, parcel) = typed(&store, &pan, "TAY9").await;
    store.app.clock().advance(Duration::from_mins(20));
    if busy {
        // Nhân viên vừa bấm "đã lấy hàng": ý định đã ghi, đang gọi `orders` (hay máy chủ vừa dừng ở đó).
        let step = Step::new(Status::PickedUp, at("2026-12-20T07:00:00Z"));
        store
            .clock()
            .run(async {
                let write = store.default_tenant().db().begin_write().await.unwrap();
                let update = write.update::<Parcel>().filter(Parcel::ID.eq(uuid(&id(&parcel))));
                let update = update
                    .set(Parcel::DOING, Some(serde_json::to_string(&step).unwrap()))
                    .set(Parcel::DOING_BY, Some(Uuid::from_u128(BOSS)))
                    .set(Parcel::DOING_BY_KIND, Some("user".to_owned()))
                    .set(Parcel::DOING_AT, Some(Timestamp::now()));
                assert_eq!(update.exec().await.unwrap(), 1);
                write.commit().await.unwrap();
            })
            .await;
    }
    drain(&store).await;
    let first = updates_of(&store).await;
    for _ in 0..3 {
        pass(&store, Duration::from_mins(20)).await;
    }
    let paid = minor(&store.order_seen(&order).await["amounts"], "paid_minor");
    let seen = store.seen(&parcel).await;
    assert_eq!(
        (&seen["status"], paid),
        (&json!("delivered"), 125_000),
        "tin sau lượt đầu {first:?}, cuối {:?}; vướng {}",
        updates_of(&store).await,
        seen["problem"]
    );
}

#[tokio::test]
async fn doi_chung_tin_truoc_ma() {
    TestDatabase::run(async |test| tin_truoc_ma(test, false).await).await.unwrap();
}

#[tokio::test]
async fn tin_truoc_ma_kien_dang_ban() {
    TestDatabase::run(async |test| tin_truoc_ma(test, true).await).await.unwrap();
}

/// Như trên nhưng chạy thật: nhân viên bấm "đã lấy" đúng lúc job chạy. Nhiều lượt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tin_truoc_ma_bam_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        born_earlier(&store).await;
        let pan = store.goods("CHAO", 100_000, 900).await;
        let mut lost = Vec::new();
        for round in 0..6_u64 {
            store.app.clock().advance(Duration::from_hours(1));
            let when = store.clock().run(async { Timestamp::now() }).await;
            let mut all = Vec::new();
            for turn in 0..10 {
                let code = format!("T{round}X{turn}");
                let said = json!([{"id": code, "code": code, "status": "delivered", "at": when, "collected": 125_000}]);
                store.tells(said).await;
                all.push(typed(&store, &pan, &code).await);
            }
            store.app.clock().advance(Duration::from_mins(20));
            let mut tasks = vec![{
                let (store, clock) = (store.clone(), store.clock().clone());
                tokio::spawn(async move { clock.run(drain(&store)).await })
            }];
            for (turn, (_, parcel)) in all.iter().enumerate() {
                let wait = (turn as u64) * (10 + 12 * round);
                let (store, clock) = (store.clone(), store.clock().clone());
                let uri = format!("/shipping/parcels/{}/status", id(parcel));
                tasks.push(tokio::spawn(async move {
                    let body = json!({"status": "picked_up"});
                    tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
                    clock.run(call(&store, "boss", "POST", &uri, Some(body))).await;
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            for _ in 0..2 {
                pass(&store, Duration::from_mins(20)).await;
            }
            for (order, parcel) in &all {
                let paid = minor(&store.order_seen(order).await["amounts"], "paid_minor");
                let seen = store.seen(parcel).await;
                if seen["status"] != "delivered" || paid != 125_000 {
                    lost.push((text(&seen["status"]), paid));
                }
            }
        }
        assert!(lost.is_empty(), "mất {} / 60: {lost:?}", lost.len());
    })
    .await
    .unwrap();
}

// ---------- hãng nhận chậm ----------

const RUNNING: &str = "fake.in_progress";
const SILENT: &str = "fake.silent";

/// Lần 1: không trả lời, chưa làm gì. Lần 2: nhận, làm xong sau 600 ms, mà câu trả lời mất. Lần 3, chồng lên lần 2: "đang xử lý".
struct Slow {
    inner: Arc<FakeCarrier>,
    turn: AtomicUsize,
}

#[autoxide_kernel::async_trait]
impl Carrier for Slow {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn title(&self) -> &'static str {
        "Hãng Chậm"
    }
    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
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
        match self.turn.fetch_add(1, Ordering::SeqCst) {
            0 => Err(Error::unavailable(SILENT, "No answer.")),
            1 => {
                tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                self.inner.book(tenant, parcel).await?;
                Err(Error::unavailable(SILENT, "No answer."))
            }
            _ => Err(Error::conflict(RUNNING, "The same request is running.")),
        }
    }
    async fn find(
        &self,
        tenant: &TenantContext,
        booking: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        self.inner.find(tenant, booking).await
    }
    async fn cancel(&self, tenant: &TenantContext, booking: BookingRef<'_>) -> Result<(), Error> {
        self.inner.cancel(tenant, booking).await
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

struct Plug(Arc<Slow>);

impl Module for Plug {
    fn manifest(&self) -> Manifest {
        Manifest::new("fake_carrier", "A slow carrier.")
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Carrier>(self.0.clone())
    }
}

/// `wait`: từ lúc hãng im lần đầu tới lúc hai người cùng bấm đặt lại.
async fn hai_lenh(test: &TestDatabase, wait: Duration) {
    let inner = Arc::new(FakeCarrier::default());
    let slow = Arc::new(Slow { inner: inner.clone(), turn: AtomicUsize::new(0) });
    let builder = depended(TestApp::builder(test))
        .provide::<FakeCarrier>(inner.clone())
        .module(Plug(slow.clone()))
        .module(crate::module());
    let store = Arc::new(stock_up(people(builder).build().await.unwrap()).await);
    let pan = store.goods("CHAO", 100_000, 9).await;
    let (_, parcel) = store.packed(&store.fake, &pan).await;
    assert_eq!(parcel["booking"], "to_book");
    store.app.clock().advance(wait);
    let uri = format!("/shipping/parcels/{}/book", id(&parcel));
    let tasks: Vec<_> = (0..2)
        .map(|turn| {
            let (store, clock, uri) = (store.clone(), store.clock().clone(), uri.clone());
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(turn * 200)).await;
                clock.run(call(&store, "boss", "POST", &uri, None)).await
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    let middle = store.seen(&parcel).await;
    assert_eq!(slow.turn.load(Ordering::SeqCst), 3);
    let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
    ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
    for _ in 0..3 {
        pass(&store, Duration::from_mins(20)).await;
    }
    let seen = store.seen(&parcel).await;
    assert_eq!(
        inner.live(),
        0,
        "kiện {} {} {}, giữa chừng {} {}, hãng được nhờ huỷ {} lần",
        seen["status"],
        seen["booking"],
        seen["problem"],
        middle["booking"],
        middle["problem"],
        inner.calls("cancel")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_chung_hai_lenh_trong_mot_phut() {
    TestDatabase::run(async |test| hai_lenh(test, Duration::from_secs(30)).await).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_lenh_sau_nam_phut() {
    TestDatabase::run(async |test| hai_lenh(test, Duration::from_mins(5)).await).await.unwrap();
}

/// Hãng im lần đầu (chưa làm gì), rồi từ chối hẳn. Người bấm đặt lại mỗi ngày, hãng vẫn nói không và không có vận đơn nào: có lúc nào thôi coi là "có thể đang có vận đơn" không.
#[tokio::test]
async fn tu_choi_mai_van_nho() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::Down);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        for _ in 0..3 {
            call(&store, "boss", "POST", &format!("{uri}/book"), None).await;
            pass(&store, Duration::from_days(1)).await;
        }
        // Người mua chuyển khoản trước cả đơn; cửa hàng sửa điều hãng không chịu rồi đặt lại.
        let sum = minor(&store.order_seen(&order).await["amounts"], "due_minor");
        let pay = json!({"key": "ck", "method": "bank_transfer", "amount_minor": sum, "reference": "CK1"});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
        drain(&store).await;
        let before = store.seen(&parcel).await;
        store.carrier().set(Mood::Kind);
        ok(&store, "boss", "POST", &format!("{uri}/book"), None).await;
        let asked = store.carrier().0.lock().unwrap().bookings.values().next().unwrap().2;
        let after = store.seen(&parcel).await;
        assert_eq!(
            (asked, &before["problem"], &after["problem"]),
            (0, &before["problem"], &Value::Null),
            "hãng thu {asked} của người đã trả đủ; trước khi đặt lại: {} {}, sau: {} {}",
            before["booking"],
            before["carrier_cash_minor"],
            after["booking"],
            after["problem"]
        );
    })
    .await
    .unwrap();
}

/// Mọi lối ra của kiện đặt tay: mất mã ở cửa hàng / trên đường, xoá mã, đặt lại, gõ mã đúng, đơn đổi địa chỉ, đơn huỷ.
#[tokio::test]
async fn loi_ra_kien_dat_tay() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 30).await;
        let steals = |code: &str| {
            store.carrier().0.lock().unwrap().next_code = Some(code.to_owned());
        };
        let uri = |parcel: &Value| format!("/shipping/parcels/{}", id(parcel));
        // Ở cửa hàng: mất mã, xoá mã, nhờ hãng đặt, huỷ.
        let (_, one) = typed(&store, &pan, "A1").await;
        steals("A1");
        store.packed(&store.fake, &pan).await;
        assert_eq!(store.seen(&one).await["problem"], "shipping.tracking_code_taken");
        let seen = ok(&store, "boss", "PATCH", &uri(&one), Some(json!({"tracking_code": ""}))).await;
        assert_eq!((&seen["booking"], &seen["problem"]), (&json!("refused"), &Value::Null));
        let seen = ok(&store, "boss", "POST", &format!("{}/book", uri(&one)), None).await;
        assert_eq!((&seen["booking"], &seen["problem"]), (&json!("booked"), &Value::Null));
        let live = store.carrier().live();
        let seen = ok(&store, "boss", "POST", &format!("{}/cancel", uri(&one)), Some(json!({}))).await;
        assert_eq!((&seen["status"], store.carrier().live()), (&json!("cancelled"), live - 1));
        // Trên đường: mất mã, xoá, gõ mã đúng, hãng báo giao.
        let (order, two) = typed(&store, &pan, "A2").await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.say(&two, json!({"status": "in_transit", "at": "2026-12-20T05:00:00Z"})).await;
        steals("A2");
        store.packed(&store.fake, &pan).await;
        assert_eq!(store.seen(&two).await["problem"], "shipping.tracking_code_taken");
        pass(&store, Duration::from_days(1)).await;
        assert_eq!(store.seen(&two).await["problem"], "shipping.tracking_code_taken");
        let seen = ok(&store, "boss", "PATCH", &uri(&two), Some(json!({"tracking_code": ""}))).await;
        assert_eq!((&seen["booking"], &seen["problem"]), (&json!("none"), &Value::Null));
        let seen = ok(&store, "boss", "PATCH", &uri(&two), Some(json!({"tracking_code": "A3"}))).await;
        assert_eq!((&seen["booking"], &seen["problem"]), (&json!("booked"), &Value::Null));
        store.tells(news("9", "A3", "delivered", "2026-12-20T08:00:00Z", Some(125_000))).await;
        assert_eq!(store.seen(&two).await["status"], "delivered");
        assert_eq!(minor(&store.order_seen(&order).await["amounts"], "paid_minor"), 125_000);
        // Đơn đổi địa chỉ, rồi huỷ trong lúc mã đã mất; người xoá mã thay vì huỷ.
        let (order, three) = typed(&store, &pan, "A4").await;
        let moved = json!({"address": {"recipient_name": "Ada Example", "recipient_phone": "0912345678", "province_code": "01", "commune_code": "00004", "line": "99 Khac"}});
        ok(&store, "boss", "PATCH", &format!("/orders/{}", id(&order)), Some(moved)).await;
        drain(&store).await;
        assert_eq!(store.seen(&three).await["problem"], "shipping.address_changed");
        steals("A4");
        store.packed(&store.fake, &pan).await;
        assert_eq!(store.seen(&three).await["problem"], "shipping.tracking_code_taken");
        let seen = ok(&store, "boss", "PATCH", &uri(&three), Some(json!({"carrier_has_address": true}))).await;
        assert_eq!(seen["problem"], "shipping.tracking_code_taken");
        let gone = json!({"reason": "buyer_asked"});
        ok(&store, "boss", "POST", &format!("/orders/{}/cancel", id(&order)), Some(gone)).await;
        drain(&store).await;
        assert_eq!(store.seen(&three).await["problem"], "shipping.order_cancelled");
        ok(&store, "boss", "PATCH", &uri(&three), Some(json!({"tracking_code": ""}))).await;
        pass(&store, Duration::from_days(1)).await;
        let seen = store.seen(&three).await;
        assert_eq!((&seen["status"], &seen["problem"]), (&json!("cancelled"), &Value::Null));
        audit(&store).await;
    })
    .await
    .unwrap();
}
