//! Phản ví dụ của lượt kiểm độc lập: tin hãng qua cổng nhận của core, nhãn giữ ở `files`, gói không có bộ nối.

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::FakePlans;

use super::carrier::{FakeCarrier, Mood};
use super::review14::{
    acme, boss, delivered, news, next_code, packed, paid, rows, see, shop, split, turn,
};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, QuoteRequest,
};

/// Hai tài khoản trùng mã vận đơn, mã tin VÀ nội dung. Tin của tài khoản `acme` đã làm ở kiện 1 (mã gõ). `north` gộp vào; tin của tài khoản `north` về kiện 2 (mã HÃNG TRẢ cho tài khoản `north`).
/// `before`: tin thứ hai tới trước lượt gộp thì chữ ký còn nói rõ tài khoản, và nó được làm. Tới sau thì máy không phân biệt được nó với tin đầu được gửi lại (`review20.rs`), nên người xem.
async fn cung_noi_dung(test: &TestDatabase, before: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    let (one_order, _) = packed(&app, "boss", &b, Some("X1")).await;
    next_code(&app, "X1");
    let (two_order, two) = packed(&app, "north", &a, None).await;
    assert_eq!(two["tracking_code"], "X1");
    let theirs = hook_of(&app, "north").await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &one_order).await, 125_000);
    if before {
        assert_eq!(send(&app, &theirs, north.id(), &delivered()).await.0.as_u16(), 200);
        drain(&app).await;
    }
    app.merge_tenant("north", "acme", tree.root).await.unwrap();
    drain(&app).await;
    if !before {
        assert_eq!(send(&app, &theirs, acme.id(), &delivered()).await.0.as_u16(), 200);
    }
    pass(&app, Duration::from_mins(20)).await;
    let got =
        (text(&see(&app, "boss", &two).await["status"]), paid(&app, "boss", &two_order).await);
    let kept = rows(&acme).await;
    if before {
        assert_eq!(got, ("delivered".to_owned(), 125_000), "{kept:?}");
    } else {
        assert_eq!(got, ("waiting".to_owned(), 0), "{kept:?}");
        let undecided = Some("shipping.update_undecided".to_owned());
        assert!(kept.contains(&("waiting".to_owned(), None, undecided)), "{kept:?}");
    }
}

#[tokio::test]
async fn cung_noi_dung_sau_khi_gop() {
    TestDatabase::run(async |test| cung_noi_dung(test, false).await).await.unwrap();
}

#[tokio::test]
async fn cung_noi_dung_truoc_khi_gop() {
    TestDatabase::run(async |test| cung_noi_dung(test, true).await).await.unwrap();
}

/// Tin đã làm ở nhánh; nhánh tạm nghỉ; hãng gửi lại, tin chờ (nhớ là từng đưa đi). Hết 60 ngày thì bị bỏ; hãng gửi lại lần nữa: dấu "từng đưa đi" có còn không.
#[tokio::test]
async fn quen_dau_da_dua_di() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        let (first, _) = packed(&app, "boss", &a, Some("X1")).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        drain(&app).await;
        assert_eq!(paid(&app, "north", &first).await, 125_000);
        turn(&app, &north, "suspended").await;
        next_code(&app, "X1");
        let (second, _) = packed(&app, "boss", &b, None).await;
        app.clock().advance(Duration::from_hours(1));
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        for _ in 0..7 {
            pass(&app, Duration::from_days(9)).await;
        }
        let dropped = rows(&acme).await;
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(
            paid(&app, "boss", &second).await,
            0,
            "một tin, tiền ở hai đơn; lúc bị bỏ {dropped:?}, nay {:?}",
            rows(&acme).await
        );
    })
    .await
    .unwrap();
}

