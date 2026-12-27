//! Phản ví dụ của lượt kiểm độc lập thứ ba: hãng trả lời lỗi ở lần hỏi lại, treo, trả lời chậm; đơn sửa, đơn huỷ trong lúc đó.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundRequest, InboundWebhook};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use tokio::sync::Semaphore;

use super::carrier::{FakeCarrier, Mood};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, CarrierUpdate,
    MessageCheck, QuoteRequest,
};

const EXPIRED: &str = "fake.token_expired";
const RUNNING: &str = "fake.in_progress";

/// Câu trả lời hỏng mà test bảo hãng nói.
#[derive(Clone, Copy, PartialEq)]
enum Say {
    Nothing,
    Forbidden,
    Conflict,
    /// Im với kiện nằm trong `hung`.
    Hang,
}

struct Script {
    inner: Arc<FakeCarrier>,
    book: Mutex<Say>,
    find: Mutex<Say>,
    cancel: Mutex<Say>,
    hung: Mutex<Vec<Uuid>>,
    hold_find: Mutex<bool>,
    sent: Semaphore,
    gate: Semaphore,
    asked: AtomicUsize,
    to: Mutex<Vec<String>>,
}

impl Script {
    fn set(one: &Mutex<Say>, say: Say) {
        *one.lock().unwrap() = say;
    }
    async fn wrong(&self, one: &Mutex<Say>, id: Uuid) -> Result<(), Error> {
        let say = *one.lock().unwrap();
        match say {
            Say::Nothing => Ok(()),
            Say::Forbidden => Err(Error::forbidden(EXPIRED, "The token expired.")),
            Say::Conflict => Err(Error::conflict(RUNNING, "The same request is running.")),
            Say::Hang => {
                let hung = self.hung.lock().unwrap().contains(&id);
                if hung { Err(Error::unavailable(EXPIRED, "No answer.")) } else { Ok(()) }
            }
        }
    }
}

