//! Phản ví dụ của lượt kiểm độc lập thứ hai: nhãn đang giữ, tin gửi lại rất muộn, số tiền không đọc được, mã gõ trùng ở hai tài khoản, lý do của tin bị bỏ.

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::carrier::Mood;
use super::review14::{
    acme, delivered, news, next_code, packed, paid, rows, see, shop, split, turn,
};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, QuoteRequest,
};

/// Hãng mà nhãn đổi được, như khi cửa hàng sửa vận đơn ở trang của hãng.
struct Chameleon(Arc<Mutex<String>>, Gate);

/// Lệnh in kế tiếp đọc nhãn ngay, nhưng câu trả lời chỉ về khi có người mở cửa.
type Gate = Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>;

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
        let gate = self.1.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.await;
        }
        Ok(CarrierLabel::new("application/pdf", text.into_bytes()))
    }
}

struct ChameleonModule(Arc<Mutex<String>>, Gate);

impl Module for ChameleonModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("chameleon_carrier", "A carrier whose labels change, for tests.")
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Carrier>(Arc::new(Chameleon(self.0.clone(), self.1.clone())))
    }
}

async fn label(app: &TestApp, parcel: &Value) -> (u16, String) {
    let uri = format!("/api/v1/shipping/parcels/{}/label", id(parcel));
    let answer = app.get(&uri).token("boss").send().await.unwrap();
    (answer.status_code().as_u16(), answer.text().trim_start_matches("%PDF-1.4\n").to_owned())
}

/// Khoản trả trước ghi nhầm rồi đảo lại. Giữa hai lúc đó người làm đã sửa số thu hộ ở trang của hãng và in thử; đảo khoản thì họ sửa lại ở hãng như cũ. Kiện không còn vướng gì: nhãn in ra phải nói đúng
/// số hãng đang cầm (125.000). `through`: người làm có ghi `carrier_cash_minor` ở cả hai lần, đúng như `ERRORS.md` dặn.
async fn so_tien_quay_lai(test: &TestDatabase, through: bool) {
    let says = Arc::new(Mutex::new("thu 125000".to_owned()));
    let now = |text: &str| text.clone_into(&mut says.lock().unwrap());
    let own = TestApp::builder(test).module(autoxide_files::module());
    let own = own.module(ChameleonModule(says.clone(), Gate::default()));
    let store = stock_up(people(builder_on(own)).build().await.unwrap()).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    let body = json!({"org_id": root(&store).as_uuid(), "service": {"name": "Đổi nhãn", "kind": "carrier", "carrier": "chameleon"}});
    let service = id(&ok(&store, "boss", "POST", "/shipping/services", Some(body)).await);
    let uri = format!("/shipping/services/{service}/tariffs");
    ok(&store, "boss", "POST", &uri, Some(flat(25_000))).await;
    let (order, parcel) = store.packed(&service, &pan).await;
    assert_eq!(parcel["booking"], "booked", "{parcel}");
    let one = format!("/shipping/parcels/{}", id(&parcel));
    let uri = format!("/orders/{}", id(&order));
    let pay = json!({"key": "nham", "method": "bank_transfer", "amount_minor": 25_000, "reference": "GD1"});
    ok(&store, "boss", "POST", &format!("{uri}/payments"), Some(pay)).await;
    drain(&store).await;
    assert_eq!(store.seen(&parcel).await["problem"], "shipping.cash_changed");
    // Sửa ở trang của hãng, rồi in thử.
    now("thu 100000");
    store.app.clock().advance(Duration::from_mins(1));
    assert_eq!(label(&store, &parcel).await, (200, "thu 100000".to_owned()));
    if through {
        let told = json!({"carrier_cash_minor": 100_000});
        ok(&store, "boss", "PATCH", &one, Some(told)).await;
    }
    // Khoản đó ghi nhầm: đảo lại, và sửa lại ở trang của hãng.
    let payment = text(&store.order_seen(&order).await["payments"][0]["id"]);
    let back = format!("{uri}/payments/{payment}/reverse");
    ok(&store, "boss", "POST", &back, Some(json!({"note": "ghi nhầm đơn"}))).await;
    drain(&store).await;
    now("thu 125000");
    if through {
        let told = json!({"carrier_cash_minor": 125_000});
        ok(&store, "boss", "PATCH", &one, Some(told)).await;
    }
    store.app.clock().advance(Duration::from_mins(1));
    let seen = store.seen(&parcel).await;
    assert_eq!(
        (&seen["problem"], minor(&seen, "cash_minor"), minor(&seen, "carrier_cash_minor")),
        (&Value::Null, 125_000, 125_000)
    );
    assert_eq!(
        label(&store, &parcel).await,
        (200, "thu 125000".to_owned()),
        "kiện hết vướng, đơn và hãng đều nói 125.000, mà nhãn in ra nói số khác"
    );
}

