//! Phản ví dụ của lượt kiểm độc lập thứ ba: hai tài khoản trùng số sau khi gộp, số tiền không đọc được, gọi lại lệnh gói, nhãn về chéo nhau.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::FakePlans;

use super::carrier::{FakeCarrier, Mood};
use super::review14::{
    acme, delivered, news, next_code, packed, paid, rows, see, shop, split, turn,
};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, QuoteRequest,
};

/// Hai tài khoản trùng mã X1. Tin của `acme` đã làm ở kiện 1. `north` (kiện 2, mã hãng trả cho tài khoản `north`) gộp vào. Hãng GỬI LẠI đúng tin của `acme`, tới đúng địa chỉ của `acme`.
async fn gui_lai_sau_gop(test: &TestDatabase, merged: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let (one_order, _) = packed(&app, "boss", &b, Some("X1")).await;
    next_code(&app, "X1");
    let (two_order, two) = packed(&app, "north", &a, None).await;
    assert_eq!(two["tracking_code"], "X1");
    app.clock().set(at("2026-12-20T09:00:00Z"));
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    let who = if merged {
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        "boss"
    } else {
        "north"
    };
    drain(&app).await;
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let sums = (paid(&app, "boss", &one_order).await, paid(&app, who, &two_order).await);
    assert_eq!(sums, (125_000, 0), "một tin gửi lại, tiền ở hai đơn: {:?}", rows(&acme).await);
    // Hai tài khoản có cùng mã: không biết là gửi lại, hay là tin giống hệt của tài khoản kia, nên người xem phải thấy.
    let asks = |row: &(String, Option<Uuid>, Option<String>)| {
        row.0 == "waiting" && row.2.as_deref() == Some("shipping.update_undecided")
    };
    assert_eq!(rows(&acme).await.iter().any(asks), merged, "{:?}", rows(&acme).await);
}

#[tokio::test]
async fn gui_lai_sau_khi_gop() {
    TestDatabase::run(async |test| gui_lai_sau_gop(test, true).await).await.unwrap();
}

#[tokio::test]
async fn gui_lai_khong_gop() {
    TestDatabase::run(async |test| gui_lai_sau_gop(test, false).await).await.unwrap();
}

/// Gộp rồi, hãng gửi lại tin cũ, và không kiện nào của tài khoản kia mang mã đó: chính là tin đã làm. Không ai phải xem gì.
#[tokio::test]
async fn gui_lai_sau_khi_gop_khong_trung() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        next_code(&app, "X1");
        let (one_order, _) = packed(&app, "boss", &b, None).await;
        packed(&app, "north", &a, None).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        for _ in 0..2 {
            assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
            pass(&app, Duration::from_mins(20)).await;
        }
        assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
        let kept = rows(&acme).await;
        assert!(kept.iter().all(|row| row.0 == "applied" && row.2.is_none()), "{kept:?}");
    })
    .await
    .unwrap();
}

/// Cả hai mã do hãng trả, hai tài khoản, cùng mã tin và nội dung. Tin của `acme` xong; gộp; tin của `north` tới: phải thành tiền ở kiện 2, hay nằm lại cho người thấy.
#[tokio::test]
async fn trung_hai_ma_hang_tra_cung_noi_dung() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        next_code(&app, "X1");
        let (one_order, _) = packed(&app, "boss", &b, None).await;
        next_code(&app, "X1");
        let (two_order, _) = packed(&app, "north", &a, None).await;
        let theirs = hook_of(&app, "north").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        drain(&app).await;
        assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        assert_eq!(send(&app, &theirs, acme.id(), &delivered()).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        let got = paid(&app, "boss", &two_order).await;
        let kept = rows(&acme).await;
        assert!(
            got == 125_000 || kept.iter().any(|row| row.2.is_some()),
            "hãng nhận 200, kiện 2 không có tiền, không dòng nào kêu: {kept:?}"
        );
    })
    .await
    .unwrap();
}

