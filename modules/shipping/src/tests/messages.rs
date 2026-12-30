//! Tin của hãng qua cổng nhận của core: câu trả lời theo lời hãng đòi, địa chỉ, khách chỉ đọc, tin trùng gửi cùng lúc.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundAnswer, InboundRequest, InboundWebhook};
use autoxide_kernel::module::{Manifest, Module, StartContext};

use super::shop::{delivered, rows};
use super::*;
use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, CarrierUpdate,
    MessageCheck, QuoteRequest,
};

/// Mã lỗi riêng của bộ nối, như một module khác.
const SILENT: &str = "fussy.silent";

/// Hãng đòi đúng chữ `OK`, có tin bắt tay, và đọc cả thân của lời từ chối.
struct Fussy;

const HOOK: InboundWebhook = InboundWebhook::new(
    "shipping.connection.fussy",
    "/api/v1/shipping/webhooks/fussy",
    "Paste into the page of the carrier for tests.",
);

fn no<T>() -> Result<T, Error> {
    Err(Error::unavailable(SILENT, "No answer."))
}

#[autoxide_kernel::async_trait]
impl Carrier for Fussy {
    fn name(&self) -> &'static str {
        "fussy"
    }
    fn title(&self) -> &'static str {
        "Hãng Khó Tính"
    }
    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }
    async fn quote(
        &self,
        _: &TenantContext,
        _: QuoteRequest<'_>,
    ) -> Result<Option<CarrierQuote>, Error> {
        no()
    }
    async fn book(&self, _: &TenantContext, _: BookRequest<'_>) -> Result<CarrierBooking, Error> {
        no()
    }
    async fn find(
        &self,
        _: &TenantContext,
        _: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        no()
    }
    async fn cancel(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<(), Error> {
        no()
    }
    async fn label(&self, _: &TenantContext, _: BookingRef<'_>) -> Result<CarrierLabel, Error> {
        no()
    }
    fn webhook(&self) -> Option<InboundWebhook> {
        Some(HOOK)
    }
    async fn check_message(
        &self,
        _: &TenantContext,
        message: &InboundRequest,
    ) -> Result<MessageCheck, Error> {
        Ok(match message.body() {
            b"hello" => MessageCheck::Answer(InboundAnswer::text(200, "text/plain", "hello back")),
            body if body.starts_with(b"news") => MessageCheck::Genuine,
            _ => MessageCheck::Refused,
        })
    }
    /// `news <số tin>`.
    fn read_message(&self, message: &InboundRequest) -> Result<Vec<CarrierUpdate>, Error> {
        let body = String::from_utf8_lossy(message.body());
        let count: usize = body.trim_start_matches("news ").parse().unwrap();
        let at = at("2026-12-20T03:00:00Z");
        let one = |at_: usize| CarrierUpdate::cash(at_.to_string(), "F1".to_owned(), 0, at);
        Ok((0..count).map(one).collect())
    }
    fn answer(&self, _: &InboundRequest) -> InboundAnswer {
        InboundAnswer::text(200, "text/plain", "OK")
    }
    fn refusal(&self) -> Option<InboundAnswer> {
        Some(InboundAnswer::text(200, "text/plain", "NO"))
    }
}

struct FussyModule;

impl Module for FussyModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("fussy_carrier", "A carrier with its own words, for tests.")
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Carrier>(Arc::new(Fussy))
    }
}

/// Địa chỉ nhận tin ở hãng `name`, từ sau `/api/v1`.
async fn hook_at(app: &TestApp, who: &str, name: &str) -> Option<String> {
    let (_, page) = call(app, who, "GET", "/shipping/carriers", None).await;
    let rows = page["data"].as_array().unwrap();
    let row = rows.iter().find(|row| row["name"] == name)?;
    let url = text(&row["webhook_url"]);
    Some(url.strip_prefix("http://localhost:8080/api/v1").unwrap().to_owned())
}