#[tokio::test]
async fn nhan_so_tien_quay_lai() {
    TestDatabase::run(async |test| so_tien_quay_lai(test, false).await).await.unwrap();
}

#[tokio::test]
async fn nhan_so_tien_quay_lai_co_bao() {
    TestDatabase::run(async |test| so_tien_quay_lai(test, true).await).await.unwrap();
}

/// Hai người in cùng lúc: câu trả lời của người bấm TRƯỚC (nhãn cũ) về sau câu của người bấm sau khi sửa ở trang của hãng (nhãn mới). Bản giữ lại phải là bản mới.
#[tokio::test]
async fn nhan_cu_ve_muon() {
    TestDatabase::run(async |test| {
        let says = Arc::new(Mutex::new("kho A".to_owned()));
        let gate = Gate::default();
        let own = TestApp::builder(test).module(autoxide_files::module());
        let own = own.module(ChameleonModule(says.clone(), gate.clone()));
        let store = Arc::new(stock_up(people(builder_on(own)).build().await.unwrap()).await);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let body = json!({"org_id": root(&store).as_uuid(), "service": {"name": "Đổi nhãn", "kind": "carrier", "carrier": "chameleon"}});
        let service = id(&ok(&store, "boss", "POST", "/shipping/services", Some(body)).await);
        let uri = format!("/shipping/services/{service}/tariffs");
        ok(&store, "boss", "POST", &uri, Some(flat(25_000))).await;
        let (_, parcel) = store.packed(&service, &pan).await;
        let (open, wait) = tokio::sync::oneshot::channel();
        *gate.lock().unwrap() = Some(wait);
        let slow = {
            let (store, parcel) = (store.clone(), parcel.clone());
            let clock = store.app.clock().clone();
            tokio::spawn(async move { clock.run(async { label(&store, &parcel).await }).await })
        };
        while gate.lock().unwrap().is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        "kho B".clone_into(&mut says.lock().unwrap());
        store.app.clock().advance(Duration::from_secs(1));
        assert_eq!(label(&store, &parcel).await.1, "kho B");
        store.app.clock().advance(Duration::from_secs(5));
        open.send(()).unwrap();
        assert_eq!(slow.await.unwrap().1, "kho A");
        assert_eq!(label(&store, &parcel).await.1, "kho B", "bản giữ lại là nhãn cũ");
    })
    .await
    .unwrap();
}

