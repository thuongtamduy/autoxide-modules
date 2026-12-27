//! Phản ví dụ của lượt kiểm độc lập thứ nhất: phí, lời hẹn ngày giao, file nhập, thông báo, trang chính sách.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::MemoryStorage;

use self::unstable::Storage;
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierMessage, CarrierQuote,
    CarrierUpdate, QuoteRequest, Shipping,
};

#[cfg(test)]
mod unstable {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

async fn world(test: &TestDatabase) -> Store {
    let app = people(builder(test))
        .publish_users()
        .provide::<dyn Storage>(Arc::new(MemoryStorage::new()));
    stock_up(app.build().await.unwrap()).await
}

async fn import(app: &TestApp, csv: &str) -> (i64, Vec<String>) {
    let uri = "/api/v1/kernel/imports?importer=shipping.parcel_updates&dry_run=false";
    let made = app.post(uri).token("boss").bytes(csv.as_bytes().to_vec()).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    let own = format!("/kernel/imports/{}", id(&made.json()["data"]));
    drain(app).await;
    let (_, view) = call(app, "boss", "GET", &own, None).await;
    let (_, errors) = call(app, "boss", "GET", &format!("{own}/errors?limit=100"), None).await;
    let errors = errors["data"].as_array().unwrap().iter().map(|error| error.to_string());
    (view["data"]["rows_written"].as_i64().unwrap(), errors.collect())
}

fn subjects(store: &Store) -> Vec<String> {
    let mailer = store.api::<FakeMailer>().unwrap();
    let sent = mailer.to("ada@example.com").into_iter().map(|mail| mail.subject).collect();
    mailer.clear();
    sent
}

/// Dòng bị đơn từ chối, sửa nguyên nhân rồi nhập lại đúng file: phải được làm theo.
#[tokio::test]
async fn nhap_lai_dong_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let store = world(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.unpaid_again(&store.own, &pan).await;
        store.app.clock().set(at("2026-12-21T03:00:00Z"));
        let csv = format!("parcel,status,at\n{},picked_up,2026-12-20T05:00:00Z\n", text(&parcel["number"]));
        assert_eq!(import(&store, &csv).await, (1, vec![]));
        let (_, page) = call(&store, "boss", "GET", "/shipping/updates?state=refused", None).await;
        assert_eq!(page["data"][0]["problem"], "orders.not_paid", "{page}");
        let due = minor(&order["amounts"], "total_minor");
        let paid = json!({"key": "p1", "method": "bank_transfer", "reference": "FT1", "amount_minor": due});
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(paid)).await;
        let again = import(&store, &csv).await;
        assert_eq!(store.seen(&parcel).await["status"], "picked_up", "nhập lại báo {again:?} mà không làm gì");
    })
    .await
    .unwrap();
}

/// File trạng thái trước, file đối soát (cùng kiện, cùng lúc giao, thêm số tiền) sau.
#[tokio::test]
async fn nhap_tien_o_file_sau() {
    TestDatabase::run(async |test| {
        let store = world(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.own, &pan).await;
        store.app.clock().set(at("2026-12-21T03:00:00Z"));
        let number = text(&parcel["number"]);
        let first = format!("parcel,status,at\n{number},delivered,2026-12-20T05:00:00Z\n");
        assert_eq!(import(&store, &first).await, (1, vec![]));
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        let second =
            format!("parcel,status,at,collected\n{number},delivered,2026-12-20T05:00:00Z,130000\n");
        let told = import(&store, &second).await;
        let paid = minor(&store.order_seen(&order).await["amounts"], "paid_minor");
        assert_eq!(paid, 130_000, "file báo {told:?}, khoản: {}", store.cash_of(&parcel).await);
    })
    .await
    .unwrap();
}

const SILENT: &str = "slow.silent";

struct Slow;

fn never() -> Error {
    Error::unavailable(SILENT, "No answer.")
}

