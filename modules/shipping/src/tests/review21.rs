//! Phản ví dụ của lượt kiểm độc lập thứ tư: hai đơn cùng mã gõ tay, mã biết muộn, nhãn mới không giữ được.

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::carrier::{FakeCarrier, Mood};
use super::shop::{acme, delivered, news, next_code, packed, paid, rows, see, shop, twin};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, QuoteRequest,
};

/// Hai đơn cùng mã gõ tay: không biết hãng nói đơn nào, nên không ghi tiền vào đơn nào. Chờ mãi không ai sửa thì tin bị bỏ, và lý do vẫn nói đúng điều đó.
#[tokio::test]
async fn hai_don_cung_ma_go() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (one_order, _) = packed(&app, "boss", &a, Some("X1")).await;
        let (two_order, _) = twin(&app, &acme, &b, "X1").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        let why = Some("shipping.update_undecided".to_owned());
        assert_eq!(rows(&acme).await, [("waiting".to_owned(), None, why.clone())]);
        for _ in 0..7 {
            pass(&app, Duration::from_days(10)).await;
        }
        assert_eq!(rows(&acme).await, [("refused".to_owned(), None, why)], "70 ngày");
        let sums = (paid(&app, "boss", &one_order).await, paid(&app, "boss", &two_order).await);
        assert_eq!(sums, (0, 0));
    })
    .await
    .unwrap();
}

/// Như `hang_tra_ma_sau_khi_go_nham` của `review20.rs`, nhưng hàng của kiện 2 ĐÃ ĐI lúc hãng còn im: job chỉ TÌM vận đơn, không hỏi đặt lại, nên `asked_at` vẫn là lần đầu, trước lúc tin kể.
#[tokio::test]
async fn ma_ve_khi_hang_da_di() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let carrier = app.api::<FakeCarrier>().unwrap();
        next_code(&app, "X1");
        carrier.set(Mood::LostAnswer);
        let (two_order, two) = packed(&app, "boss", &b, None).await;
        let uri = format!("/shipping/parcels/{}/status", id(&two));
        ok(&app, "boss", "POST", &uri, Some(json!({"status": "picked_up"}))).await;
        let (one_order, _) = packed(&app, "boss", &a, Some("X1")).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
        carrier.set(Mood::Kind);
        pass(&app, Duration::from_mins(40)).await;
        assert_eq!(see(&app, "boss", &two).await["tracking_code"], "X1");
        let mut said = delivered();
        let more = news("7", "KHAC", "picked_up", "2026-12-20T08:00:00Z", None);
        said.as_array_mut().unwrap().push(more[0].clone());
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        let sums = (paid(&app, "boss", &one_order).await, paid(&app, "boss", &two_order).await);
        assert_eq!(sums, (125_000, 0), "một tin, tiền ở hai đơn: {:?}", rows(&acme).await);
    })
    .await
    .unwrap();
}

/// Số tiền không có thật ở một tin đang chờ: người đọc `GET /shipping/updates` có thấy là hãng đã nêu một số không. Lý do của `problem` thì đang nói chuyện khác (không ai biết mã).
#[tokio::test]
async fn so_khong_that_o_tin_cho() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store
            .tells(news("1", "KHONGAI", "delivered", "2026-12-20T08:00:00Z", Some(-125_000)))
            .await;
        for turn in 0..2 {
            let (_, page) = call(&store, "boss", "GET", "/shipping/updates", None).await;
            let row = &page["data"][0];
            assert_eq!(row["collected_minor"], Value::Null);
            assert_eq!(row["amount_unreadable"], true, "lượt {turn}: {row}");
            for _ in 0..4 {
                pass(&store, Duration::from_days(1)).await;
            }
        }
    })
    .await
    .unwrap();
}

/// Hãng mà nhãn đổi được, như khi cửa hàng sửa vận đơn ở trang của hãng.
struct Chameleon(Arc<Mutex<String>>);

#[autoxide_kernel::async_trait]
impl Carrier for Chameleon {
    fn name(&self) -> &'static str {
        "chameleon"
    }
    fn title(&self) -> &'static str {
        "Hãng Đổi Nhãn"
    }
    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }
    async fn quote(
        &self,
        _: &TenantContext,
        _: QuoteRequest<'_>,
    ) -> Result<Option<CarrierQuote>, Error> {
        Ok(Some(CarrierQuote::new(20_000)))
    }
    async fn book(&self, _: &TenantContext, _: BookRequest<'_>) -> Result<CarrierBooking, Error> {
        Ok(CarrierBooking::new("CH1"))
    }
    async fn find(
        &self,
        _: &TenantContext,
        _: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        Ok(Some(CarrierBooking::new("CH1")))
    }
    async fn cancel(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<(), Error> {
        Ok(())
    }
    async fn label(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<CarrierLabel, Error> {
        let text = format!("%PDF-1.4\n{}", self.0.lock().unwrap());
        Ok(CarrierLabel::new("application/pdf", text.into_bytes()))
    }
}

struct ChameleonModule(Arc<Mutex<String>>);

impl Module for ChameleonModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("chameleon_carrier", "A carrier whose labels change, for tests.")
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Carrier>(Arc::new(Chameleon(self.0.clone())))
    }
}

/// Nhãn A đang giữ. Cửa hàng sửa vận đơn ở trang của hãng, in lại với `?again=true`: hãng đưa nhãn B, mà kho file không giữ được bản B (hết chỗ, quá cỡ, kho đứng). Lần in thường kế tiếp ra nhãn nào.
async fn khong_giu_duoc_ban_moi(test: &TestDatabase, fits: bool) {
    let says = Arc::new(Mutex::new("kho A".to_owned()));
    let own = TestApp::builder(test).module(autoxide_files::module());
    let own = own.module(ChameleonModule(says.clone()));
    let own = own.setting("AUTOXIDE_FILES_MAX_BYTES", "2000");
    let store = stock_up(people(builder_on(own)).build().await.unwrap()).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    let body = json!({"org_id": root(&store).as_uuid(), "service": {"name": "Đổi nhãn", "kind": "carrier", "carrier": "chameleon"}});
    let service = id(&ok(&store, "boss", "POST", "/shipping/services", Some(body)).await);
    let uri = format!("/shipping/services/{service}/tariffs");
    ok(&store, "boss", "POST", &uri, Some(flat(25_000))).await;
    let (_, parcel) = store.packed(&service, &pan).await;
    let label = async |query: &str| {
        let uri = format!("/api/v1/shipping/parcels/{}/label{query}", id(&parcel));
        let answer = store.get(&uri).token("boss").send().await.unwrap();
        assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
        answer.text().trim_start_matches("%PDF-1.4\n").trim_end().to_owned()
    };
    assert_eq!(label("").await, "kho A");
    store.app.clock().advance(Duration::from_mins(1));
    let more = if fits { 1 } else { 5000 };
    *says.lock().unwrap() = format!("kho B{}", " ".repeat(more));
    assert_eq!(label("?again=true").await, "kho B");
    store.app.clock().advance(Duration::from_mins(1));
    assert_eq!(label("").await, "kho B", "in ra nhãn cũ, hãng đã đưa nhãn mới");
}

#[tokio::test]
async fn nhan_moi_khong_giu_duoc() {
    TestDatabase::run(async |test| khong_giu_duoc_ban_moi(test, false).await).await.unwrap();
}

#[tokio::test]
async fn nhan_moi_giu_duoc_doi_chung() {
    TestDatabase::run(async |test| khong_giu_duoc_ban_moi(test, true).await).await.unwrap();
}