/// Hai tài khoản trùng mã, hai kiện nay ở HAI khách (gộp `north` vào, rồi tách nút con A1 của nó ra). Mọi khách đều mở. Tin về kiện 2 không được ghi tiền vào kiện 1.
/// `together`: đối chứng, chưa tách lại nên hai kiện ở chung một khách (chờ người xem).
async fn hai_khach(test: &TestDatabase, together: bool, given: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a1.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let theirs = hook_of(&app, "north").await;
    if given {
        next_code(&app, "X1");
    }
    let (one_order, one) = packed(&app, "boss", &b, (!given).then_some("X1")).await;
    if given {
        next_code(&app, "X1");
    }
    let (two_order, two) = packed(&app, "north", &a, (!given).then_some("X1")).await;
    assert_eq!((&one["tracking_code"], &two["tracking_code"]), (&json!("X1"), &json!("X1")));
    app.merge_tenant("north", "acme", tree.root).await.unwrap();
    drain(&app).await;
    let mut who = "boss";
    if !together {
        split(&app, "acme", tree.a1, "far", "spare2").await;
        drain(&app).await;
        who = "far";
    }
    app.clock().set(at("2026-12-20T09:00:00Z"));
    assert_eq!(send(&app, &theirs, acme.id(), &delivered()).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let sums = (paid(&app, "boss", &one_order).await, paid(&app, who, &two_order).await);
    assert_eq!(sums.0, 0, "tiền của kiện 2 vào đơn của kiện 1: {sums:?} {:?}", rows(&acme).await);
}

#[tokio::test]
async fn hai_khach_ma_hang_tra() {
    TestDatabase::run(async |test| hai_khach(test, false, true).await).await.unwrap();
}

#[tokio::test]
async fn hai_khach_ma_go() {
    TestDatabase::run(async |test| hai_khach(test, false, false).await).await.unwrap();
}

#[tokio::test]
async fn hai_kien_chung_khach() {
    TestDatabase::run(async |test| hai_khach(test, true, true).await).await.unwrap();
}

/// Như `cung_noi_dung` của `review18.rs`, nhưng kiện 2 đang ở một nhánh tạm nghỉ lúc tin của nó tới. Nhánh trở lại: tiền phải tới kiện 2, hay có dòng kêu.
async fn nhanh_nghi(test: &TestDatabase, asleep: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a1.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let (one_order, _) = packed(&app, "boss", &b, Some("X1")).await;
    next_code(&app, "X1");
    let (two_order, _) = packed(&app, "north", &a, None).await;
    let theirs = hook_of(&app, "north").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    app.merge_tenant("north", "acme", tree.root).await.unwrap();
    drain(&app).await;
    let far = split(&app, "acme", tree.a1, "far", "spare2").await;
    drain(&app).await;
    if asleep {
        turn(&app, &far, "suspended").await;
    }
    assert_eq!(send(&app, &theirs, acme.id(), &delivered()).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let during = rows(&acme).await;
    turn(&app, &far, "active").await;
    pass(&app, Duration::from_mins(20)).await;
    let got = paid(&app, "far", &two_order).await;
    let kept = rows(&acme).await;
    assert!(
        got == 125_000 || kept.iter().any(|row| row.2.is_some()),
        "tin mất im lặng: lúc nghỉ {during:?}, nay {kept:?}"
    );
}

#[tokio::test]
async fn kien_kia_o_nhanh_nghi() {
    TestDatabase::run(async |test| nhanh_nghi(test, true).await).await.unwrap();
}

#[tokio::test]
async fn kien_kia_o_nhanh_dang_mo() {
    TestDatabase::run(async |test| nhanh_nghi(test, false).await).await.unwrap();
}

/// Cùng mã tin: lần đầu "đã giao" không nêu tiền, lần sau nêu một số không có thật. Hợp đồng: nói khác là tin khác, và số không đọc được thì có người được báo.
#[tokio::test]
async fn so_khong_doc_duoc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let code = text(&parcel["tracking_code"]);
        store.tells(news("1", &code, "delivered", "2026-12-20T08:00:00Z", None)).await;
        drain(&store).await;
        store.tells(news("1", &code, "delivered", "2026-12-20T08:00:00Z", Some(-125_000))).await;
        pass(&store, Duration::from_mins(20)).await;
        let kept = rows(&store.default_tenant()).await;
        assert!(
            kept.iter().any(|row| row.2.as_deref() == Some("shipping.update_amount_unreadable")),
            "{kept:?}"
        );
    })
    .await
    .unwrap();
}

