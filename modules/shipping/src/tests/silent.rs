//! Tin của hãng khi một khách thuê (nhánh đã tách) chưa trả lời được: chỉ kiện có mã do hãng trả mới nghe ngay, mọi thứ khác chờ tới khi hỏi được đủ.

use super::review14::{
    acme, delivered, fix, next_code, packed, paid, rows, see, shop, split, turn,
};
use super::review15::broken;
use super::*;

/// Kiện có mã X1 do hãng trả ở nhánh A, đã tách thành `north`; ở `acme`, kiện của nhánh B được gõ nhầm chính mã đó lúc `north` không trả lời.
struct Typo {
    app: TestApp,
    acme: TenantContext,
    north: TenantContext,
    hook: String,
    theirs: (Value, Value),
    ours: (Value, Value),
}

impl Typo {
    /// `silence`: khiến `north` thôi trả lời.
    async fn new(test: &TestDatabase, silence: Silence) -> Typo {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let theirs = packed(&app, "boss", &a, None).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        silence.falls(&app, &north).await;
        let ours = packed(&app, "boss", &b, Some("X1")).await;
        Typo { app, acme, north, hook, theirs, ours }
    }

    async fn told(&self) {
        let (status, answer) = send(&self.app, &self.hook, self.acme.id(), &delivered()).await;
        assert_eq!(status.as_u16(), 200, "{answer}");
    }

    async fn ours(&self) -> (String, i64) {
        let (order, parcel) = &self.ours;
        let status = text(&see(&self.app, "boss", parcel).await["status"]);
        (status, paid(&self.app, "boss", order).await)
    }

    async fn theirs(&self) -> (String, i64) {
        let (order, parcel) = &self.theirs;
        let status = text(&see(&self.app, "north", parcel).await["status"]);
        (status, paid(&self.app, "north", order).await)
    }
}

enum Silence {
    Suspended,
    Broken(&'static str),
}

impl Silence {
    async fn falls(self, app: &TestApp, tenant: &TenantContext) {
        match self {
            Silence::Suspended => turn(app, tenant, "suspended").await,
            Silence::Broken(table) => broken(tenant, table).await,
        }
    }
}

fn waits() -> (String, i64) {
    ("waiting".to_owned(), 0)
}

fn done() -> (String, i64) {
    ("delivered".to_owned(), 125_000)
}

/// Khách giữ mã thật đang tạm nghỉ: tin chờ quá ba ngày vẫn không vào kiện gõ nhầm, rồi về đúng kiện khi khách đó trở lại.
#[tokio::test]
async fn khach_giu_ma_tam_nghi() {
    TestDatabase::run(async |test| {
        let typo = Typo::new(test, Silence::Suspended).await;
        typo.told().await;
        typo.told().await;
        for _ in 0..5 {
            pass(&typo.app, Duration::from_days(1)).await;
        }
        assert_eq!(typo.ours().await, waits(), "tiền của kiện khác vào đơn gõ nhầm mã");
        let kept = rows(&typo.acme).await;
        let why = Some("shipping.update_undecided".to_owned());
        assert_eq!(kept, [("waiting".to_owned(), None, why)], "một tin một dòng, còn chờ");
        turn(&typo.app, &typo.north, "active").await;
        pass(&typo.app, Duration::from_mins(20)).await;
        assert_eq!((typo.theirs().await, typo.ours().await), (done(), waits()));
        audit_tenant(&typo.app, &typo.acme).await;
        audit_tenant(&typo.app, &typo.north).await;
    })
    .await
    .unwrap();
}

/// Database của khách đó hỏng.
#[tokio::test]
async fn khach_giu_ma_hong() {
    TestDatabase::run(async |test| {
        let typo = Typo::new(test, Silence::Broken("shipping_parcel")).await;
        typo.told().await;
        pass(&typo.app, Duration::from_mins(20)).await;
        assert_eq!(typo.ours().await, waits());
    })
    .await
    .unwrap();
}

/// Khách đó nghỉ hẳn: tin chờ tối đa sáu mươi ngày rồi thôi, có lý do; người vẫn ghi tay được. Tách đi đã quá lâu thì không ai còn phải chờ nó.
#[tokio::test]
async fn khach_nghi_han() {
    TestDatabase::run(async |test| {
        let typo = Typo::new(test, Silence::Suspended).await;
        typo.told().await;
        for _ in 0..7 {
            pass(&typo.app, Duration::from_days(9)).await;
        }
        let kept = rows(&typo.acme).await;
        let why = Some("shipping.update_undecided".to_owned());
        assert!(kept.is_empty() || kept == [("refused".to_owned(), None, why)], "{kept:?}");
        assert_eq!(typo.ours().await, waits());
        for _ in 0..13 {
            pass(&typo.app, Duration::from_days(10)).await;
        }
        let late = json!([{"id": "9", "code": "X1", "status": "delivered", "at": "2027-07-01T08:00:00Z", "collected": 125_000}]);
        assert!(at("2027-07-01T08:00:00Z") > typo.app.clock().now() - Duration::from_days(30));
        assert_eq!(send(&typo.app, &typo.hook, typo.acme.id(), &late).await.0.as_u16(), 200);
        assert_eq!(typo.ours().await.0, "delivered", "tách đi đã nửa năm");
    })
    .await
    .unwrap();
}

/// Mã do chính hãng trả thì không phải chờ ai.
#[tokio::test]
async fn ma_hang_tra_thi_khong_cho() {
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
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        let seen = text(&see(&app, "boss", &one).await["status"]);
        assert_eq!((seen, paid(&app, "boss", &order).await), done());
        audit_tenant(&app, &acme).await;
    })
    .await
    .unwrap();
}

