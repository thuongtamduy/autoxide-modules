//! Phản ví dụ của lượt kiểm độc lập: tin hãng qua cổng nhận của core, nhãn giữ ở `files`.

use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::carrier::{FakeCarrier, Mood};
use super::shop::{
    acme, boss, delivered, news, next_code, packed, paid, rows, see, shop, split, turn,
};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, QuoteRequest,
};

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

/// Mỗi kiện một nhãn, kể cả khi in lại từ bản đang giữ; nhân viên của nhánh khác không lấy được.
#[tokio::test]
async fn nhan_cua_kien_nao() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::access::{Grant, Principal, Scope};
        let app = people(builder_on(TestApp::builder(test).module(autoxide_files::module())));
        let app = app.tenant("acme").principal_in("acme", "boss", boss());
        let app = app.publish_users().build().await.unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        born_earlier(&app).await;
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::plant(&acme).await;
        let grant = |name: &str| (name.to_owned(), Grant::new(tree.a, Scope::Subtree));
        let grants: Vec<_> = everything().into_iter().map(grant).collect();
        let branch = Principal::with_grants(Uuid::from_u128(0x10), grants).in_tenant(acme.id());
        app.users().set("branch", branch);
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
        app.api::<FakeCarrier>().unwrap().set(Mood::Down);
        assert_eq!(label("branch", &one).await, first);
        assert_eq!(label("boss", &two).await, second);
        assert_eq!(label("branch", &two).await.0, 404);
    })
    .await
    .unwrap();
}
