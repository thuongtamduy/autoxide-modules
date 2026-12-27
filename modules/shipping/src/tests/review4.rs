//! Phản ví dụ của lượt kiểm độc lập thứ hai: phí giao, lời hẹn ngày giao, thông báo, hợp đồng API.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use autoxide_address::api::testing::FakeAdministrativeUnits;
use autoxide_address::api::{Address, AddressInput, AdministrativeUnit, UnitMapping};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierMessage, CarrierQuote,
    CarrierUpdate, QuoteRequest, Shipping,
};

/// Hà Nội có hai xã; `merged`: tỉnh 79 đã sáp nhập, không còn hiệu lực.
struct Units {
    all: FakeAdministrativeUnits,
    left: FakeAdministrativeUnits,
    merged: AtomicBool,
}

impl Units {
    fn new() -> Self {
        let left = || {
            FakeAdministrativeUnits::new()
                .province("01", "Ha Noi")
                .commune("00004", "Phuong Ba Dinh", "01")
                .commune("00008", "Xa Xa", "01")
        };
        let all = left().province("79", "TP HCM").commune("26734", "Phuong Sai Gon", "79");
        Units { all, left: left(), merged: AtomicBool::new(false) }
    }
    fn now(&self) -> &FakeAdministrativeUnits {
        if self.merged.load(Ordering::SeqCst) { &self.left } else { &self.all }
    }
}

#[autoxide_kernel::async_trait]
impl AdministrativeUnits for Units {
    async fn provinces(&self, c: &str, d: Option<&str>) -> Result<Vec<AdministrativeUnit>, Error> {
        self.now().provinces(c, d).await
    }
    async fn communes(
        &self,
        c: &str,
        p: &str,
        d: Option<&str>,
    ) -> Result<Vec<AdministrativeUnit>, Error> {
        self.now().communes(c, p, d).await
    }
    async fn replacements(
        &self,
        a: &str,
        b: &str,
        c: Option<&str>,
        d: Option<&str>,
    ) -> Result<Vec<UnitMapping>, Error> {
        self.now().replacements(a, b, c, d).await
    }
    async fn validate(
        &self,
        i: AddressInput,
        f: &str,
        d: Option<&str>,
    ) -> Result<Result<Address, Vec<FieldError>>, Error> {
        self.now().validate(i, f, d).await
    }
}

/// Hãng lạ: `treo` không bao giờ trả lời; mã dịch vụ khác nói con số trả về.
struct Odd;

#[autoxide_kernel::async_trait]
impl Carrier for Odd {
    fn name(&self) -> &'static str {
        "odd"
    }
    fn title(&self) -> &'static str {
        "Hãng Lạ"
    }
    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }
    async fn quote(
        &self,
        _: &TenantContext,
        ask: QuoteRequest<'_>,
    ) -> Result<Option<CarrierQuote>, Error> {
        Ok(Some(match ask.service.unwrap_or_default() {
            "treo" => std::future::pending().await,
            "lon" => CarrierQuote::new(i64::MAX).within_days(1, 2),
            "nguoc" => CarrierQuote::new(1000).within_days(5, 1),
            "am" => CarrierQuote::new(1000).within_days(-1, 3),
            "xa" => CarrierQuote::new(1000).within_days(1, i32::MAX),
            _ => CarrierQuote::new(1000),
        }))
    }
    async fn book(&self, _: &TenantContext, _: BookRequest<'_>) -> Result<CarrierBooking, Error> {
        Ok(CarrierBooking::new("ODD1".to_owned()))
    }
    async fn find(
        &self,
        _: &TenantContext,
        _: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        Ok(None)
    }
    async fn cancel(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<(), Error> {
        Ok(())
    }
    async fn label(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<CarrierLabel, Error> {
        Err(Error::internal("no"))
    }
    async fn read_webhook(
        &self,
        _: &TenantContext,
        _: CarrierMessage<'_>,
    ) -> Result<Vec<CarrierUpdate>, Error> {
        Ok(Vec::new())
    }
}

struct OddModule;
impl Module for OddModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("odd_carrier", "An odd carrier for tests.").depends_on(["shipping"])
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.require::<dyn Shipping>()?.plug_carrier(Arc::new(Odd))
    }
}

