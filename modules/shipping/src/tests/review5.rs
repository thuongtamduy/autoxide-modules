//! Phản ví dụ của lượt kiểm độc lập thứ hai: vận đơn mà câu trả lời tới muộn hay mất, hai lệnh chồng nhau, tiền ghi lại.

use std::sync::Arc;

use super::carrier::Mood;
use super::*;
use crate::entity::Update;
use gated::Script;

async fn doing(store: &Store, order: &Value, what: &str, body: Value) {
    let uri = format!("/orders/{}/{what}", id(order));
    ok(store, "boss", "POST", &uri, Some(body)).await;
    drain(store).await;
}

async fn paid(store: &Store, order: &Value) -> i64 {
    minor(&store.order_seen(order).await["amounts"], "paid_minor")
}

fn tin(id: &str, code: &Value, status: &str, at: &str, collected: Option<i64>) -> Value {
    json!([{"id": id, "code": code, "status": status, "at": at, "collected": collected, "reason": (status == "failed").then_some("other")}])
}

async fn updates(store: &Store) -> Vec<(String, String, Option<String>)> {
    let tenant = store.default_tenant();
    let read = tenant.db().read_latest();
    let rows = read.find::<Update>().order_asc(Update::ID).all().await.unwrap();
    rows.into_iter().map(|row| (row.event_key, row.state, row.problem)).collect()
}

mod gated {
    //! Hãng mà test quyết từng câu trả lời, và lúc nào nó trả lời.
    use std::sync::{Arc, Mutex};

    use autoxide_kernel::error::Error;
    use autoxide_kernel::inbound::{InboundRequest, InboundWebhook};
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use tokio::sync::Semaphore;

    use super::super::carrier::FakeCarrier;
    use super::*;
    use crate::api::{
        BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote,
        CarrierUpdate, MessageCheck, QuoteRequest,
    };

    const RUNNING: &str = "fake.in_progress";
    const SILENT: &str = "fake.silent";
    const TOO_LATE: &str = "fake.too_late";

    pub(super) struct Script {
        pub inner: Arc<FakeCarrier>,
        pub hold_book: Mutex<bool>,
        pub hold_cancel: Mutex<bool>,
        pub sent: Semaphore,
        pub gate: Semaphore,
        /// Lệnh huỷ đang chờ thì trả lời "không".
        pub refuse_cancel: Mutex<bool>,
        /// Lệnh đặt tới nơi, nhưng câu trả lời mất.
        pub lose_book: Mutex<bool>,
        /// Lệnh đặt thứ mấy bị từ chối ngay.
        pub refuse_next_book: Mutex<bool>,
    }

    fn flag(one: &Mutex<bool>) -> bool {
        *one.lock().unwrap()
    }

    #[autoxide_kernel::async_trait]
    impl Carrier for Script {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn title(&self) -> &'static str {
            "Hãng Kịch Bản"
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
            if std::mem::take(&mut *self.refuse_next_book.lock().unwrap()) {
                return Err(Error::conflict(RUNNING, "The same request is running."));
            }
            if flag(&self.hold_book) {
                self.sent.add_permits(1);
                self.gate.acquire().await.unwrap().forget();
            }
            let answer = self.inner.book(tenant, parcel).await;
            if flag(&self.lose_book) {
                return Err(Error::unavailable(SILENT, "No answer."));
            }
            answer
        }
        async fn find(
            &self,
            tenant: &TenantContext,
            booking: BookingRef<'_>,
        ) -> Result<Option<CarrierBooking>, Error> {
            self.inner.find(tenant, booking).await
        }
        async fn cancel(
            &self,
            tenant: &TenantContext,
            booking: BookingRef<'_>,
        ) -> Result<(), Error> {
            if flag(&self.hold_cancel) {
                self.sent.add_permits(1);
                self.gate.acquire().await.unwrap().forget();
            }
            if flag(&self.refuse_cancel) {
                return Err(Error::conflict(TOO_LATE, "Already picked up."));
            }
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

    pub(super) struct Plug(pub Arc<Script>);

    impl Module for Plug {
        fn manifest(&self) -> Manifest {
            Manifest::new("fake_carrier", "A scripted carrier.")
        }
        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            context.contribute::<dyn Carrier>(self.0.clone())
        }
    }