/// Tin không có mã tin dùng được: bộ nối quên một trường thì tiền trong tin vẫn không mất.
#[tokio::test]
async fn tin_khong_dung_duoc() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let mut said = news("", "x", "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        said[0]["code"] = parcel["tracking_code"].clone();
        let hook = store.hook().await;
        let (status, _) = send(&store, &hook, store.default_tenant().id(), &said).await;
        drain(&store).await;
        assert!(status.is_success(), "{status}");
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(paid(&store, "boss", &order).await, 125_000);
        // Mã quá dài cũng vậy; gửi lại đúng tin thì không thêm gì, số tiền khác thì là tin khác (một người xem).
        let mut long = said.clone();
        long[0]["id"] = json!("m".repeat(201));
        for said in [&said, &long, &long] {
            assert!(send(&store, &hook, store.default_tenant().id(), said).await.0.is_success());
            drain(&store).await;
        }
        assert_eq!(rows(&store.default_tenant()).await.len(), 2);
        assert_eq!(paid(&store, "boss", &order).await, 125_000);
        // Không có mã vận đơn thì không nói về kiện nào: nhận rồi thôi.
        let none = news("9", " ", "delivered", "2026-12-20T08:00:00Z", Some(125_000));
        assert!(send(&store, &hook, store.default_tenant().id(), &none).await.0.is_success());
        drain(&store).await;
        assert_eq!(rows(&store.default_tenant()).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Nhiều mẻ chồng nhau, mỗi mẻ một thứ tự khác, cùng lúc với job: không khoá chết, mỗi tin một dòng, mỗi kiện một khoản.
#[tokio::test]
async fn me_chong_nhau() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, 20).await;
        let mut made = Vec::new();
        for _ in 0..4 {
            made.push(store.packed(&store.fake, &pan).await);
        }
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let all: Vec<Value> = (0..4)
            .flat_map(|at_| {
                let code = text(&made[at_].1["tracking_code"]);
                ["picked_up", "in_transit", "delivered"].into_iter().enumerate().map(
                    move |(hour, status)| {
                        let sum = (status == "delivered").then_some(125_000);
                        let when = format!("2026-12-20T0{}:00:00Z", 5 + hour);
                        news(&format!("{hour}"), &code, status, &when, sum)[0].clone()
                    },
                )
            })
            .collect();
        let hook = Arc::new(store.hook().await);
        let me = store.default_tenant().id();
        let sent = (0..10usize).map(|turn| {
            let mut batch = all.clone();
            batch.rotate_left(turn);
            if turn % 2 == 1 {
                batch.reverse();
            }
            batch.truncate(12 - turn / 2);
            let (store, hook, clock) = (store.clone(), hook.clone(), store.app.clock().clone());
            tokio::spawn(async move {
                clock.run(async { send(&store, &hook, me, &json!(batch)).await }).await
            })
        });
        for sent in sent.collect::<Vec<_>>() {
            let (status, answer) = sent.await.unwrap();
            assert_eq!(status.as_u16(), 200, "{answer}");
        }
        pass(&store, Duration::from_mins(20)).await;
        let kept = rows(&store.default_tenant()).await;
        assert_eq!(kept.len(), 12, "{kept:?}");
        for (order, parcel) in &made {
            assert_eq!(store.seen(parcel).await["status"], "delivered");
            assert_eq!(paid(&store, "boss", order).await, 125_000);
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Tin tới đúng lúc mã chuyển từ kiện này sang kiện kia: tiền ở đúng một đơn.
#[tokio::test]
async fn doi_ma_dung_luc_tin_toi() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, 40).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let hook = Arc::new(store.hook().await);
        let me = store.default_tenant().id();
        for round in 0..6 {
            let code = format!("X{round}");
            let mut made = Vec::new();
            for typed in [code.clone(), format!("Z{round}")] {
                let order = store.order(&store.fake, &pan).await;
                let body = json!({"order_id": order["id"], "tracking_code": typed});
                let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
                made.push((order, parcel));
            }
            let said = news("1", &code, "delivered", "2026-12-20T09:00:00Z", Some(125_000));
            let tell = || {
                let (store, hook, said) = (store.clone(), hook.clone(), said.clone());
                let clock = store.app.clock().clone();
                tokio::spawn(async move {
                    clock.run(async { send(&store, &hook, me, &said).await.0.as_u16() }).await
                })
            };
            let moves = {
                let (store, code) = (store.clone(), code.clone());
                let (one, two) = (made[0].1.clone(), made[1].1.clone());
                let clock = store.app.clock().clone();
                tokio::spawn(async move {
                    clock
                        .run(async {
                            let uri = format!("/shipping/parcels/{}", id(&one));
                            let body = json!({"tracking_code": format!("Y{round}")});
                            call(&store, "boss", "PATCH", &uri, Some(body)).await;
                            let uri = format!("/shipping/parcels/{}", id(&two));
                            let body = json!({"tracking_code": code});
                            call(&store, "boss", "PATCH", &uri, Some(body)).await;
                        })
                        .await;
                })
            };
            let (first, second) = (tell(), tell());
            assert_eq!((first.await.unwrap(), second.await.unwrap()), (200, 200));
            moves.await.unwrap();
            assert_eq!(tell().await.unwrap(), 200);
            pass(&store, Duration::from_mins(20)).await;
            let sums =
                (paid(&store, "boss", &made[0].0).await, paid(&store, "boss", &made[1].0).await);
            assert_eq!(sums.0 + sums.1, 125_000, "lượt {round}: {sums:?}");
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mẻ dài nhất được nhận: được làm hết.
#[tokio::test]
async fn me_dai_nhat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let code = text(&parcel["tracking_code"]);
        let mut all: Vec<Value> = (0..499)
            .map(|at_| {
                news(
                    &format!("n{at_}"),
                    &format!("U{at_}"),
                    "picked_up",
                    "2026-12-20T05:00:00Z",
                    None,
                )[0]
                .clone()
            })
            .collect();
        all.push(
            news("last", &code, "delivered", "2026-12-20T08:00:00Z", Some(125_000))[0].clone(),
        );
        let body = json!({"updates": all}).to_string().into_bytes();
        let signature = super::carrier::sign(store.default_tenant().id(), &body);
        let hook = store.hook().await;
        let request = store.post(&format!("/api/v1{hook}")).without_idempotency_key();
        let answer = request.header("x-signature", &signature).bytes(body).send().await.unwrap();
        assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
        drain(&store).await;
        assert_eq!(rows(&store.default_tenant()).await.len(), 500);
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(paid(&store, "boss", &order).await, 125_000);
    })
    .await
    .unwrap();
}