/// Như `kit::store`, với danh mục hành chính của file này và thêm hãng lạ.
async fn wide(test: &TestDatabase) -> (Store, Arc<Units>) {
    let units = Arc::new(Units::new());
    let (notifier, mailer) = (Arc::new(FakeNotifier::new()), Arc::new(FakeMailer::new()));
    let fake = Arc::new(super::carrier::FakeCarrier::default());
    let app = TestApp::builder(test)
        .provide::<dyn AdministrativeUnits>(units.clone())
        .provide::<dyn Notifier>(notifier.clone())
        .provide::<FakeNotifier>(notifier)
        .provide::<dyn Mailer>(mailer.clone())
        .provide::<FakeMailer>(mailer)
        .setting("APP_CATALOG_LAW_PACK", "none")
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", "http://localhost:8080")
        .module(content::module())
        .module(catalog::module())
        .module(customers::module())
        .module(inventory::module())
        .module(orders::module())
        .provide::<super::carrier::FakeCarrier>(fake.clone())
        .module(crate::module())
        .module(super::carrier::Connector(fake))
        .module(OddModule);
    (stock_up(people(app).build().await.unwrap()).await, units)
}

fn mails(store: &Store) -> Vec<String> {
    let mailer = store.api::<FakeMailer>().unwrap();
    let sent = mailer.to("ada@example.com").into_iter().map(|mail| mail.subject).collect();
    mailer.clear();
    sent
}

fn late(store: &Store) -> usize {
    mails(store).iter().filter(|one| one.contains("muộn")).count()
}

fn told(store: &Store, kind: &str) -> usize {
    let notifier = store.api::<FakeNotifier>().unwrap();
    let count = notifier.sent().into_iter().filter(|one| one.kind == kind).count();
    notifier.clear();
    count
}

async fn days(store: &Store, count: i64) {
    for _ in 0..count {
        pass(store, Duration::from_hours(23)).await;
    }
}

async fn zone(store: &Store, name: &str, areas: Value) -> String {
    let body = json!({"org_id": root(store).as_uuid(), "zone": {"name": name, "areas": areas}});
    id(&ok(store, "boss", "POST", "/shipping/zones", Some(body)).await)
}

async fn made(store: &Store, body: Value, tariff: Option<Value>) -> String {
    let body = json!({"org_id": root(store).as_uuid(), "service": body});
    let made = id(&ok(store, "boss", "POST", "/shipping/services", Some(body)).await);
    if let Some(tariff) = tariff {
        ok(store, "boss", "POST", &format!("/shipping/services/{made}/tariffs"), Some(tariff))
            .await;
    }
    made
}

/// Đơn do nhân viên nhập, thêm / đổi trường bằng `more`; đã xác nhận.
async fn entered(store: &Store, variant: &str, more: Value) -> Value {
    let mut body = json!({"key": Uuid::now_v7().to_string(), "org_id": root(store).as_uuid(), "name": "Ada Example", "email": "ada@example.com", "phone": "0912345678",
        "address": {"province_code": "01", "commune_code": "00004", "line": "12 Trang Tien"}, "lines": [{"variant_id": variant, "quantity": 1}],
        "shipping_method": chosen(&store.own), "payment_method": "cod"});
    for (key, value) in more.as_object().unwrap() {
        body[key] = value.clone();
    }
    let made = ok(store, "boss", "POST", "/orders", Some(body)).await;
    ok(store, "boss", "POST", &format!("/orders/{}/confirm", id(&made)), None).await;
    store.order_seen(&made).await
}

/// Người mua chuyển khoản chưa trả tiền: hàng chưa đi là vì họ, không được báo "đơn tới muộn", cửa hàng không được nhắc "gói đi". Mọi hạn để mặc định
/// (24 giờ trả tiền); giao trong ngày; đặt 20:00 tối, 08:10 sáng hôm sau.
#[tokio::test]
async fn chua_tra_tien_ma_bao_tre() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let today = json!({"rates": [{"fee_minor": 30_000, "min_days": 0, "max_days": 0}]});
        let fast = made(&store, json!({"kind": "own", "name": "Trong ngày"}), Some(today)).await;
        store.app.clock().set(at("2026-12-20T13:00:00Z"));
        let order = entered(
            &store,
            &pan,
            json!({"shipping_method": chosen(&fast), "payment_method": "bank_transfer"}),
        )
        .await;
        drain(&store).await;
        mails(&store);
        told(&store, "");
        store.app.clock().set(at("2026-12-21T00:30:00Z"));
        pass(&store, Duration::from_mins(41)).await;
        let seen = store.order_seen(&order).await;
        assert_eq!(
            (&seen["status"], &seen["payment_status"]),
            (&json!("confirmed"), &json!("unpaid"))
        );
        let body = json!({"order_id": order["id"]});
        refused(
            &store,
            "boss",
            "POST",
            "/shipping/parcels",
            Some(body),
            (409, "shipping.order_not_paid"),
        )
        .await;
        assert_eq!(
            (late(&store), told(&store, "shipping.order_overdue")),
            (0, 0),
            "(thư trễ cho người mua, nhắc cửa hàng gói)"
        );
    })
    .await
    .unwrap();
}