#[autoxide_kernel::async_trait]
impl Carrier for Slow {
    fn name(&self) -> &'static str {
        "slow"
    }
    fn title(&self) -> &'static str {
        "Hãng Chậm"
    }
    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }
    async fn quote(
        &self,
        _: &TenantContext,
        _: QuoteRequest<'_>,
    ) -> Result<Option<CarrierQuote>, Error> {
        std::future::pending().await
    }
    async fn book(&self, _: &TenantContext, _: BookRequest<'_>) -> Result<CarrierBooking, Error> {
        Err(never())
    }
    async fn find(
        &self,
        _: &TenantContext,
        _: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        Ok(None)
    }
    async fn cancel(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<(), Error> {
        Err(never())
    }
    async fn label(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<CarrierLabel, Error> {
        Err(never())
    }
    async fn read_webhook(
        &self,
        _: &TenantContext,
        _: CarrierMessage<'_>,
    ) -> Result<Vec<CarrierUpdate>, Error> {
        Ok(Vec::new())
    }
}

struct SlowConnector;

impl Module for SlowConnector {
    fn manifest(&self) -> Manifest {
        Manifest::new("slow_carrier", "A slow carrier for tests.").depends_on(["shipping"])
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.require::<dyn Shipping>()?.plug_carrier(Arc::new(Slow))
    }
}

/// "Chờ tối đa 4 giây": ba dịch vụ của cùng một hãng đang treo.
#[tokio::test]
async fn hang_cham_cong_don() {
    TestDatabase::run(async |test| {
        let store = stock_up(people(builder(test)).module(SlowConnector).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        for name in ["Nhanh", "Thường", "Tiết kiệm"] {
            let body = json!({"org_id": root(&store).as_uuid(), "service": {"kind": "carrier", "name": name, "carrier": "slow", "live_fee": true}});
            ok(&store, "boss", "POST", "/shipping/services", Some(body)).await;
        }
        let cart = ok(&store, "", "POST", "/orders/cart/lines", Some(json!({"variant_id": pan, "quantity": 1}))).await;
        let ask = json!({"cart_key": cart["cart_key"], "address": {"province_code": "01", "commune_code": "00004", "line": "1"}});
        let start = std::time::Instant::now();
        let (status, answer) = call(&store, "", "POST", "/orders/checkout/quote", Some(ask)).await;
        let took = start.elapsed();
        assert!(status.is_success() && took.as_secs() < 6, "{status} {took:?} {answer}");
    })
    .await
    .unwrap();
}

/// Nút của chính cách giao đã "bật" qua chỗ bật tắt; sau đó người ta tắt cách giao.
#[tokio::test]
async fn tat_ma_van_ban() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let uri = format!("/shipping/services/{}", store.own);
        ok(&store, "boss", "PUT", &format!("{uri}/units/{}", root(&store).as_uuid()), Some(json!({"active": true}))).await;
        let off = json!({"service": {"kind": "own", "name": "Giao tiêu chuẩn", "active": false}});
        let after = ok(&store, "boss", "PUT", &uri, Some(off)).await;
        assert_eq!(after["active"], false);
        let ask = json!({"province_code": "01", "goods": [{"variant_id": pan, "quantity": 1}], "goods_minor": 1});
        let quote = ok(&store, "boss", "POST", "/shipping/quote", Some(ask)).await;
        let names: Vec<&str> = quote["services"].as_array().unwrap().iter().map(|one| one["name"].as_str().unwrap()).collect();
        assert!(!names.contains(&"Giao tiêu chuẩn"), "{names:?}");
    })
    .await
    .unwrap();
}

/// Tin "tới muộn" đi chậm hơn lúc giao xong.
#[tokio::test]
async fn bao_muon_khi_da_giao() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        pass(&store, Duration::from_days(2)).await;
        subjects(&store);
        store.app.clock().advance(Duration::from_days(2));
        for _ in 0..5 {
            store.run_jobs().await.unwrap();
            store.app.clock().advance(Duration::from_mins(20));
        }
        store.say(&parcel, json!({"status": "delivered"})).await;
        drain(&store).await;
        store.app.clock().advance(Duration::from_mins(7));
        drain(&store).await;
        let seen = subjects(&store);
        assert!(!seen.iter().any(|one| one.contains("muộn")), "{seen:?}");
    })
    .await
    .unwrap();
}