/// Gói đã bỏ bộ nối: nhân viên có đặt được vận đơn MỚI ở hãng đó cho một đơn đang đi cách khác không.
#[tokio::test]
async fn goi_khong_co_bo_noi_van_dat_moi() {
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
        let before = order_at(&app, "boss", "truoc", org, &shop.fake, &[(&shop.pan, 1)]).await;
        plans.set_modules(
            acme.id(),
            &["content", "catalog", "customers", "inventory", "orders", "shipping"],
        );
        // Đơn lập SAU khi gói đổi, người mua chọn cách tự giao.
        let order = order_at(&app, "boss", "sau", org, &own, &[(&shop.pan, 1)]).await;
        let carrier = app.api::<FakeCarrier>().unwrap();
        let body = json!({"order_id": order["id"], "service_id": shop.fake});
        let (status, answer) = call(&app, "boss", "POST", "/shipping/parcels", Some(body)).await;
        assert_eq!(status.as_u16(), 409, "{answer}");
        assert_eq!(answer["code"], "shipping.carrier_not_available");
        assert_eq!(carrier.calls("book"), 0);
        // Đơn mà người mua đã chọn hãng đó, trước lúc đổi gói, thì vẫn đi được, dù lệnh nói rõ cách giao hay không.
        let body = json!({"order_id": before["id"], "service_id": shop.fake});
        let parcel = ok(&app, "boss", "POST", "/shipping/parcels", Some(body)).await;
        drain(&app).await;
        assert_eq!(see(&app, "boss", &parcel).await["booking"], "booked");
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

struct Printed {
    store: Store,
    says: Arc<Mutex<String>>,
    order: Value,
    parcel: Value,
}

impl Printed {
    async fn new(test: &TestDatabase) -> Printed {
        let says = Arc::new(Mutex::new("12 Trang Tien, thu 125000".to_owned()));
        let own = TestApp::builder(test).module(autoxide_files::module());
        let own = own.module(ChameleonModule(says.clone()));
        let store = stock_up(people(builder_on(own)).build().await.unwrap()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let body = json!({"org_id": root(&store).as_uuid(), "service": {"name": "Đổi nhãn", "kind": "carrier", "carrier": "chameleon"}});
        let service = id(&ok(&store, "boss", "POST", "/shipping/services", Some(body)).await);
        let uri = format!("/shipping/services/{service}/tariffs");
        ok(&store, "boss", "POST", &uri, Some(flat(25_000))).await;
        let (order, parcel) = store.packed(&service, &pan).await;
        assert_eq!(parcel["booking"], "booked", "{parcel}");
        Printed { store, says, order, parcel }
    }

    async fn label(&self, query: &str) -> String {
        let uri = format!("/api/v1/shipping/parcels/{}/label{query}", id(&self.parcel));
        let answer = self.store.get(&uri).token("boss").send().await.unwrap();
        assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
        answer.text().trim_start_matches("%PDF-1.4\n").to_owned()
    }

    fn now(&self, says: &str) {
        says.clone_into(&mut self.says.lock().unwrap());
    }
}

/// Đơn đổi địa chỉ; nhân viên sửa ở trang của hãng rồi báo `carrier_has_address: true` đúng như `ERRORS.md` dặn; in nhãn: địa chỉ nào.
#[tokio::test]
async fn nhan_sau_khi_sua_dia_chi() {
    TestDatabase::run(async |test| {
        let printed = Printed::new(test).await;
        let store = &printed.store;
        assert!(printed.label("").await.contains("12 Trang Tien"));
        let moved = json!({"address": {"recipient_name": "Ada Example", "recipient_phone": "0912345678", "province_code": "01", "commune_code": "00004", "line": "99 Khac"}});
        ok(store, "boss", "PATCH", &format!("/orders/{}", id(&printed.order)), Some(moved)).await;
        drain(store).await;
        assert_eq!(store.seen(&printed.parcel).await["problem"], "shipping.address_changed");
        printed.now("99 Khac, thu 125000");
        // Sửa ở trang của hãng rồi mà chưa báo ở đây: bản giữ cũng không còn dùng được.
        assert!(printed.label("").await.contains("99 Khac"));
        let uri = format!("/shipping/parcels/{}", id(&printed.parcel));
        let told = json!({"carrier_has_address": true});
        let seen = ok(store, "boss", "PATCH", &uri, Some(told)).await;
        assert_eq!(seen["problem"], Value::Null, "{seen}");
        let label = printed.label("").await;
        assert!(label.contains("99 Khac"), "kiện không còn vướng gì, mà nhãn in ra là: {label}");
        // Số tiền thu hộ cũng vậy.
        printed.now("99 Khac, thu 100000");
        let told = json!({"carrier_cash_minor": 100_000});
        ok(store, "boss", "PATCH", &uri, Some(told)).await;
        assert!(printed.label("").await.contains("thu 100000"));
    })
    .await
    .unwrap();
}

/// Hãng làm lại nhãn hai lần, lần cuối giống lần đầu: bản đang giữ phải là bản cuối.
#[tokio::test]
async fn nhan_quay_ve_ban_dau() {
    TestDatabase::run(async |test| {
        let printed = Printed::new(test).await;
        printed.now("kho A");
        assert_eq!(printed.label("").await, "kho A");
        printed.store.app.clock().advance(Duration::from_mins(1));
        printed.now("kho B");
        assert_eq!(printed.label("?again=true").await, "kho B");
        printed.store.app.clock().advance(Duration::from_mins(1));
        printed.now("kho A");
        assert_eq!(printed.label("?again=true").await, "kho A");
        assert_eq!(printed.label("").await, "kho A", "in lại không phải bản hãng vừa đưa");
    })
    .await
    .unwrap();
}

/// Khách cũ không còn file nhãn nào của kiện đã đi, và nhãn của kiện ở lại không sang; nhân viên của nhánh khác không lấy được nhãn; mỗi lần lấy một dòng nhật ký.
#[tokio::test]
async fn nhan_o_khach_nao() {
    TestDatabase::run(async |test| {
        let app = people(builder_on(TestApp::builder(test).module(autoxide_files::module())));
        let app = app.tenant("acme").placement("spare").principal_in("acme", "boss", boss());
        let app = app.publish_users().build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        born_earlier(&app).await;
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::plant(&acme).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let (_, one) = packed(&app, "boss", &a, None).await;
        let (_, two) = packed(&app, "boss", &b, None).await;
        let label = async |who: &str, parcel: &Value| {
            let uri = format!("/api/v1/shipping/parcels/{}/label", id(parcel));
            let answer = app.get(&uri).token(who).send().await.unwrap();
            (answer.status_code().as_u16(), answer.text().to_owned())
        };
        let (first, second) = (label("boss", &one).await, label("boss", &two).await);
        assert_eq!((first.0, second.0), (200, 200));
        assert_ne!(first.1, second.1);
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        assert_eq!((labels_of(&acme).await, labels_of(&north).await), (1, 1));
        app.api::<FakeCarrier>().unwrap().set(Mood::Down);
        assert_eq!(label("north", &one).await, first);
        assert_eq!(label("boss", &two).await, second);
        assert_eq!(label("north", &two).await.0, 404);
        // Gộp về: vẫn đúng nhãn của từng kiện.
        app.merge_tenant("north", "acme", tree.root).await.unwrap();
        drain(&app).await;
        assert_eq!(label("boss", &one).await, first);
        assert_eq!(label("boss", &two).await, second);
        assert_eq!(labels_of(&acme).await, 2);
    })
    .await
    .unwrap();
}

async fn labels_of(tenant: &TenantContext) -> i64 {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    let read = autoxide_testkit::all_tenants(tenant.database()).read_latest();
    let sql = "SELECT count(*) AS total FROM files_file WHERE name LIKE 'label-%' AND tenant_id = :holder";
    let sql = read.sql(sql).bind("holder", tenant.id().as_uuid());
    let rows: Vec<(i64,)> = sql.all().await.unwrap();
    rows[0].0
}

/// Gói có `shipping` mà không có `files`: nhãn vẫn in được.
#[tokio::test]
async fn goi_khong_co_files() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        let app = builder_on(TestApp::builder(test).module(autoxide_files::module()));
        let app = app.tenant("acme").plans(&plans);
        let app = app.user_in("acme", "boss", BOSS, &everything()).build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let acme = app.tenant("acme").await.unwrap();
        let shop = shop(&app, root_of(acme.id()).as_uuid(), "A").await;
        let (_, one) = packed(&app, "boss", &shop, None).await;
        let kept = ["content", "catalog", "customers", "inventory", "orders", "shipping"];
        plans.set_modules(acme.id(), &kept);
        let uri = format!("/api/v1/shipping/parcels/{}/label", id(&one));
        for _ in 0..2 {
            let answer = app.get(&uri).token("boss").send().await.unwrap();
            assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
        }
    })
    .await
    .unwrap();
}