/// ... và lần báo sai đó tiêu mất lần báo thật: trả tiền rồi, cửa hàng quên gói, không ai được báo nữa.
#[tokio::test]
async fn bao_sai_nuot_mat_lan_bao_that() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let hours = json!({"payment_hours": 240, "bank_instructions": "NGAN HANG VI DU"});
        ok(
            &store,
            "boss",
            "PUT",
            &format!("/orders/settings/{}", root(&store).as_uuid()),
            Some(hours),
        )
        .await;
        let order = entered(&store, &pan, json!({"payment_method": "bank_transfer"})).await;
        days(&store, 5).await;
        mails(&store);
        let sum = minor(&order["amounts"], "total_minor");
        let pay =
            json!({"key": "p", "method": "bank_transfer", "amount_minor": sum, "reference": "GD1"});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(pay)).await;
        days(&store, 10).await;
        assert_eq!(late(&store), 1, "đã trả tiền mười ngày mà hàng chưa đi");
    })
    .await
    .unwrap();
}

/// Cửa hàng bấm giao thẳng ở màn đơn, không lập kiện: quá hẹn thì người mua vẫn phải được báo.
#[tokio::test]
async fn giao_o_man_don_khong_kien() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.own, &pan).await;
        ok(&store, "boss", "POST", &format!("/orders/{}/ship", id(&order)), Some(json!({}))).await;
        drain(&store).await;
        mails(&store);
        days(&store, 8).await;
        assert_eq!(store.order_seen(&order).await["status"], "shipped");
        assert_eq!(late(&store), 1, "hẹn chậm nhất 23/12, nay 28/12");
    })
    .await
    .unwrap();
}

/// Đơn không có lời hẹn (phí gõ tay): kiện đầu hẹn D1, trễ, báo; huỷ, kiện sau hẹn D2 MỚI, trễ nữa thì phải báo.
#[tokio::test]
async fn loi_hen_moi_cua_kien_sau() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order =
            entered(&store, &pan, json!({"shipping_method": null, "shipping_fee_minor": 10_000}))
                .await;
        let body = || Some(json!({"order_id": order["id"], "service_id": store.own}));
        let first = ok(&store, "boss", "POST", "/shipping/parcels", body()).await;
        assert_eq!(first["expected_to"], "2026-12-23");
        days(&store, 5).await;
        assert_eq!(late(&store), 1);
        ok(
            &store,
            "boss",
            "POST",
            &format!("/shipping/parcels/{}/cancel", id(&first)),
            Some(json!({})),
        )
        .await;
        let second = ok(&store, "boss", "POST", "/shipping/parcels", body()).await;
        assert_ne!(second["expected_to"], first["expected_to"]);
        drain(&store).await;
        mails(&store);
        days(&store, 8).await;
        assert_eq!(late(&store), 1, "hẹn lại tới {}", second["expected_to"]);
    })
    .await
    .unwrap();
}

/// Người mua xem lại đơn vừa đặt: lời hẹn phải còn đó, trước khi có kiện.
#[tokio::test]
async fn xem_lai_loi_hen() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let cart = ok(&store, "", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        // 5 ngày, để không trùng với `expires_at` (72 giờ).
        let five = json!({"rates": [{"fee_minor": 30_000, "min_days": 5, "max_days": 5}]});
        let five = made(&store, json!({"kind": "own", "name": "Năm ngày"}), Some(five)).await;
        let body = json!({"checkout_key": "k1", "cart_key": cart["cart_key"], "expected_total_minor": 130_000, "name": "Ada Example", "email": "ada@example.com",
            "phone": "0912 345 678", "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_method": chosen(&five), "payment_method": "cod"});
        let placed = ok(&store, "", "POST", "/orders/checkout", Some(body)).await;
        let key = json!({"number": placed["order"]["number"], "access_key": placed["access_key"]});
        let sale = ok(&store, "", "POST", "/orders/guest/view", Some(key.clone())).await;
        let way = ok(&store, "", "POST", "/shipping/guest/view", Some(key)).await;
        let staff = store.order_seen(&placed["order"]).await;
        let has = |one: &Value| one.to_string().contains("2026-12-25");
        assert_eq!((has(&sale), has(&way), has(&staff)), (true, true, true), "(đơn, hành trình, màn nhân viên): {way}");
    })
    .await
    .unwrap();
}