#[autoxide_kernel::async_trait]
impl Carrier for Script {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn title(&self) -> &'static str {
        "Hãng G"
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
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.wrong(&self.book, parcel.parcel_id).await?;
        self.to.lock().unwrap().push(parcel.to.line.clone());
        self.inner.book(tenant, parcel).await
    }
    async fn find(
        &self,
        tenant: &TenantContext,
        booking: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        if *self.hold_find.lock().unwrap() {
            self.sent.add_permits(1);
            self.gate.acquire().await.unwrap().forget();
        }
        self.wrong(&self.find, booking.parcel_id).await?;
        self.inner.find(tenant, booking).await
    }
    async fn cancel(&self, tenant: &TenantContext, booking: BookingRef<'_>) -> Result<(), Error> {
        self.wrong(&self.cancel, booking.parcel_id).await?;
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

struct Plug(Arc<Script>);

impl Module for Plug {
    fn manifest(&self) -> Manifest {
        Manifest::new("fake_carrier", "A scripted carrier.")
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Carrier>(self.0.clone())
    }
}

async fn scripted(test: &TestDatabase) -> (Arc<Store>, Arc<Script>) {
    let inner = Arc::new(FakeCarrier::default());
    let script = Arc::new(Script {
        inner: inner.clone(),
        book: Mutex::new(Say::Nothing),
        find: Mutex::new(Say::Nothing),
        cancel: Mutex::new(Say::Nothing),
        hung: Mutex::new(Vec::new()),
        hold_find: Mutex::new(false),
        sent: Semaphore::new(0),
        gate: Semaphore::new(0),
        asked: AtomicUsize::new(0),
        to: Mutex::new(Vec::new()),
    });
    let builder = depended(TestApp::builder(test))
        .provide::<FakeCarrier>(inner)
        .module(Plug(script.clone()))
        .module(crate::module());
    let store = Arc::new(stock_up(people(builder).build().await.unwrap()).await);
    born_earlier(&store).await;
    (store, script)
}

fn told(store: &Store, kind: &str) -> usize {
    let sent = store.api::<FakeNotifier>().unwrap().sent();
    sent.into_iter().filter(|one| one.kind == kind).count()
}

async fn order_does(store: &Store, order: &Value, what: &str, body: Value) {
    ok(store, "boss", "POST", &format!("/orders/{}/{what}", id(order)), Some(body)).await;
}

/// Câu trả lời của lần đặt đầu mất (vận đơn đã có ở hãng), lần hỏi lại hãng nói `say`; rồi người huỷ kiện.
async fn mat_roi_hoi_lai_roi_huy(test: &TestDatabase, say: Say) {
    let (store, script) = scripted(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    script.inner.set(Mood::LostAnswer);
    let (_, parcel) = store.packed(&store.fake, &pan).await;
    assert_eq!((&parcel["booking"], script.inner.live()), (&json!("to_book"), 1));
    script.inner.set(Mood::Kind);
    Script::set(&script.book, say);
    pass(&store, Duration::from_mins(20)).await;
    let mid = store.seen(&parcel).await;
    Script::set(&script.book, Say::Nothing);
    let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
    ok(&store, "boss", "POST", &uri, Some(json!({}))).await;
    pass(&store, Duration::from_days(1)).await;
    let seen = store.seen(&parcel).await;
    assert_eq!(
        script.inner.live(),
        0,
        "vận đơn còn sống ở hãng; giữa chừng {} {}; cuối {} {} {}",
        mid["booking"],
        mid["problem"],
        seen["status"],
        seen["booking"],
        seen["problem"]
    );
}

#[tokio::test]
async fn forbidden_quen_van_don() {
    TestDatabase::run(async |test| mat_roi_hoi_lai_roi_huy(test, Say::Forbidden).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn dang_xu_ly_quen_van_don() {
    TestDatabase::run(async |test| mat_roi_hoi_lai_roi_huy(test, Say::Conflict).await)
        .await
        .unwrap();
}

/// Như trên, nhưng hãng tới lấy, giao, thu tiền rồi báo.
async fn mat_roi_hoi_lai_roi_giao(test: &TestDatabase, say: Say) {
    let (store, script) = scripted(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    script.inner.set(Mood::LostAnswer);
    let (order, parcel) = store.packed(&store.fake, &pan).await;
    script.inner.set(Mood::Kind);
    Script::set(&script.book, say);
    pass(&store, Duration::from_mins(20)).await;
    Script::set(&script.book, Say::Nothing);
    store.say(&parcel, json!({"status": "picked_up"})).await;
    pass(&store, Duration::from_mins(20)).await;
    let code = script.inner.0.lock().unwrap().bookings[&uuid(&id(&parcel))].0.clone();
    store.tells(json!([{"id": "1", "code": code, "status": "delivered", "at": "2026-12-20T09:00:00Z", "collected": 125_000}])).await;
    let before = told(&store, "shipping.parcel_problem");
    for _ in 0..5 {
        pass(&store, Duration::from_days(1)).await;
    }
    let seen = store.seen(&parcel).await;
    let paid = minor(&store.order_seen(&order).await["amounts"], "paid_minor");
    let (_, kept) = call(&store, "boss", "GET", "/shipping/updates", None).await;
    assert_eq!(
        (&seen["status"], paid),
        (&json!("delivered"), 125_000),
        "booking {} problem {} báo vướng {before}→{}; {kept}",
        seen["booking"],
        seen["problem"],
        told(&store, "shipping.parcel_problem")
    );
}

#[tokio::test]
async fn forbidden_mat_tien() {
    TestDatabase::run(async |test| mat_roi_hoi_lai_roi_giao(test, Say::Forbidden).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn dang_xu_ly_mat_tien() {
    TestDatabase::run(async |test| mat_roi_hoi_lai_roi_giao(test, Say::Conflict).await)
        .await
        .unwrap();
}

/// Câu trả lời đặt mất, nhân viên bấm đã giao; lúc TÌM thì hãng nói `Forbidden` một lần (hợp đồng: chỉ validation / conflict là "không", còn lại hỏi lại sau).
#[tokio::test]
async fn tim_forbidden_da_giao() {
    TestDatabase::run(async |test| {
        let (store, script) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        script.inner.set(Mood::LostAnswer);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered"})).await;
        script.inner.set(Mood::Kind);
        Script::set(&script.find, Say::Forbidden);
        pass(&store, Duration::from_mins(20)).await;
        Script::set(&script.find, Say::Nothing);
        let code = script.inner.0.lock().unwrap().bookings[&uuid(&id(&parcel))].0.clone();
        store.tells(json!([{"id": "1", "code": code, "status": "delivered", "at": "2026-12-20T04:00:00Z", "collected": 125_000}])).await;
        for _ in 0..5 {
            pass(&store, Duration::from_days(1)).await;
        }
        let seen = store.seen(&parcel).await;
        let paid = minor(&store.order_seen(&order).await["amounts"], "paid_minor");
        assert_eq!(paid, 125_000, "booking {} problem {} báo {}", seen["booking"], seen["problem"], told(&store, "shipping.parcel_problem"));
    })
    .await
    .unwrap();
}

/// Hãng chưa từng nhận lệnh đặt (im); đơn huỷ; hãng nói không huỷ được; rồi hãng sống lại: không được đặt vận đơn MỚI cho đơn đã huỷ.
#[tokio::test]
async fn dat_moi_cho_don_da_huy() {
    TestDatabase::run(async |test| {
        let (store, script) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        // Lượt đầu ngày hôm nay đã qua.
        pass(&store, Duration::from_mins(1)).await;
        script.inner.set(Mood::Down);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(script.inner.live(), 0);
        script.inner.set(Mood::Kind);
        Script::set(&script.cancel, Say::Conflict);
        order_does(&store, &order, "cancel", json!({"reason": "buyer_asked"})).await;
        drain(&store).await;
        let mid = store.seen(&parcel).await;
        Script::set(&script.cancel, Say::Nothing);
        store.app.clock().advance(Duration::from_mins(20));
        drain(&store).await;
        let seen = store.seen(&parcel).await;
        assert_eq!(
            script.inner.live(),
            0,
            "vận đơn mới cho đơn đã huỷ (từng đặt {}); giữa {} {}; cuối {} {} {}",
            script.asked.load(Ordering::SeqCst),
            mid["booking"],
            mid["problem"],
            seen["status"],
            seen["booking"],
            seen["problem"]
        );
    })
    .await
    .unwrap();
}

/// Đơn trả trước, đã gói, tiền bị đòi lại nên đơn không cho hàng đi: "đơn trả trước còn nợ thì chưa ai bị coi là trễ".
#[tokio::test]
async fn tra_truoc_con_no_da_goi_bao_tre() {
    TestDatabase::run(async |test| {
        let (store, _) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let fast = service_body(root(&store).as_uuid(), "Trong ngày", "own");
        let fast = id(&ok(&store, "boss", "POST", "/shipping/services", Some(fast)).await);
        let today = json!({"rates": [{"fee_minor": 30_000, "min_days": 0, "max_days": 0}]});
        ok(&store, "boss", "POST", &format!("/shipping/services/{fast}/tariffs"), Some(today))
            .await;
        store.app.clock().set(at("2026-12-20T13:00:00Z"));
        let (order, parcel) = store.unpaid_again(&fast, &pan).await;
        store.app.clock().set(at("2026-12-21T00:30:00Z"));
        pass(&store, Duration::from_mins(41)).await;
        let seen = store.order_seen(&order).await;
        assert_eq!(store.seen(&parcel).await["status"], "waiting");
        let mails = store.api::<FakeMailer>().unwrap().to("ada@example.com");
        let late = mails.iter().filter(|mail| mail.subject.contains("muộn")).count();
        assert_eq!(
            (late, told(&store, "shipping.parcel_overdue")),
            (0, 0),
            "đơn {} {} nợ {}",
            seen["status"],
            seen["payment_status"],
            seen["amounts"]["due_minor"]
        );
    })
    .await
    .unwrap();
}

/// Đang tìm vận đơn (hãng trả lời chậm) thì nhân viên ghi hàng về và đóng đơn; rồi hãng nói "không có": kiện đã đóng có vướng mãi không.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tim_cham_kien_da_dong() {
    TestDatabase::run(async |test| {
        let (store, script) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        script.inner.set(Mood::Down);
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        script.inner.set(Mood::Kind);
        *script.hold_find.lock().unwrap() = true;
        store.app.clock().advance(Duration::from_mins(20));
        let working = {
            let (store, clock) = (store.clone(), store.clock().clone());
            tokio::spawn(async move { clock.run(drain(&store)).await })
        };
        script.sent.acquire().await.unwrap().forget();
        store.say(&parcel, json!({"status": "returned", "restock": true})).await;
        *script.hold_find.lock().unwrap() = false;
        script.gate.add_permits(100);
        working.await.unwrap();
        for _ in 0..3 {
            pass(&store, Duration::from_days(1)).await;
        }
        let seen = store.seen(&parcel).await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let close =
            call(&store, "boss", "POST", &format!("{uri}/close"), Some(json!({"note": "xong"})))
                .await;
        call(&store, "boss", "POST", &format!("{uri}/retry"), None).await;
        let after = store.seen(&parcel).await;
        assert_eq!(
            after["problem"],
            Value::Null,
            "trước {} settled {}; close {} {}",
            seen["problem"],
            seen["settled"],
            close.0,
            close.1["code"]
        );
    })
    .await
    .unwrap();
}

/// Gõ mã rồi xoá mã.
#[tokio::test]
async fn xoa_ma_go_tay() {
    TestDatabase::run(async |test| {
        let (store, script) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": order["id"], "tracking_code": "NHAM"});
        let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        ok(&store, "boss", "PATCH", &uri, Some(json!({"tracking_code": ""}))).await;
        let seen = store.seen(&parcel).await;
        let book = call(&store, "boss", "POST", &format!("{uri}/book"), None).await;
        pass(&store, Duration::from_mins(20)).await;
        let after = store.seen(&parcel).await;
        let asked = script.asked.load(Ordering::SeqCst);
        assert!(
            seen["booking"] != "booked" && asked > 0,
            "kiện {} mã {}; bấm đặt: {} rồi {} {}; hãng được hỏi {asked} lần",
            seen["booking"],
            seen["tracking_code"],
            book.0,
            after["booking"],
            after["tracking_code"]
        );
    })
    .await
    .unwrap();
}

/// Hãng từ chối vì địa chỉ; người sửa ở đơn rồi bấm đặt lại ngay (event sửa đơn chưa kịp tới): xã của kiện (thống kê) phải theo đơn.
#[tokio::test]
async fn xa_cua_kien_sau_khi_dat_lai() {
    use crate::entity::Parcel;
    TestDatabase::run(async |test| {
        let (store, script) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        Script::set(&script.book, Say::Conflict);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        drain(&store).await;
        // Danh mục giả chỉ có một xã: coi như kiện được lập với xã cũ khác.
        let write = store.default_tenant().db().begin_write().await.unwrap();
        let update = write.update::<Parcel>().set(Parcel::COMMUNE_CODE, Some("99999".to_owned()));
        update.filter(Parcel::ID.eq(uuid(&id(&parcel)))).exec().await.unwrap();
        write.commit().await.unwrap();
        Script::set(&script.book, Say::Nothing);
        let to = json!({"address": {"recipient_name": "A", "recipient_phone": "0912345678", "province_code": "01", "commune_code": "00004", "line": "MOI"}});
        ok(&store, "boss", "PATCH", &format!("/orders/{}", id(&order)), Some(to)).await;
        ok(&store, "boss", "POST", &format!("/shipping/parcels/{}/book", id(&parcel)), None).await;
        pass(&store, Duration::from_days(1)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["commune_code"], &seen["problem"]), (&json!("00004"), &Value::Null));
    })
    .await
    .unwrap();
}

/// Hãng treo với đúng ba kiện đầu; kiện thứ tư không có gì sai mà không bao giờ tới lượt?
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ba_kien_treo_chan_mai() {
    TestDatabase::run(async |test| {
        let (store, script) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        script.inner.set(Mood::Down);
        let mut all = Vec::new();
        for _ in 0..4 {
            all.push(store.packed(&store.fake, &pan).await.1);
        }
        script.inner.set(Mood::Kind);
        *script.hung.lock().unwrap() = all[..3].iter().map(|one| uuid(&id(one))).collect();
        Script::set(&script.book, Say::Hang);
        for _ in 0..2 {
            store.app.clock().advance(Duration::from_mins(20));
            drain(&store).await;
        }
        let seen = store.seen(&all[3]).await;
        assert_eq!(seen["booking"], "booked", "hai lượt job, kiện lành vẫn {}", seen["booking"]);
    })
    .await
    .unwrap();
}

/// Kiện đã đóng (hàng về), hãng chỉ báo tiền: có ai được nhắc không.
#[tokio::test]
async fn chi_bao_tien_kien_da_ve() {
    TestDatabase::run(async |test| {
        let (store, _) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "returned", "restock": true})).await;
        drain(&store).await;
        store.tells(json!([{"id": "1", "code": parcel["tracking_code"], "status": "", "at": "2026-12-20T03:30:00Z", "collected": 125_000}])).await;
        drain(&store).await;
        let (cash, seen) = (store.cash_of(&parcel).await, store.seen(&parcel).await);
        let order = store.order_seen(&order).await;
        assert!(cash["odd"] == true || !seen["problem"].is_null(), "cash {cash} | đơn {} {}", order["status"], order["amounts"]);
    })
    .await
    .unwrap();
}

/// Mất câu trả lời đặt, hàng đi rồi về và đơn đã đóng, hãng vẫn im; tách khách: kiện đã đóng ở khách mới có vướng mãi không.
#[tokio::test]
async fn kien_dong_vuong_sau_tach() {
    use autoxide_kernel::access::Principal;
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned));
        let app = builder(test).tenant("acme").placement("spare").principal_in("acme", "boss", boss()).publish_users().build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        born_earlier(&app).await;
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::plant(&acme).await;
        let a = tree.a.as_uuid();
        let house = json!({"code": "A", "name": "Kho A", "org_id": a});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        let pan = goods_at(&app, "CHAO", 100_000, Some(500), Some(a)).await;
        receive(&app, &house, &pan, 50).await;
        let sender = json!({"sender": {"name": "Kho A", "phone": "0900000001", "province_code": "01", "commune_code": "00004", "line": "1"}});
        ok(&app, "boss", "PUT", &format!("/shipping/senders/{a}"), Some(sender)).await;
        let fake = id(&ok(&app, "boss", "POST", "/shipping/services", Some(service_body(a, "Qua hãng", "carrier"))).await);
        ok(&app, "boss", "POST", &format!("/shipping/services/{fake}/tariffs"), Some(flat(25_000))).await;
        let carrier = app.api::<FakeCarrier>().unwrap();
        carrier.set(Mood::LostAnswer);
        let mut parcels = Vec::new();
        for _ in 0..2 {
            let order = order_at(&app, "boss", &Uuid::now_v7().to_string(), a, &fake, &[(&pan, 1)]).await;
            let body = json!({"order_id": order["id"]});
            parcels.push(ok(&app, "boss", "POST", "/shipping/parcels", Some(body)).await);
        }
        carrier.set(Mood::Down);
        app.clock().advance(Duration::from_mins(1));
        let say = |parcel: &Value| format!("/shipping/parcels/{}/status", id(parcel));
        for parcel in &parcels {
            ok(&app, "boss", "POST", &say(parcel), Some(json!({"status": "picked_up"}))).await;
        }
        ok(&app, "boss", "POST", &say(&parcels[0]), Some(json!({"status": "returned", "restock": true}))).await;
        drain(&app).await;
        let north = app.split_tenant("acme", tree.a, "north", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        carrier.set(Mood::Kind);
        pass(&app, Duration::from_mins(20)).await;
        let see = async |parcel: &Value| ok(&app, "north", "GET", &format!("/shipping/parcels/{}", id(parcel)), None).await;
        let going = see(&parcels[1]).await;
        for _ in 0..3 {
            pass(&app, Duration::from_days(1)).await;
        }
        let uri = format!("/shipping/parcels/{}", id(&parcels[0]));
        let close = call(&app, "north", "POST", &format!("{uri}/close"), Some(json!({"note": "xong"}))).await;
        call(&app, "north", "POST", &format!("{uri}/retry"), None).await;
        let (closed, later) = (see(&parcels[0]).await, see(&parcels[1]).await);
        assert_eq!(closed["problem"], Value::Null, "settled {} booking {}; close {} {}; kiện đang đi: {} → {}", closed["settled"], closed["booking"], close.0, close.1["code"], going["problem"], later["problem"]);
    })
    .await
    .unwrap();
}