#[tokio::test]
async fn tra_loi_theo_loi_hang() {
    TestDatabase::run(async |test| {
        let app = people(builder_on(TestApp::builder(test).module(FussyModule)));
        let app = app.build().await.unwrap();
        let hook = hook_at(&app, "boss", "fussy").await.unwrap();
        assert_ne!(hook, hook_at(&app, "boss", "fake").await.unwrap());
        for (body, status, answer) in [
            ("hello", 200, "hello back"),
            ("news 2", 200, "OK"),
            // Lần hai: đúng câu của lần đầu.
            ("news 2", 200, "OK"),
            ("news 0", 200, "OK"),
            ("lie", 200, "NO"),
        ] {
            let request = app.post(&format!("/api/v1{hook}")).without_idempotency_key();
            let said = request.bytes(body.as_bytes().to_vec()).send().await.unwrap();
            assert_eq!((said.status_code().as_u16(), &*said.text()), (status, answer), "{body}");
        }
        assert_eq!(rows(&app.default_tenant()).await.len(), 2);
        // Một mẻ quá dài thì không nhận phần nào.
        let request = app.post(&format!("/api/v1{hook}")).without_idempotency_key();
        let said = request.bytes(b"news 501".to_vec()).send().await.unwrap();
        assert_eq!(said.status_code().as_u16(), 400, "{}", said.text());
        assert!(said.text().contains("shipping.message_too_long"));
        assert_eq!(rows(&app.default_tenant()).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Cả đường thật: nhận rồi job làm theo, không cần lượt theo lịch nào.
#[tokio::test]
async fn job_lam_theo() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let said = json!({"updates": [{"id": "1", "code": parcel["tracking_code"], "status": "delivered",
            "at": "2026-12-20T08:00:00Z", "collected": 125_000}]});
        let body = said.to_string().into_bytes();
        let hook = store.hook().await;
        let request = store.post(&format!("/api/v1{hook}")).without_idempotency_key();
        let signature = super::carrier::sign(store.default_tenant().id(), &body);
        let answer = request.header("x-signature", &signature).bytes(body).send().await.unwrap();
        assert_eq!(answer.status_code().as_u16(), 200, "{}", answer.text());
        assert_eq!(store.seen(&parcel).await["status"], "waiting", "hãng không phải chờ việc này");
        while store.run_jobs().await.unwrap() > 0 {}
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(minor(&store.order_seen(&order).await["amounts"], "paid_minor"), 125_000);
    })
    .await
    .unwrap();
}

/// Tám bản của cùng một tin tới cùng lúc: một dòng, một khoản tiền.
#[tokio::test]
async fn tin_trung_cung_luc() {
    TestDatabase::run(async |test| {
        let store = Arc::new(store(test).await);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order = store.order(&store.fake, &pan).await;
        let body = json!({"order_id": order["id"], "tracking_code": "X1"});
        let parcel = ok(&store, "boss", "POST", "/shipping/parcels", Some(body)).await;
        store.app.clock().set(at("2026-12-20T09:00:00Z"));
        let hook = Arc::new(store.hook().await);
        let me = store.default_tenant().id();
        let sent = (0..8).map(|_| {
            let (store, hook, clock) = (store.clone(), hook.clone(), store.app.clock().clone());
            tokio::spawn(async move {
                clock.run(async { send(&store, &hook, me, &delivered()).await.0.as_u16() }).await
            })
        });
        for sent in sent.collect::<Vec<_>>() {
            assert_eq!(sent.await.unwrap(), 200);
        }
        drain(&store).await;
        assert_eq!(rows(&store.default_tenant()).await.len(), 1);
        assert_eq!(store.seen(&parcel).await["status"], "delivered");
        assert_eq!(minor(&store.order_seen(&order).await["amounts"], "paid_minor"), 125_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Địa chỉ của khách chỉ đọc hay tạm nghỉ: hãng được bảo là không nhận, không dòng nào được ghi, và gửi lại sau thì vẫn nhận.
#[tokio::test]
async fn khach_chi_doc() {
    TestDatabase::run(async |test| {
        let app = builder(test).tenant("acme");
        let app = app.user_in("acme", "boss", BOSS, &everything()).build().await.unwrap();
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let acme = app.tenant("acme").await.unwrap();
        let hook = hook_of(&app, "boss").await;
        app.set_read_only("acme", true).await.unwrap();
        let (status, answer) = send(&app, &hook, acme.id(), &delivered()).await;
        assert_eq!((status.as_u16(), &answer["code"]), (403, &json!("tenant_read_only")));
        assert!(rows(&acme).await.is_empty());
        app.set_read_only("acme", false).await.unwrap();
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        assert_eq!(rows(&acme).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Lời ký bằng khoá của khách khác, địa chỉ không ai có: không dòng nào ở khách nào, và lõi trả lời thay module.
#[tokio::test]
async fn khoa_va_dia_chi_la() {
    TestDatabase::run(async |test| {
        let app = builder(test).tenant("acme").tenant("big");
        let app = app
            .user_in("acme", "boss", BOSS, &everything())
            .user_in("big", "chief", BOSS, &everything())
            .build()
            .await
            .unwrap();
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let (acme, big) = (app.tenant("acme").await.unwrap(), app.tenant("big").await.unwrap());
        // Hai khách, mỗi khách một kiện CÙNG mã X1.
        let mut shops = Vec::new();
        for (who, tenant) in [("boss", &acme), ("chief", &big)] {
            let org = root_of(tenant.id()).as_uuid();
            let shop = super::shop::shop_as(&app, who, org, "A").await;
            shops.push(super::shop::packed(&app, who, &shop, Some("X1")).await);
        }
        app.clock().set(at("2026-12-20T09:00:00Z"));
        let (hook, theirs) = (hook_of(&app, "boss").await, hook_of(&app, "chief").await);
        for (address, signer) in [(&hook, big.id()), (&theirs, acme.id())] {
            let (status, answer) = send(&app, address, signer, &delivered()).await;
            assert_eq!((status.as_u16(), &answer["code"]), (401, &json!("inbound.refused")));
        }
        let unknown = format!("{hook}x");
        let (status, answer) = send(&app, &unknown, acme.id(), &delivered()).await;
        assert_eq!((status.as_u16(), &answer["code"]), (404, &json!("inbound.webhook_unknown")));
        assert!(rows(&acme).await.is_empty() && rows(&big).await.is_empty());
        // Đúng khoá, đúng địa chỉ: chỉ kiện của khách đó nghe, dù khách kia có kiện cùng mã.
        assert_eq!(send(&app, &theirs, big.id(), &delivered()).await.0.as_u16(), 200);
        drain(&app).await;
        let paid = async |who: &str, one: usize| super::shop::paid(&app, who, &shops[one].0).await;
        assert_eq!((paid("boss", 0).await, paid("chief", 1).await), (0, 125_000));
        assert_eq!((rows(&acme).await.len(), rows(&big).await.len()), (0, 1));
    })
    .await
    .unwrap();
}

/// Khách tạm nghỉ: hãng được bảo là chưa nhận, không dòng nào được ghi; khách trở lại, hãng gửi lại đúng tin đó thì nhận.
#[tokio::test]
async fn khach_tam_nghi() {
    TestDatabase::run(async |test| {
        let (app, acme, _) = super::shop::acme(test).await;
        let hook = hook_of(&app, "boss").await;
        super::shop::turn(&app, &acme, "suspended").await;
        let (status, answer) = send(&app, &hook, acme.id(), &delivered()).await;
        assert_eq!((status.as_u16(), &answer["code"]), (403, &json!("tenant_suspended")));
        assert!(rows(&acme).await.is_empty());
        super::shop::turn(&app, &acme, "active").await;
        assert_eq!(send(&app, &hook, acme.id(), &delivered()).await.0.as_u16(), 200);
        assert_eq!(rows(&acme).await.len(), 1);
    })
    .await
    .unwrap();
}