/// Số ngày đổi mà phí không đổi giữa lúc xem và lúc bấm: câu trả lời lúc đặt nêu ngày đơn thật sự hẹn, và kiện giữ đúng ngày đó.
#[tokio::test]
async fn so_ngay_doi_luc_bam() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let cart = ok(&store, "", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        let address = json!({"province_code": "01", "commune_code": "00004", "line": "1"});
        let ask = json!({"cart_key": cart["cart_key"], "address": address, "shipping_method": chosen(&store.own)});
        let quote = ok(&store, "", "POST", "/orders/checkout/quote", Some(ask)).await;
        assert_eq!(quote["shipping_methods"][0]["max_days"], 3);
        store.app.clock().advance(Duration::from_mins(1));
        let slow = json!({"rates": [{"fee_minor": 30_000, "min_days": 10, "max_days": 20}]});
        ok(&store, "boss", "POST", &format!("/shipping/services/{}/tariffs", store.own), Some(slow)).await;
        let body = json!({"checkout_key": "k1", "cart_key": cart["cart_key"], "expected_total_minor": 130_000, "name": "Ada Example", "email": "ada@example.com",
            "phone": "0912 345 678", "address": address, "shipping_method": chosen(&store.own), "payment_method": "cod"});
        let placed = ok(&store, "", "POST", "/orders/checkout", Some(body)).await;
        let order = &placed["order"];
        assert_eq!((&order["promised_from"], &order["promised_by"]), (&json!("2026-12-30"), &json!("2027-01-09")));
        ok(&store, "boss", "POST", &format!("/orders/{}/confirm", id(order)), None).await;
        assert_eq!(store.pack(order).await["expected_to"], "2027-01-09");
    })
    .await
    .unwrap();
}

/// Đã đặt vận đơn rồi mới sửa địa chỉ ở đơn: hãng còn giữ địa chỉ cũ, phải có người biết.
#[tokio::test]
async fn sua_dia_chi_sau_khi_dat_van_don() {
    TestDatabase::run(async |test| {
        let (store, _) = wide(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(parcel["booking"], "booked");
        let mut far = json!({"address": {"recipient_name": "Người Khác", "recipient_phone": "0912345678", "province_code": "01", "commune_code": "00008", "line": "9"}});
        let uri = format!("/orders/{}", id(&order));
        ok(&store, "boss", "PATCH", &uri, Some(far.clone())).await;
        drain(&store).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["problem"], &seen["commune_code"]), (&json!("shipping.address_changed"), &json!("00008")));
        assert_eq!(told(&store, "shipping.parcel_problem"), 1);
        // Sửa ở trang của hãng rồi ghi lại: hết vướng. Sửa đơn lần nữa: lại vướng. Huỷ, gói lại: hãng nhận địa chỉ mới.
        let mine = format!("/shipping/parcels/{}", id(&parcel));
        let fixed = ok(&store, "boss", "PATCH", &mine, Some(json!({"carrier_has_address": true}))).await;
        assert_eq!(fixed["problem"], Value::Null);
        far["address"]["line"] = json!("10");
        store.app.clock().advance(Duration::from_mins(1));
        ok(&store, "boss", "PATCH", &uri, Some(far)).await;
        drain(&store).await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.address_changed");
        ok(&store, "boss", "POST", &format!("{mine}/cancel"), Some(json!({}))).await;
        let again = store.pack(&order).await;
        assert_eq!(again["problem"], Value::Null);
        // Hàng ghi chú thì không phải là địa chỉ.
        ok(&store, "boss", "PATCH", &uri, Some(json!({"staff_note": "gọi trước"}))).await;
        drain(&store).await;
        assert_eq!(store.seen(&again).await["problem"], Value::Null);
    })
    .await
    .unwrap();
}