/// Đơn đã giao; người mua đòi xoá dữ liệu, `orders` bỏ ngay số điện thoại, email. Nhãn đang giữ (có số điện thoại, địa chỉ) có còn in ra được không, khi chính hãng không còn trả lời.
#[tokio::test]
async fn nhan_sau_khi_xoa_du_lieu() {
    TestDatabase::run(async |test| {
        let own = TestApp::builder(test).module(autoxide_files::module());
        let store = stock_up(people(builder_on(own)).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        assert_eq!(label(&store, &parcel).await.0, 200);
        store.say(&parcel, json!({"status": "delivered", "collected_minor": 125_000})).await;
        drain(&store).await;
        let tenant = store.default_tenant();
        erase(&store, &tenant).await;
        drain(&store).await;
        let seen = store.order_seen(&order).await;
        assert!(!seen.to_string().contains("0912345678"), "đơn đã bỏ số điện thoại: {seen}");
        store.carrier().set(Mood::Down);
        let (status, body) = label(&store, &parcel).await;
        assert_ne!(status, 200, "người mua đã đòi xoá, mà bản nhãn giữ ở đây vẫn đưa ra: {body}");
    })
    .await
    .unwrap();
}

async fn erase(app: &TestApp, tenant: &TenantContext) {
    use autoxide_kernel::privacy::Subject;
    let subject = Subject::Email("ada@example.com".to_owned());
    app.modules().personal_data().subjects().erase(tenant, &subject).await.unwrap();
}

/// Tin làm xong ở kiện 1; 62 ngày sau sổ tin đã dọn; hãng cấp lại mã đó cho kiện 2, rồi gửi lại đúng tin cũ (kể chuyện hai tháng trước khi kiện 2 có mặt). Mọi khách đều đang mở.
async fn gui_lai_rat_muon(test: &TestDatabase, days: i64) {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000, 9).await;
    let order = store.order(&store.fake, &pan).await;
    let body = json!({"order_id": order["id"], "tracking_code": "X1"});
    ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
    store.app.clock().set(at("2026-12-20T09:00:00Z"));
    store.tells(delivered()).await;
    drain(&store).await;
    assert_eq!(paid(&store, "boss", &order).await, 125_000);
    for _ in 0..days {
        pass(&store, Duration::from_hours(23)).await;
    }
    next_code(&store, "X1");
    let (second, parcel) = store.packed(&store.fake, &pan).await;
    assert_eq!(parcel["tracking_code"], "X1");
    store.tells(delivered()).await;
    pass(&store, Duration::from_mins(20)).await;
    // Tin có tiền: nói ngay vì sao nó không được làm, báo cửa hàng sau một ngày, rồi mới đóng. Tiền không ghi lần nữa ở chặng nào.
    for state in ["waiting", "refused"] {
        let sums = (paid(&store, "boss", &order).await, paid(&store, "boss", &second).await);
        let kept = rows(&store.default_tenant()).await;
        assert_eq!(sums, (125_000, 0), "một tin, tiền ở hai đơn: {kept:?}");
        if days > 60 {
            let old = Some("shipping.update_too_old".to_owned());
            assert_eq!(kept, [(state.to_owned(), None, old)], "người xem không thấy vì sao");
        }
        for _ in 0..3 {
            pass(&store, Duration::from_days(1)).await;
        }
    }
    let sent = store.api::<FakeNotifier>().unwrap().sent();
    let told = sent.iter().filter(|one| one.kind == "shipping.update_waiting").count();
    assert_eq!(told, usize::from(days > 60), "báo đúng một lần, và chỉ khi có tin phải hỏi");
}

#[tokio::test]
async fn gui_lai_sau_62_ngay() {
    TestDatabase::run(async |test| gui_lai_rat_muon(test, 62).await).await.unwrap();
}

#[tokio::test]
async fn gui_lai_sau_40_ngay_doi_chung() {
    TestDatabase::run(async |test| gui_lai_rat_muon(test, 40).await).await.unwrap();
}

/// Hãng báo một số tiền ngoài khoảng (âm: hoàn lại cho người mua; hay quá lớn): hãng nhận 200, vậy phải có chỗ cho người thấy là có một số không hiểu được.
#[tokio::test]
async fn so_tien_khong_doc_duoc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let code = text(&parcel["tracking_code"]);
        let said = json!([{"id": "1", "code": code, "status": null, "at": "2026-12-20T08:00:00Z", "collected": -125_000}]);
        store.tells(said).await;
        drain(&store).await;
        let kept = rows(&store.default_tenant()).await;
        assert!(
            kept.iter().any(|(state, _, problem)| state != "applied" && problem.is_some()),
            "hãng nói một số tiền, tin ghi là đã làm và không ai được báo: {kept:?}; khoản {}",
            store.cash_of(&parcel).await
        );
    })
    .await
    .unwrap();
}