    pub(super) async fn store(test: &TestDatabase) -> (Arc<Store>, Arc<Script>) {
        let inner = Arc::new(FakeCarrier::default());
        let script = Arc::new(Script {
            inner: inner.clone(),
            hold_book: Mutex::new(false),
            hold_cancel: Mutex::new(false),
            sent: Semaphore::new(0),
            gate: Semaphore::new(0),
            refuse_cancel: Mutex::new(false),
            lose_book: Mutex::new(false),
            refuse_next_book: Mutex::new(false),
        });
        let builder = depended(TestApp::builder(test))
            .provide::<FakeCarrier>(inner)
            .module(Plug(script.clone()))
            .module(crate::module());
        (Arc::new(stock_up(people(builder).build().await.unwrap()).await), script)
    }
}

/// Đơn huỷ, máy đang nhờ hãng huỷ thì người làm xong việc ở kiện trước (`body` là lệnh của họ), rồi hãng trả lời "không".
async fn huy_cheo(test: &TestDatabase, last: &str, body: Value) {
    let (store, script): (Arc<Store>, Arc<Script>) = gated::store(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    let (order, parcel) = store.packed(&store.fake, &pan).await;
    drain(&store).await;
    *script.hold_cancel.lock().unwrap() = true;
    *script.refuse_cancel.lock().unwrap() = true;
    let following = {
        let (store, clock, order) = (store.clone(), store.clock().clone(), order.clone());
        tokio::spawn(async move {
            clock.run(doing(&store, &order, "cancel", json!({"reason": "buyer_asked"}))).await;
        })
    };
    script.sent.acquire().await.unwrap().forget();
    let uri = format!("/shipping/parcels/{}", id(&parcel));
    ok(&store, "boss", "POST", &format!("{uri}/{last}"), Some(body)).await;
    script.gate.add_permits(100);
    following.await.unwrap();
    *script.hold_cancel.lock().unwrap() = false;
    for _ in 0..3 {
        pass(&store, Duration::from_days(1)).await;
    }
    let seen = store.seen(&parcel).await;
    let close =
        call(&store, "boss", "POST", &format!("{uri}/close"), Some(json!({"note": "xong"}))).await;
    let retry = call(&store, "boss", "POST", &format!("{uri}/retry"), None).await;
    let after = store.seen(&parcel).await;
    assert_eq!(
        after["problem"],
        Value::Null,
        "kiện {} (settled {}), trước khi đóng: {}; close: {} {}; retry: {}",
        seen["status"],
        seen["settled"],
        seen["problem"],
        close.0,
        close.1["code"],
        retry.0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn huy_cheo_nguoi_tu_huy() {
    TestDatabase::run(async |test| {
        huy_cheo(test, "cancel", json!({"cancelled_at_carrier": true})).await;
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn huy_cheo_hang_ve() {
    TestDatabase::run(async |test| {
        huy_cheo(test, "status", json!({"status": "returned", "restock": true})).await;
    })
    .await
    .unwrap();
}

/// Hãng quét "đang giao" ở hai kho (10:00, 15:00); tin "giao hụt" lúc 12:00 tới sau cùng.
#[tokio::test]
async fn dang_giao_hai_lan_roi_tin_cu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T16:00:00Z"));
        let code = &parcel["tracking_code"];
        store.tells(json!([
            {"id": "1", "code": code, "status": "in_transit", "at": "2026-12-20T10:00:00Z", "place": "Kho A"},
            {"id": "2", "code": code, "status": "in_transit", "at": "2026-12-20T15:00:00Z", "place": "Kho B"},
        ])).await;
        let journey = store.journey(&parcel).await;
        store.tells(tin("3", code, "failed", "2026-12-20T12:00:00Z", None)).await;
        drain(&store).await;
        let seen = store.seen(&parcel).await;
        assert_eq!(
            (&seen["status"], &seen["attempts"]),
            (&json!("in_transit"), &json!(0)),
            "hành trình trước tin cũ: {journey:?}, sau: {:?}; {:?}",
            store.journey(&parcel).await,
            updates(&store).await
        );
    })
    .await
    .unwrap();
}

/// Hãng nhận đặt mà câu trả lời mất; nhân viên bấm giao và đã giao (ở đơn hay ở kiện) trước khi job hỏi lại. Tin và tiền của hãng về kiện này phải tới.
async fn mat_tra_loi_roi_da_giao(test: &TestDatabase, at_order: bool) {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    let order = store.order(&store.fake, &pan).await;
    store.carrier().set(Mood::LostAnswer);
    let parcel = store.pack(&order).await;
    assert_eq!(parcel["booking"], "to_book");
    // Hãng còn im cả buổi: job hỏi lại cũng không có câu trả lời.
    pass(&store, Duration::from_hours(3)).await;
    if at_order {
        doing(&store, &order, "ship", json!({})).await;
        store.app.clock().advance(Duration::from_hours(1));
        doing(&store, &order, "deliver", json!({})).await;
    } else {
        store.say(&parcel, json!({"status": "picked_up"})).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered"})).await;
    }
    store.carrier().set(Mood::Kind);
    pass(&store, Duration::from_hours(1)).await;
    let code = store.carrier().0.lock().unwrap().bookings.values().next().unwrap().0.clone();
    let now = store.clock().run(async { Timestamp::now() }).await;
    store.tells(json!([{"id": "1", "code": code, "status": "delivered", "at": now, "collected": 125_000}])).await;
    for _ in 0..5 {
        pass(&store, Duration::from_days(1)).await;
    }
    let seen = store.seen(&parcel).await;
    let cash = store.cash_of(&parcel).await;
    assert_eq!(
        paid(&store, &order).await,
        125_000,
        "kiện {} booking {} mã {} vướng {}; tiền {} lệch {}; tin {:?}",
        seen["status"],
        seen["booking"],
        seen["tracking_code"],
        seen["problem"],
        cash["state"],
        cash["odd"],
        updates(&store).await
    );
}

#[tokio::test]
async fn mat_tra_loi_giao_o_don() {
    TestDatabase::run(async |test| mat_tra_loi_roi_da_giao(test, true).await).await.unwrap();
}

#[tokio::test]
async fn mat_tra_loi_giao_o_kien() {
    TestDatabase::run(async |test| mat_tra_loi_roi_da_giao(test, false).await).await.unwrap();
}

/// Đơn huỷ trong lúc lệnh đặt còn trên đường; hãng trả lời "không có gì để huỷ", rồi lệnh đặt tới nơi mà câu trả lời của nó mất.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn huy_luc_dang_dat_mat_tra_loi() {
    TestDatabase::run(async |test| {
        let (store, script) = gated::store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        *script.hold_book.lock().unwrap() = true;
        *script.lose_book.lock().unwrap() = true;
        let packing = {
            let (store, clock, order) = (store.clone(), store.clock().clone(), order.clone());
            tokio::spawn(async move { clock.run(store.pack(&order)).await })
        };
        script.sent.acquire().await.unwrap().forget();
        doing(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        *script.hold_book.lock().unwrap() = false;
        script.gate.add_permits(10);
        let parcel = packing.await.unwrap();
        *script.lose_book.lock().unwrap() = false;
        for _ in 0..3 {
            pass(&store, Duration::from_days(1)).await;
        }
        let seen = store.seen(&parcel).await;
        assert_eq!(
            store.carrier().live(),
            0,
            "kiện {} booking {} mã {} vướng {}",
            seen["status"],
            seen["booking"],
            seen["tracking_code"],
            seen["problem"]
        );
    })
    .await
    .unwrap();
}

/// Lệnh đặt đầu còn trên đường, người bấm "đặt" lần nữa thì hãng nói "đang xử lý" (409); rồi lệnh đầu thành công.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_lenh_dat_chong_nhau() {
    TestDatabase::run(async |test| {
        let (store, script) = gated::store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        *script.hold_book.lock().unwrap() = true;
        let packing = {
            let (store, clock, order) = (store.clone(), store.clock().clone(), order.clone());
            tokio::spawn(async move { clock.run(store.pack(&order)).await })
        };
        script.sent.acquire().await.unwrap().forget();
        *script.refuse_next_book.lock().unwrap() = true;
        let uri = format!("/shipping/parcels?order_id={}", id(&order));
        let (_, page) = call(&store, "boss", "GET", &uri, None).await;
        let parcel = page["data"][0].clone();
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        call(&store, "boss", "POST", &format!("{uri}/book"), None).await;
        *script.hold_book.lock().unwrap() = false;
        script.gate.add_permits(10);
        packing.await.unwrap();
        let seen = store.seen(&parcel).await;
        ok(&store, "boss", "POST", &format!("{uri}/cancel"), Some(json!({}))).await;
        pass(&store, Duration::from_days(1)).await;
        assert_eq!(
            store.carrier().live(),
            0,
            "trước khi huỷ: booking {} mã {} vướng {}",
            seen["booking"],
            seen["tracking_code"],
            seen["problem"]
        );
    })
    .await
    .unwrap();
}

/// Hãng nhận đặt mà câu trả lời mất; lần hỏi lại bị chính module từ chối (nơi gửi vừa bị bỏ); người huỷ kiện.
#[tokio::test]
async fn mat_tra_loi_roi_tu_choi_roi_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        store.carrier().set(Mood::LostAnswer);
        let parcel = store.pack(&order).await;
        store.carrier().set(Mood::Kind);
        let sender = format!("/shipping/senders/{}", root(&store).as_uuid());
        ok(&store, "boss", "PUT", &sender, Some(json!({"sender": null}))).await;
        pass(&store, Duration::from_mins(20)).await;
        let seen = store.seen(&parcel).await;
        let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
        ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
        pass(&store, Duration::from_days(1)).await;
        assert_eq!(
            store.carrier().live(),
            0,
            "trước khi huỷ: booking {} vướng {}; sau: {}",
            seen["booking"],
            seen["problem"],
            store.seen(&parcel).await["booking"]
        );
    })
    .await
    .unwrap();
}