/// Tin đã đưa sang nhánh và làm xong ở đó. Nhánh tạm nghỉ, mã về một kiện ở khách cũ (hãng trả hay người gõ), hãng gửi lại đúng tin đó: tiền chỉ được ghi một lần.
async fn da_dua_sang(test: &TestDatabase, given: bool, silence: Silence) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (first, one) = packed(&app, "boss", &a, Some("X1")).await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    drain(&app).await;
    assert_eq!(paid(&app, "north", &first).await, 125_000);
    assert_eq!(text(&see(&app, "north", &one).await["status"]), "delivered");
    let broken = matches!(silence, Silence::Broken(_));
    silence.falls(&app, &north).await;
    if given {
        next_code(&app, "X1");
    }
    let (second, two) = packed(&app, "boss", &b, (!given).then_some("X1")).await;
    app.clock().advance(Duration::from_hours(1));
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    for _ in 0..4 {
        pass(&app, Duration::from_days(1)).await;
    }
    let got = (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &second).await);
    assert_eq!(got, waits(), "một tin ghi tiền hai lần; {:?}", rows(&acme).await);
    if broken {
        return;
    }
    turn(&app, &north, "active").await;
    pass(&app, Duration::from_mins(20)).await;
    let sums = (paid(&app, "north", &first).await, paid(&app, "boss", &second).await);
    assert_eq!(sums, (125_000, 0), "{:?}", rows(&acme).await);
    audit_tenant(&app, &acme).await;
    audit_tenant(&app, &north).await;
}

#[tokio::test]
async fn da_dua_sang_ma_go() {
    TestDatabase::run(async |test| da_dua_sang(test, false, Silence::Suspended).await)
        .await
        .unwrap();
}

#[tokio::test]
async fn da_dua_sang_ma_hang_tra() {
    TestDatabase::run(async |test| da_dua_sang(test, true, Silence::Suspended).await)
        .await
        .unwrap();
}

/// Đọc được kiện của nhánh nhưng không đọc được sổ tin của nó: không biết nó đã làm tin này.
#[tokio::test]
async fn da_dua_sang_so_tin_hong() {
    for given in [false, true] {
        let silence = Silence::Broken("shipping_update");
        TestDatabase::run(async |test| da_dua_sang(test, given, silence).await).await.unwrap();
    }
}

/// Tin bị bỏ vì chưa ai biết mã; sau đó có người gõ mã, hãng gửi lại đúng tin đó: phải được xét lại, dù core nhớ tin đã nhận ba mươi ngày.
#[tokio::test]
async fn gui_lai_sau_khi_bi_bo() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        store.tells(delivered()).await;
        for _ in 0..4 {
            pass(&store, Duration::from_days(1)).await;
        }
        let kept = rows(&store.default_tenant()).await;
        assert_eq!(kept[0].0, "refused", "{kept:?}");
        let order = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": order["id"], "tracking_code": "X9"});
        let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        fix(&store, "boss", &parcel, "X1").await;
        store.tells(delivered()).await;
        store.tells(delivered()).await;
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(paid(&store, "boss", &order).await, 125_000);
        assert_eq!(rows(&store.default_tenant()).await.len(), 1);
        audit(&store).await;
    })
    .await
    .unwrap();
}