/// Tỉnh trong vùng hết hiệu lực (sáp nhập): trang chính sách phải còn, nơi đó không có tên.
#[tokio::test]
async fn trang_chinh_sach_sau_sap_nhap() {
    TestDatabase::run(async |test| {
        let (store, units) = wide(test).await;
        let south =
            zone(&store, "Phía nam", json!([{"province_code": "79", "commune_code": "26734"}]))
                .await;
        let rates =
            json!({"rates": [{"zone_id": south, "fee_minor": 1, "min_days": 1, "max_days": 1}]});
        made(&store, json!({"kind": "own", "name": "Phía nam"}), Some(rates)).await;
        let (status, _) = call(&store, "", "GET", "/shipping/public/services", None).await;
        assert_eq!(status.as_u16(), 200);
        units.merged.store(true, Ordering::SeqCst);
        let (status, answer) = call(&store, "", "GET", "/shipping/public/services", None).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
    })
    .await
    .unwrap();
}

/// Hai vùng cùng tên, hai phí: trang chính sách phải cho biết phí nào của nơi nào.
#[tokio::test]
async fn trang_chinh_sach_hai_vung_cung_ten() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let one = zone(&store, "Nội thành", json!([{"province_code": "01"}])).await;
        let two = zone(&store, "Nội thành", json!([{"province_code": "79"}])).await;
        let rates = json!({"rates": [{"zone_id": one, "fee_minor": 10_000, "min_days": 1, "max_days": 1}, {"zone_id": two, "fee_minor": 90_000, "min_days": 1, "max_days": 1}]});
        made(&store, json!({"kind": "own", "name": "Hai nơi"}), Some(rates)).await;
        let (_, page) = call(&store, "", "GET", "/shipping/public/services", None).await;
        let shown = page["data"].as_array().unwrap().iter().find(|one| one["name"] == "Hai nơi").unwrap().clone();
        let first = &shown["rates"][0];
        let mut second = shown["rates"][1].clone();
        second["fee_minor"] = first["fee_minor"].clone();
        assert_ne!(*first, second, "ngoài số tiền, hai dòng giống hệt nhau: {}", shown["zones"]);
    })
    .await
    .unwrap();
}

/// Hãng treo, hãng nói số vô lý: không sập, cách khác vẫn bán; phép thử nói cùng điều người mua thấy.
#[tokio::test]
async fn hang_la() {
    TestDatabase::run(async |test| {
        let (store, _) = wide(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        for code in ["treo", "treo", "lon", "nguoc", "am", "xa", "im"] {
            let body = json!({"kind": "carrier", "carrier": "odd", "carrier_service": code, "name": code, "live_fee": true});
            made(&store, body, None).await;
        }
        let cart = ok(&store, "", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        let ask = json!({"cart_key": cart["cart_key"], "address": {"province_code": "01", "commune_code": "00004", "line": "1"}});
        let start = std::time::Instant::now();
        let quote = ok(&store, "", "POST", "/orders/checkout/quote", Some(ask)).await;
        assert!(start.elapsed().as_secs() < 7, "{:?}", start.elapsed());
        let buyer: Vec<Value> = quote["shipping_methods"].as_array().unwrap().iter().map(|one| json!([one["name"], one["fee_minor"], one["max_days"]])).collect();
        let test = json!({"province_code": "01", "commune_code": "00004", "goods": [{"variant_id": pan, "quantity": 1}], "goods_minor": 100_000});
        let staff = ok(&store, "boss", "POST", "/shipping/quote", Some(test)).await;
        let staff: Vec<Value> = staff["services"].as_array().unwrap().iter().filter(|one| !one["fee_minor"].is_null())
            .map(|one| json!([one["name"], one["fee_minor"], one["max_days"]])).collect();
        assert_eq!(staff, buyer);
    })
    .await
    .unwrap();
}

/// Đặt sát nửa đêm giờ Việt Nam: ngày hẹn đếm theo ngày Việt Nam; báo trễ đúng sáng hôm sau ngày cuối, không sớm hơn.
#[tokio::test]
async fn nua_dem() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.app.clock().set(at("2026-12-20T16:59:59Z"));
        let before = store.order(&store.own, &pan).await;
        store.app.clock().set(at("2026-12-20T17:00:00Z"));
        let after = store.order(&store.own, &pan).await;
        let (first, second) = (store.pack(&before).await, store.pack(&after).await);
        assert_eq!(
            (&first["expected_to"], &second["expected_to"]),
            (&json!("2026-12-23"), &json!("2026-12-24"))
        );
        for (now, count) in [
            ("2026-12-23T03:00:00Z", 0),
            ("2026-12-24T03:00:00Z", 1),
            ("2026-12-25T03:00:00Z", 1),
            ("2026-12-26T03:00:00Z", 0),
        ] {
            store.app.clock().set(at(now) - Duration::from_hours(3));
            drain(&store).await;
            pass(&store, Duration::from_hours(2)).await;
            assert_eq!(late(&store), count, "{now}");
        }
    })
    .await
    .unwrap();
}