/// Một hãng treo (không trả lời, không lỗi): tiền của kiện khác, đã báo mà chưa vào đơn, có được làm nốt không.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hang_treo_chan_tien_kien_khac() {
    TestDatabase::run(async |test| {
        use crate::entity::{Cash, cash_state};
        let (store, script) = gated::store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, other) = store.packed(&store.own, &pan).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&other, json!({"status": "delivered", "collected_minor": 130_000})).await;
        let tenant = store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<Cash>().set(Cash::STATE, cash_state::TO_RECORD.to_owned());
        update.set(Cash::PAYMENT_ID, None).exec().await.unwrap();
        write.commit().await.unwrap();
        // Kiện ở hãng: lần đầu im, sau đó treo.
        store.carrier().set(Mood::Down);
        store.packed(&store.fake, &pan).await;
        *script.hold_book.lock().unwrap() = true;
        store.app.clock().advance(Duration::from_mins(20));
        let working = {
            let (store, clock) = (store.clone(), store.clock().clone());
            tokio::spawn(async move { clock.run(drain(&store)).await })
        };
        script.sent.acquire().await.unwrap().forget();
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        let state = store.cash_of(&other).await["state"].clone();
        script.gate.add_permits(1000);
        working.await.unwrap();
        assert_eq!(state, "recorded", "job đứng chờ hãng, chưa tới phần tiền");
    })
    .await
    .unwrap();
}