/// Kiện đã lập với cách giao nhân viên chọn; gói bỏ bộ nối; cùng lệnh gửi lại (trình duyệt mất mạng). "Gọi lại khi đơn đã có kiện sống y như vậy thì trả chính kiện đó."
#[tokio::test]
async fn goi_lai_lenh_goi() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let app = builder(test).tenant("acme").plans(&plans);
        let app = app.user_in("acme", "boss", BOSS, &everything()).build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let acme = app.tenant("acme").await.unwrap();
        let org = root_of(acme.id()).as_uuid();
        let shop = shop(&app, org, "A").await;
        let body = service_body(org, "Tự giao", "own");
        let own = id(&ok(&app, "boss", "POST", "/shipping/services", Some(body)).await);
        let uri = format!("/shipping/services/{own}/tariffs");
        ok(&app, "boss", "POST", &uri, Some(flat(30_000))).await;
        let order = order_at(&app, "boss", "mot", org, &own, &[(&shop.pan, 1)]).await;
        let body = json!({"order_id": order["id"], "service_id": shop.fake});
        let made = ok(&app, "boss", "POST", "/shipping/parcels", Some(body.clone())).await;
        let (status, again) =
            call(&app, "boss", "POST", "/shipping/parcels", Some(body.clone())).await;
        assert_eq!((status.as_u16(), &again["data"]["id"]), (201, &made["id"]), "đối chứng");
        plans.set_modules(
            acme.id(),
            &["content", "catalog", "customers", "inventory", "orders", "shipping"],
        );
        let (status, again) = call(&app, "boss", "POST", "/shipping/parcels", Some(body)).await;
        assert_eq!((status.as_u16(), &again["data"]["id"]), (201, &made["id"]), "{again}");
    })
    .await
    .unwrap();
}

type Gates = Arc<Mutex<VecDeque<tokio::sync::oneshot::Receiver<()>>>>;

/// Hãng đọc nhãn ngay lúc được hỏi, câu trả lời về khi cửa của lệnh đó mở.
struct Slow(Arc<Mutex<String>>, Gates);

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
        Ok(Some(CarrierQuote::new(20_000)))
    }
    async fn book(&self, _: &TenantContext, _: BookRequest<'_>) -> Result<CarrierBooking, Error> {
        Ok(CarrierBooking::new("SL1"))
    }
    async fn find(
        &self,
        _: &TenantContext,
        _: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        Ok(Some(CarrierBooking::new("SL1")))
    }
    async fn cancel(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<(), Error> {
        Ok(())
    }
    async fn label(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<CarrierLabel, Error> {
        let text = format!("%PDF-1.4\n{}", self.0.lock().unwrap());
        let gate = self.1.lock().unwrap().pop_front();
        if let Some(gate) = gate {
            let _ = gate.await;
        }
        Ok(CarrierLabel::new("application/pdf", text.into_bytes()))
    }
}

struct SlowModule(Arc<Mutex<String>>, Gates);

impl Module for SlowModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("slow_carrier", "A carrier that answers late, for tests.")
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Carrier>(Arc::new(Slow(self.0.clone(), self.1.clone())))
    }
}

async fn label(app: &TestApp, parcel: &Value) -> String {
    let uri = format!("/api/v1/shipping/parcels/{}/label", id(parcel));
    let answer = app.get(&uri).token("boss").send().await.unwrap();
    assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
    answer.text().trim_start_matches("%PDF-1.4\n").to_owned()
}