/// Khoá của nhánh đã tách ký tin gửi tới địa chỉ khách cũ: không nói được gì về kiện đặt bằng tài khoản khách cũ, ở khách nào cũng vậy; và khách lạ thì bị từ chối.
#[tokio::test]
async fn khoa_khach_khac() {
    TestDatabase::run(async |test| {
        let (app, acme, tree) = acme(test).await;
        let a = shop(&app, tree.a.as_uuid(), "A").await;
        let b = shop(&app, tree.b.as_uuid(), "B").await;
        let hook = hook_of(&app, "boss").await;
        next_code(&app, "X1");
        let (one_order, one) = packed(&app, "boss", &a, None).await;
        let (two_order, two) = packed(&app, "boss", &b, Some("X2")).await;
        let north = split(&app, "acme", tree.a, "north", "spare").await;
        drain(&app).await;
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let mut both = delivered();
        both.as_array_mut()
            .unwrap()
            .push(news("2", "X2", "delivered", "2026-12-20T08:00:00Z", Some(125_000))[0].clone());
        let theirs = hook_of(&app, "north").await;
        let stranger = app.default_tenant().id();
        for (address, signer) in
            [(&hook, north.id()), (&theirs, north.id()), (&theirs, acme.id()), (&hook, stranger)]
        {
            let (status, _) = send(&app, address, signer, &both).await;
            // Khoá của khách cùng gốc thì đúng chữ ký, nhưng chỉ nói được về kiện của tài khoản mình.
            assert!(signer != stranger || !status.is_success(), "{status}");
        }
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(text(&see(&app, "north", &one).await["status"]), "waiting");
        assert_eq!(text(&see(&app, "boss", &two).await["status"]), "waiting");
        assert_eq!(paid(&app, "north", &one_order).await + paid(&app, "boss", &two_order).await, 0);
        // Đúng khoá thì cả hai đều nghe.
        assert_eq!(send(&app, &hook, acme.id(), &both).await.0.as_u16(), 200);
        pass(&app, Duration::from_mins(20)).await;
        assert_eq!(paid(&app, "north", &one_order).await, 125_000);
        assert_eq!(paid(&app, "boss", &two_order).await, 125_000);
    })
    .await
    .unwrap();
}