/// Đơn đã được bấm giao ở màn hình đơn, rồi mới lập kiện qua hãng: hãng có được nhờ gì không, có ai biết không.
#[tokio::test]
async fn lap_kien_sau_khi_bam_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        doing(&store, &order, "ship", json!({})).await;
        let parcel = store.pack(&order).await;
        pass(&store, Duration::from_days(1)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!(
            store.carrier().live(),
            1,
            "kiện {} booking {} vướng {}",
            seen["status"],
            seen["booking"],
            seen["problem"]
        );
    })
    .await
    .unwrap();
}

/// Đơn trả trước: người bấm nhầm "hàng về", rồi hãng báo đã giao. Kiện đóng rồi, nhưng có ai biết không.
#[tokio::test]
async fn hang_giao_kien_da_dong() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        let pay = json!({"key": "b", "method": "bank_transfer", "amount_minor": 125_000, "reference": "GD"});
        doing(&store, &order, "payments", pay).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "returned", "restock": true})).await;
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        store.tells(tin("1", &parcel["tracking_code"], "delivered", "2026-12-20T09:00:00Z", None)).await;
        pass(&store, Duration::from_days(1)).await;
        let seen = store.seen(&parcel).await;
        assert_ne!(
            seen["problem"],
            Value::Null,
            "đơn {}, kho {:?}, hành trình {:?}, tin {:?}",
            store.order_seen(&order).await["status"],
            store.stock_of(&pan).await,
            store.journey(&parcel).await,
            updates(&store).await
        );
    })
    .await
    .unwrap();
}

/// Người đối soát đã đóng khoản lệch; hãng nhắc lại đúng con số lệch đó ở một tin khác.
#[tokio::test]
async fn dong_roi_lai_nhac() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        let code = &parcel["tracking_code"];
        store.tells(tin("1", code, "delivered", "2026-12-20T09:00:00Z", Some(125_000))).await;
        store.tells(tin("2", code, "delivered", "2026-12-20T09:00:00Z", Some(120_000))).await;
        let cash = store.cash_of(&parcel).await;
        assert_eq!(cash["odd"], true);
        let uri = format!("/shipping/collections/{}/check", id(&cash));
        ok(&store, "boss", "POST", &uri, Some(json!({"note": "đã hỏi hãng"}))).await;
        assert_eq!(store.cash_of(&parcel).await["odd"], false);
        store.tells(tin("3", code, "delivered", "2026-12-20T09:00:00Z", Some(120_000))).await;
        assert_eq!(store.cash_of(&parcel).await["odd"], false);
    })
    .await
    .unwrap();
}