/// Đơn đã huỷ, hàng còn ở tay hãng: người mua của đơn đã huỷ không được báo "tới muộn".
#[tokio::test]
async fn bao_muon_don_da_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.unpaid_again(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T08:00:00Z"));
        store.tells(json!([{"id": "1", "code": parcel["tracking_code"], "status": "picked_up", "at": "2026-12-20T07:00:00Z"}])).await;
        assert_eq!(store.seen(&parcel).await["problem"], "orders.not_paid");
        ok(&store, "boss", "POST", &format!("/orders/{}/cancel", id(&order)), Some(json!({"reason": "buyer_asked"}))).await;
        drain(&store).await;
        assert_eq!(store.order_seen(&order).await["status"], "cancelled");
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.order_cancelled");
        store.app.clock().advance(Duration::from_mins(7));
        drain(&store).await;
        subjects(&store);
        for _ in 0..5 {
            pass(&store, Duration::from_hours(23)).await;
        }
        let seen = subjects(&store);
        assert!(!seen.iter().any(|one| one.contains("muộn")), "{seen:?}");
    })
    .await
    .unwrap();
}

/// Người mua được hẹn 1–3 ngày lúc đặt (20/12). Cửa hàng quên gói: tới 26/12 không ai được báo, và gói rồi thì "hẹn" thành ngày khác.
#[tokio::test]
async fn hen_tu_luc_dat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.own, &pan).await;
        drain(&store).await;
        store.app.clock().advance(Duration::from_mins(7));
        drain(&store).await;
        subjects(&store);
        for _ in 0..6 {
            pass(&store, Duration::from_hours(23)).await;
        }
        let told = subjects(&store);
        let parcel = store.pack(&order).await;
        assert!(
            told.iter().any(|one| one.contains("muộn")) && parcel["expected_to"] == "2026-12-23",
            "đã báo: {told:?}; hẹn chậm nhất: {}",
            parcel["expected_to"]
        );
    })
    .await
    .unwrap();
}

/// Đặt khi hẹn 1–3 ngày; bảng phí mới (10–20 ngày) lập trước khi gói: "the buyer was told" thành 20 ngày.
#[tokio::test]
async fn hen_theo_bang_moi() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.own, &pan).await;
        store.app.clock().advance(Duration::from_mins(1));
        let slow = json!({"rates": [{"fee_minor": 30_000, "min_days": 10, "max_days": 20}]});
        ok(
            &store,
            "boss",
            "POST",
            &format!("/shipping/services/{}/tariffs", store.own),
            Some(slow),
        )
        .await;
        assert_eq!(store.pack(&order).await["expected_to"], "2026-12-23");
    })
    .await
    .unwrap();
}

/// Ghi chú sửa sau lượt dọn 90 ngày.
#[tokio::test]
async fn ghi_chu_sau_khi_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "delivered"})).await;
        pass(&store, Duration::from_days(91)).await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        ok(&store, "boss", "PATCH", &uri, Some(json!({"note": "Chị Ví Dụ gọi 0912345678"}))).await;
        pass(&store, Duration::from_days(91)).await;
        pass(&store, Duration::from_days(91)).await;
        assert_eq!(store.seen(&parcel).await["note"], Value::Null);
    })
    .await
    .unwrap();
}

/// Lý do huỷ của kiện đã đặt ở hãng.
#[tokio::test]
async fn mat_ly_do_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        for service in [&store.own, &store.fake] {
            let (_, parcel) = store.packed(service, &pan).await;
            let uri = format!("/shipping/parcels/{}", id(&parcel));
            ok(
                &store,
                "boss",
                "POST",
                &format!("{uri}/cancel"),
                Some(json!({"note": "Gói nhầm hàng"})),
            )
            .await;
            let (_, page) = call(&store, "boss", "GET", &format!("{uri}/history"), None).await;
            assert_eq!(page["data"][0]["status"], "cancelled");
            assert_eq!(page["data"][0]["note"], "Gói nhầm hàng", "{}", parcel["kind"]);
        }
    })
    .await
    .unwrap();
}