/// Số tiền không đọc được đi cùng một trạng thái: trạng thái vẫn được làm, và tin vẫn kêu.
#[tokio::test]
async fn so_tien_khong_doc_duoc_kem_trang_thai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let code = text(&parcel["tracking_code"]);
        let huge = Some(1_000_000_000_000_000);
        store.tells(news("1", &code, "delivered", "2026-12-20T08:00:00Z", huge)).await;
        drain(&store).await;
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(paid(&store, "boss", &order).await, 0);
        let kept = rows(&store.default_tenant()).await;
        let (state, _, problem) = &kept[0];
        assert_eq!(state, "applied");
        assert_eq!(problem.as_deref(), Some("shipping.update_amount_unreadable"));
    })
    .await
    .unwrap();
}

/// Hai khách, hai tài khoản ở hãng. Kiện P của `acme` bị GÕ NHẦM mã X1; X1 là vận đơn thật của kiện Q ở `north` (cũng gõ tay, đúng). Gộp `north` vào `acme`. Tin về X1 tới địa chỉ của `north`.
/// Địa chỉ nói rõ nó là của tài khoản `north`: tiền vào Q, không vào P.
async fn ma_go_o_hai_tai_khoan(test: &TestDatabase, merged: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let theirs = hook_of(&app, "north").await;
    let (p_order, _) = packed(&app, "boss", &b, Some("X1")).await;
    let (q_order, _) = packed(&app, "north", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    let (signer, who) = match merged {
        true => {
            app.merge_tenant("north", "acme", tree.root).await.unwrap();
            drain(&app).await;
            (acme.id(), "boss")
        }
        false => (north.id(), "north"),
    };
    assert_eq!(send(&app, &theirs, signer, &delivered()).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let sums = (paid(&app, "boss", &p_order).await, paid(&app, who, &q_order).await);
    let waits = rows(&acme).await;
    assert_eq!(sums, (0, 125_000), "tiền của Q vào đơn của P: {waits:?}");
}

#[tokio::test]
async fn ma_go_o_hai_tai_khoan_sau_khi_gop() {
    TestDatabase::run(async |test| ma_go_o_hai_tai_khoan(test, true).await).await.unwrap();
}

#[tokio::test]
async fn ma_go_o_hai_tai_khoan_doi_chung() {
    TestDatabase::run(async |test| ma_go_o_hai_tai_khoan(test, false).await).await.unwrap();
}

/// Mã do CHÍNH HÃNG trả cho kiện, hãng chỉ báo ngày (giờ 00:00, trước lúc lập kiện vài giờ), và một nhánh đã tách không liên quan đang tạm nghỉ. Tin chờ 60 ngày rồi bị bỏ: lý do nói gì.
#[tokio::test]
async fn ly_do_cua_tin_bi_bo() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        turn(&app, &north, "suspended").await;
        next_code(&app, "X1");
        let (order, one) = packed(&app, "boss", &b, None).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = news("1", "X1", "delivered", "2026-12-20T00:00:00Z", Some(125_000));
        assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
        let first = rows(&acme).await;
        assert_eq!(first[0].2.as_deref(), Some("shipping.update_undecided"), "{first:?}");
        let mut last = first.clone();
        for _ in 0..70 {
            pass(&app, Duration::from_hours(23)).await;
            last = rows(&acme).await;
            if last.iter().any(|(state, ..)| state == "refused") {
                break;
            }
        }
        let (order, one) =
            (paid(&app, "boss", &order).await, text(&see(&app, "boss", &one).await["status"]));
        assert!(
            !last.iter().any(|row| row.2.as_deref() == Some("shipping.tracking_code_unknown")),
            "mã là do hãng trả và kiện có mang nó, mà lý do là không ai biết mã; đơn {order}, kiện {one}, lúc đầu {first:?}, cuối {last:?}"
        );
    })
    .await
    .unwrap();
}