/// Mười hai người cùng ghi tiền một kiện, hai con số khác nhau, lẫn với hãng báo: đúng một khoản.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dung_cung_ghi_tien() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, 20).await;
        for _ in 0..5 {
            let (order, parcel) = store.packed(&store.fake, &pan).await;
            store.app.clock().advance(Duration::from_hours(1));
            store.say(&parcel, json!({"status": "delivered"})).await;
            let cash = store.cash_of(&parcel).await;
            let now = store.clock().run(async { Timestamp::now() }).await;
            let hook = store.hook().await;
            let tasks: Vec<_> = (0..12)
                .map(|turn| {
                    let (store, clock) = (store.clone(), store.clock().clone());
                    let (cash, parcel, hook) = (cash.clone(), parcel.clone(), hook.clone());
                    tokio::spawn(async move {
                        clock.run(async {
                            let sum = if turn % 2 == 0 { 125_000 } else { 100_000 };
                            if turn % 3 == 0 {
                                let news = json!([{"id": format!("{}-{turn}", id(&parcel)), "code": parcel["tracking_code"], "status": "", "at": now, "collected": sum}]);
                                send(&store, &hook, store.default_tenant().id(), &news).await.0
                            } else {
                                let uri = format!("/shipping/collections/{}/record", id(&cash));
                                call(&store, "boss", "POST", &uri, Some(json!({"collected_minor": sum}))).await.0
                            }
                        }).await
                    })
                })
                .collect();
            for task in tasks {
                assert!(task.await.unwrap().as_u16() < 500);
            }
            pass(&store, Duration::from_mins(20)).await;
            let seen = store.order_seen(&order).await;
            assert_eq!(seen["payments"].as_array().unwrap().len(), 1, "{}", seen["payments"]);
            let cash = store.cash_of(&parcel).await;
            assert_eq!(cash["state"], "recorded");
            assert_eq!(minor(&cash, "collected_minor"), paid(&store, &order).await);
        }
        assert_eq!(audit(&store).await, 5);
    })
    .await
    .unwrap();
}

#[cfg(test)]
mod storage {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

/// Dòng "giao hụt" phải nêu lúc nào: không thì file cũ nhập lại hôm sau thành một lần hụt nữa.
#[tokio::test]
async fn nhap_lai_file_hom_sau() {
    TestDatabase::run(async |test| {
        let app = people(builder(test))
            .publish_users()
            .provide::<dyn storage::Storage>(Arc::new(autoxide_testkit::MemoryStorage::new()));
        let store = stock_up(app.build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        store.app.clock().set(at("2026-12-20T10:00:00Z"));
        let number = text(&parcel["number"]);
        let uri = "/api/v1/kernel/imports?importer=shipping.parcel_updates&dry_run=false";
        for (line, attempts) in [("", 0), ("2026-12-20T09:00:00Z", 1), ("2026-12-20T09:00:00Z", 1)]
        {
            let csv = format!("parcel,status,reason,at\n{number},failed,recipient_absent,{line}\n");
            let made = store.post(uri).token("boss").bytes(csv.into_bytes()).send().await.unwrap();
            assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
            drain(&store).await;
            assert_eq!(store.seen(&parcel).await["attempts"], attempts, "{line}");
            store.app.clock().advance(Duration::from_days(1));
        }
    })
    .await
    .unwrap();
}

/// Hàng đã đi mà hãng nói không có vận đơn nào: có người được báo, và không vận đơn mới nào bị đặt.
#[tokio::test]
async fn hang_di_ma_hang_khong_biet() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.carrier().set(Mood::Down);
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        store.carrier().set(Mood::Kind);
        pass(&store, Duration::from_mins(20)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!(
            (&seen["booking"], &seen["problem"]),
            (&json!("none"), &json!("shipping.not_booked"))
        );
        assert_eq!(store.carrier().live(), 0);
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered"})).await;
        assert_eq!(store.seen(&parcel).await["problem"], Value::Null);
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}