/// Trang chính sách: người mua phải biết vùng gồm những đâu và cách tính cân nặng.
#[tokio::test]
async fn trang_chinh_sach() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let org = root(&store).as_uuid();
        let zone = json!({"org_id": org, "zone": {"name": "Vùng 2", "areas": [{"province_code": "79"}]}});
        let zone = id(&ok(&store, "boss", "POST", "/shipping/zones", Some(zone)).await);
        let made = json!({"org_id": org, "service": {"kind": "own", "name": "Chỉ phía nam", "max_goods_minor": 1000, "max_length_mm": 300}});
        let made = id(&ok(&store, "boss", "POST", "/shipping/services", Some(made)).await);
        let rates = json!({"volume_divisor": 5000, "rates": [{"zone_id": zone, "fee_minor": 1, "min_days": 1, "max_days": 3}]});
        ok(&store, "boss", "POST", &format!("/shipping/services/{made}/tariffs"), Some(rates)).await;
        let (_, page) = call(&store, "", "GET", "/shipping/public/services", None).await;
        let one = page["data"].as_array().unwrap().iter().find(|one| one["name"] == "Chỉ phía nam").unwrap().clone();
        let said = one.to_string();
        let missing: Vec<&str> = ["\"79\"", "5000", "1000", "300"].into_iter().filter(|need| !said.contains(need)).collect();
        assert!(missing.is_empty(), "thiếu {missing:?}: {one}");
    })
    .await
    .unwrap();
}

/// Đổi tiền tệ của cửa hàng: bảng cũ đã hẹn ngày không được đè bảng của tiền mới; trang công khai không nói cách không chọn được.
#[tokio::test]
async fn doi_tien_te() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let uri = format!("/shipping/services/{}/tariffs", store.own);
        let coming = json!({"starts_at": "2026-12-22T00:00:00Z", "rates": [{"fee_minor": 45_000, "min_days": 1, "max_days": 3}]});
        ok(&store, "boss", "POST", &uri, Some(coming)).await;
        let (status, answer) = call(&store, "boss", "PUT", "/kernel/settings/catalog.currency", Some(json!({"value": "USD"}))).await;
        assert!(status.is_success(), "{answer}");
        let (_, page) = call(&store, "", "GET", "/shipping/public/services", None).await;
        let vnd = page["data"].as_array().unwrap().iter().filter(|one| one["currency"] == "VND").count();
        store.app.clock().advance(Duration::from_mins(1));
        ok(&store, "boss", "POST", &uri, Some(json!({"rates": [{"fee_minor": 500, "min_days": 1, "max_days": 3}]}))).await;
        let ask = || json!({"province_code": "01", "goods": [{"variant_id": Uuid::now_v7(), "quantity": 1}], "goods_minor": 1});
        let before = ok(&store, "boss", "POST", "/shipping/quote", Some(ask())).await;
        store.app.clock().set(at("2026-12-23T00:00:00Z"));
        let after = ok(&store, "boss", "POST", "/shipping/quote", Some(ask())).await;
        let fee = |quote: &Value| quote["services"][0]["fee_minor"].clone();
        assert_eq!((vnd, fee(&before), fee(&after)), (0, json!(500), json!(500)));
    })
    .await
    .unwrap();
}