/// Lệnh in 1 hỏi hãng (kho A). Hãng đổi nhãn (kho B). Lệnh in 2 hỏi hãng. Câu trả lời 1 về và được giữ, rồi câu trả lời 2 về. Bản giữ phải là kho B: lệnh 2 hỏi sau.
#[tokio::test]
async fn hai_lenh_in_cheo_nhau() {
    TestDatabase::run(async |test| {
        let says = Arc::new(Mutex::new("kho A".to_owned()));
        let gates = Gates::default();
        let own = TestApp::builder(test).module(autoxide_files::module());
        let own = own.module(SlowModule(says.clone(), gates.clone()));
        let store = Arc::new(stock_up(people(builder_on(own)).build().await.unwrap()).await);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let body = json!({"org_id": root(&store).as_uuid(), "service": {"name": "Chậm", "kind": "carrier", "carrier": "slow"}});
        let service = id(&ok(&store, "boss", "POST", "/shipping/services", Some(body)).await);
        let uri = format!("/shipping/services/{service}/tariffs");
        ok(&store, "boss", "POST", &uri, Some(flat(25_000))).await;
        let (_, parcel) = store.packed(&service, &pan).await;
        let print = || {
            let (store, parcel) = (store.clone(), parcel.clone());
            let clock = store.app.clock().clone();
            tokio::spawn(async move { clock.run(async { label(&store, &parcel).await }).await })
        };
        let taken = async || {
            while !gates.lock().unwrap().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        let (open_one, wait) = tokio::sync::oneshot::channel();
        gates.lock().unwrap().push_back(wait);
        let one = print();
        taken().await;
        store.app.clock().advance(Duration::from_secs(2));
        "kho B".clone_into(&mut says.lock().unwrap());
        let (open_two, wait) = tokio::sync::oneshot::channel();
        gates.lock().unwrap().push_back(wait);
        let two = print();
        taken().await;
        store.app.clock().advance(Duration::from_secs(2));
        open_one.send(()).unwrap();
        assert_eq!(one.await.unwrap(), "kho A");
        store.app.clock().advance(Duration::from_secs(2));
        open_two.send(()).unwrap();
        assert_eq!(two.await.unwrap(), "kho B");
        assert_eq!(label(&store, &parcel).await, "kho B", "bản giữ lại là nhãn cũ");
    })
    .await
    .unwrap();
}

/// Mã không ai biết, một nhánh tạm nghỉ lúc tin tới rồi trở lại: mọi khách đã trả lời, lý do ở dòng chờ còn nói "có khách chưa trả lời" không.
#[tokio::test]
async fn ly_do_cu() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        shop(&app, tree.a.as_uuid(), "A").await;
        let hook = hook_of(&app, "boss").await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        turn(&app, &north, "suspended").await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        let first = rows(&acme).await;
        assert_eq!(first[0].2.as_deref(), Some("shipping.update_undecided"));
        turn(&app, &north, "active").await;
        pass(&app, Duration::from_mins(20)).await;
        let kept = rows(&acme).await;
        assert_ne!(kept[0].2.as_deref(), Some("shipping.update_undecided"), "{kept:?}");
    })
    .await
    .unwrap();
}

/// Kiện 2 lập TRƯỚC khi tin xảy ra nhưng hãng chưa trả mã; mã đó bị gõ nhầm vào kiện 1, tin làm ở kiện 1; nhánh của kiện 1 tách đi rồi nghỉ; hãng trả mã cho kiện 2; gửi lại tin.
async fn ma_ve_sau(test: &TestDatabase, asleep: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let carrier = app.api::<FakeCarrier>().unwrap();
    carrier.set(Mood::Down);
    let (two_order, two) = packed(&app, "boss", &b, None).await;
    let (one_order, _) = packed(&app, "boss", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    if asleep {
        turn(&app, &north, "suspended").await;
    }
    carrier.set(Mood::Kind);
    next_code(&app, "X1");
    pass(&app, Duration::from_mins(40)).await;
    assert_eq!(see(&app, "boss", &two).await["tracking_code"], "X1");
    let mut said = delivered();
    let more = news("7", "KHAC", "picked_up", "2026-12-20T08:00:00Z", None);
    said.as_array_mut().unwrap().push(more[0].clone());
    assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    turn(&app, &north, "active").await;
    let sums = (paid(&app, "north", &one_order).await, paid(&app, "boss", &two_order).await);
    assert_eq!(sums, (125_000, 0), "một tin, tiền ở hai đơn: {:?}", rows(&acme).await);
}

#[tokio::test]
async fn hang_tra_ma_sau_khi_go_nham() {
    TestDatabase::run(async |test| ma_ve_sau(test, true).await).await.unwrap();
}

#[tokio::test]
async fn hang_tra_ma_sau_nhanh_dang_mo() {
    TestDatabase::run(async |test| ma_ve_sau(test, false).await).await.unwrap();
}

/// Kiện đã huỷ; hãng báo "đã giao" kèm số tiền không có thật. Tin bị từ chối: lý do có còn nói là có một số tiền phải hỏi hãng không.
#[tokio::test]
async fn so_khong_doc_duoc_o_kien_da_huy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
        ok(&store, "boss", "POST", &uri, Some(json!({"note": "thôi"}))).await;
        drain(&store).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let code = text(&parcel["tracking_code"]);
        let huge = Some(1_000_000_000_000_000);
        store.tells(news("1", &code, "delivered", "2026-12-20T08:00:00Z", huge)).await;
        drain(&store).await;
        let kept = rows(&store.default_tenant()).await;
        assert_eq!(
            kept[0].2.as_deref(),
            Some("shipping.update_amount_unreadable"),
            "{kept:?}; khoản {}",
            store.cash_of(&parcel).await
        );
    })
    .await
    .unwrap();
}