/// Tin làm xong ở kiện 1 (nhánh A) TRƯỚC lúc tách, nên dòng của nó sang `north` và khách cũ không còn dấu gì. `north` tạm nghỉ; mã về kiện 2 ở khách cũ; hãng gửi lại tin đó, `mixed`: chung mẻ với một tin khác
/// (nên sổ của core không nhận ra).
async fn lam_truoc_khi_tach(test: &TestDatabase, given: bool, mixed: bool) {
    let (app, acme, tree) = acme(test).await;
    let a = shop(&app, tree.a.as_uuid(), "A").await;
    let b = shop(&app, tree.b.as_uuid(), "B").await;
    let hook = hook_of(&app, "boss").await;
    let (first, _) = packed(&app, "boss", &a, Some("X1")).await;
    app.clock().set(at("2026-12-20T09:00:00Z"));
    assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
    drain(&app).await;
    assert_eq!(paid(&app, "boss", &first).await, 125_000);
    let north = split(&app, "acme", tree.a, "north", "spare").await;
    drain(&app).await;
    turn(&app, &north, "suspended").await;
    if given {
        next_code(&app, "X1");
    }
    let (second, _) = packed(&app, "boss", &b, (!given).then_some("X1")).await;
    app.clock().advance(Duration::from_hours(1));
    let mut said = delivered();
    if mixed {
        let more = news("7", "KHAC", "picked_up", "2026-12-20T08:00:00Z", None);
        said.as_array_mut().unwrap().push(more[0].clone());
    }
    assert_eq!(send(&app, &hook, acme.id(), &said).await.0.as_u16(), 200);
    pass(&app, Duration::from_mins(20)).await;
    let again = paid(&app, "boss", &second).await;
    turn(&app, &north, "active").await;
    pass(&app, Duration::from_mins(20)).await;
    let sums = (paid(&app, "north", &first).await, again, paid(&app, "boss", &second).await);
    assert_eq!(sums, (125_000, 0, 0), "một tin, tiền ở hai đơn: {:?}", rows(&acme).await);
}

#[tokio::test]
async fn lam_truoc_khi_tach_ma_hang_tra() {
    TestDatabase::run(async |test| lam_truoc_khi_tach(test, true, true).await).await.unwrap();
}

#[tokio::test]
async fn lam_truoc_khi_tach_ma_go() {
    TestDatabase::run(async |test| lam_truoc_khi_tach(test, false, true).await).await.unwrap();
}

#[tokio::test]
async fn lam_truoc_khi_tach_doi_chung() {
    TestDatabase::run(async |test| lam_truoc_khi_tach(test, true, false).await).await.unwrap();
}