/// Giảm giá quanh ngưỡng miễn phí và mốc tiền hàng: tiền hàng SAU giảm; phí ở đơn bằng phí đã báo; đơn cũ giữ phí khi cách giao, vùng đổi hay xoá.
#[tokio::test]
async fn nguong_sau_giam_va_don_cu() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 500_000, 9).await;
        let hanoi = zone(&store, "Hà Nội", json!([{"province_code": "01"}])).await;
        let rates = json!({"rates": [{"zone_id": hanoi, "fee_minor": 33_333, "free_from_minor": 500_000, "min_days": 1, "max_days": 2}]});
        let way = made(&store, json!({"kind": "own", "name": "Ngưỡng"}), Some(rates)).await;
        let whole = entered(&store, &pan, json!({"shipping_method": chosen(&way)})).await;
        let cut = entered(&store, &pan, json!({"shipping_method": chosen(&way), "discount": {"amount_minor": 1, "label": "x"}})).await;
        let fee = |order: &Value| minor(&order["amounts"], "shipping_minor");
        assert_eq!((fee(&whole), fee(&cut), minor(&cut["amounts"], "total_minor")), (0, 33_333, 533_332));
        ok(&store, "boss", "DELETE", &format!("/shipping/services/{way}"), None).await;
        ok(&store, "boss", "DELETE", &format!("/shipping/zones/{hanoi}"), None).await;
        assert_eq!(fee(&store.order_seen(&cut).await), 33_333);
        let body = json!({"order_id": cut["id"]});
        refused(&store, "boss", "POST", "/shipping/parcels", Some(body), (409, "shipping.service_gone")).await;
        let body = json!({"order_id": cut["id"], "service_id": store.own});
        let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        assert_eq!((&parcel["expected_to"], &parcel["cash_minor"]), (&json!("2026-12-22"), &json!(533_332)));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Cùng lúc: sửa cùng phiên bản thì một người thắng; bảng phí cùng khoảnh khắc thì một bảng; lập bảng và xoá vùng không để lại dòng mồ côi; trần số cách giao giữ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let run = async |commands: Vec<(&'static str, String, String, Value)>| {
            let tasks: Vec<_> = commands.into_iter().map(|(method, uri, version, body)| {
                let (store, clock) = (store.clone(), store.clock().clone());
                let body = (!body.is_null()).then_some(body);
                tokio::spawn(async move { clock.run(call_at(&store, "boss", method, &uri, &version, body)).await.0.as_u16() })
            }).collect();
            let mut all = Vec::new();
            for task in tasks { all.push(task.await.unwrap()); }
            all.sort_unstable();
            all
        };
        let own = ok(&store, "boss", "GET", &format!("/shipping/services/{}", store.own), None).await;
        let edit = |n: i64| ("PUT", format!("/shipping/services/{}", store.own), text(&own["version"]), json!({"service": {"kind": "own", "name": format!("T{n}")}}));
        assert_eq!(run((0..5).map(edit).collect()).await, [200, 412, 412, 412, 412]);
        store.app.clock().advance(Duration::from_mins(1));
        let uri = format!("/shipping/services/{}/tariffs", store.own);
        assert_eq!(run((0..5).map(|n| ("POST", uri.clone(), "*".to_owned(), flat(n))).collect()).await, [201, 409, 409, 409, 409]);
        for _ in 0..4 {
            store.app.clock().advance(Duration::from_mins(1));
            let spare = zone(&store, "Thừa", json!([{"province_code": "01"}])).await;
            let body = json!({"rates": [{"zone_id": spare, "fee_minor": 1, "min_days": 1, "max_days": 1}]});
            let answers = run(vec![("POST", uri.clone(), "*".to_owned(), body), ("DELETE", format!("/shipping/zones/{spare}"), "*".to_owned(), Value::Null)]).await;
            assert!(answers == [201, 409] || answers == [204, 422], "{answers:?}");
        }
        let org = root(&store).as_uuid();
        for n in 0..95 {
            made(&store, json!({"kind": "own", "name": format!("S{n}")}), None).await;
        }
        let more = (0..6).map(|n| ("POST", "/shipping/services".to_owned(), "*".to_owned(), service_body(org, &format!("X{n}"), "own"))).collect();
        assert_eq!(run(more).await, [201, 201, 409, 409, 409, 409]);
    })
    .await
    .unwrap();
}