/// Lưu lại đơn với đúng địa chỉ cũ (form gửi cả trang): không có gì đổi thì không được báo là hãng cầm địa chỉ cũ.
#[tokio::test]
async fn luu_lai_dia_chi_y_nguyen() {
    TestDatabase::run(async |test| {
        let (store, _) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        let same = json!({"address": {"recipient_name": "Ada Example", "recipient_phone": "0912345678", "province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"}});
        ok(&store, "boss", "PATCH", &format!("/orders/{}", id(&order)), Some(same)).await;
        drain(&store).await;
        assert_eq!(store.seen(&parcel).await["problem"], Value::Null);
    })
    .await
    .unwrap();
}

/// Đối chứng: hãng trả lời bình thường.
#[tokio::test]
async fn doi_chung_binh_thuong() {
    TestDatabase::run(async |test| {
        let (store, script) = scripted(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        script.inner.set(Mood::LostAnswer);
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        script.inner.set(Mood::Kind);
        store.app.clock().advance(Duration::from_hours(1));
        store.say(&parcel, json!({"status": "delivered"})).await;
        pass(&store, Duration::from_mins(20)).await;
        let seen = store.seen(&parcel).await;
        store.tells(json!([{"id": "1", "code": seen["tracking_code"], "status": "delivered", "at": "2026-12-20T04:00:00Z", "collected": 125_000}])).await;
        drain(&store).await;
        assert_eq!(minor(&store.order_seen(&order).await["amounts"], "paid_minor"), 125_000);
        assert_eq!(script.asked.load(Ordering::SeqCst), 1);
        audit(&store).await;
    })
    .await
    .unwrap();
}