/// Một bảng phí gõ nhầm không được làm hỏng cả câu trả lời; lý do phải đúng.
#[tokio::test]
async fn tran_so_va_ly_do() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let org = root(&store).as_uuid();
        let ask = json!({"province_code": "01", "goods": [{"variant_id": pan, "quantity": 100}], "goods_minor": 1});
        let made = json!({"org_id": org, "service": {"kind": "own", "name": "Đơn lớn"}});
        let made = id(&ok(&store, "boss", "POST", "/shipping/services", Some(made)).await);
        let uri = format!("/shipping/services/{made}/tariffs");
        ok(&store, "boss", "POST", &uri, Some(json!({"rates": [{"fee_minor": 1, "min_days": 1, "max_days": 3, "from_goods_minor": 500_000}]}))).await;
        let quote = ok(&store, "boss", "POST", "/shipping/quote", Some(ask.clone())).await;
        let why = quote["services"].as_array().unwrap().iter().find(|one| one["name"] == "Đơn lớn").unwrap()["not_offered"].clone();
        store.app.clock().advance(Duration::from_mins(1));
        let wrong = json!({"rates": [{"fee_minor": 1, "min_days": 1, "max_days": 3, "step_grams": 1, "step_fee_minor": 999_999_999_999_999_i64}]});
        ok(&store, "boss", "POST", &uri, Some(wrong)).await;
        let (status, _) = call(&store, "boss", "POST", "/shipping/quote", Some(ask)).await;
        assert!(why != "too_heavy" && status.as_u16() == 200, "{why} {status}");
    })
    .await
    .unwrap();
}

/// Gói đúng ngày, hàng rời kho muộn: ngày hẹn không được tự trôi mà người mua không hay.
#[tokio::test]
async fn hen_troi_khi_lay_hang() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        assert_eq!(parcel["expected_to"], "2026-12-23");
        pass(&store, Duration::from_hours(71)).await;
        store.say(&parcel, json!({"status": "picked_up"})).await;
        store.app.clock().advance(Duration::from_mins(7));
        drain(&store).await;
        subjects(&store);
        for _ in 0..2 {
            pass(&store, Duration::from_hours(23)).await;
        }
        let told = subjects(&store);
        assert!(
            told.iter().any(|one| one.contains("muộn")),
            "25/12, hẹn 23/12: {told:?}, nay ghi {}",
            store.seen(&parcel).await["expected_to"]
        );
    })
    .await
    .unwrap();
}

/// Phí hỏi hãng, hãng im lúc gói hàng: lời hẹn 1–2 ngày người mua đã thấy lúc đặt biến mất.
#[tokio::test]
async fn hen_mat_khi_hang_im() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let live = json!({"org_id": root(&store).as_uuid(), "service": {"kind": "carrier", "name": "Báo giá", "carrier": "fake", "live_fee": true}});
        let live = id(&ok(&store, "boss", "POST", "/shipping/services", Some(live)).await);
        let order = store.order(&live, &pan).await;
        store.carrier().set(super::carrier::Mood::Down);
        assert_eq!(store.pack(&order).await["expected_to"], "2026-12-22");
    })
    .await
    .unwrap();
}

/// Mã lỗi nói đúng thứ không có; sửa điều không sửa được thì nói ra, không im lặng bỏ qua.
#[tokio::test]
async fn ma_loi_noi_dung() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let nowhere = Uuid::now_v7();
        let ask = json!({"org_id": nowhere, "goods": [{"variant_id": pan, "quantity": 1}], "goods_minor": 1});
        let missing = (404, "shipping.unit_not_found");
        refused(&store, "boss", "POST", "/shipping/quote", Some(ask), missing).await;
        refused(&store, "boss", "GET", &format!("/shipping/carriers?org_id={nowhere}"), None, missing).await;
        store.carrier().set(super::carrier::Mood::Refuses);
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        let rename = Some(json!({"carrier_name": "Hãng khác"}));
        let answer = refused(&store, "boss", "PATCH", &uri, rename, (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["carrier_name:connected"]);
        // Ở chính nút của cách giao, bật tắt là sửa `active` của nó; không có "theo nút trên".
        let uri = format!("/shipping/services/{}/units/{}", store.own, root(&store).as_uuid());
        let answer = refused(&store, "boss", "PUT", &uri, Some(json!({"active": null})), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["active:required"]);
        ok(&store, "boss", "PUT", &uri, Some(json!({"active": false}))).await;
        let seen = ok(&store, "boss", "GET", &format!("/shipping/services/{}", store.own), None).await;
        assert_eq!((&seen["active"], &seen["units"]), (&json!(false), &json!([])));
    })
    .await
    .unwrap();
}
