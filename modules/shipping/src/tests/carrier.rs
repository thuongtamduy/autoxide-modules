//! Hãng giả: nhớ mọi vận đơn đã đặt theo `parcel_id`, trả lời đúng như một bộ nối tử tế, và im hay từ chối khi test bảo. Tin của nó ký HMAC-SHA256 bằng khoá riêng của từng khách.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::inbound::{InboundRequest, InboundWebhook};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::secret::{hex, hmac_sha256};
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::time::Timestamp;
use serde_json::Value;
use uuid::Uuid;

use crate::api::{
    BookRequest, BookingRef, Carrier, CarrierBooking, CarrierLabel, CarrierQuote, CarrierUpdate,
    MessageCheck, ParcelStatus, QuoteRequest,
};

/// Mã lỗi riêng của bộ nối, như một module khác.
const SILENT: &str = "fake.silent";
const REFUSED: &str = "fake.refused";
const MESSAGES: InboundWebhook = InboundWebhook::new(
    "shipping.connection.fake",
    "/api/v1/shipping/webhooks/fake",
    "Paste into the page of the carrier for tests.",
);

/// Hãng cư xử thế nào ở lệnh tới.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Mood {
    #[default]
    Kind,
    /// Không trả lời, và chưa làm gì.
    Down,
    /// Đã làm rồi mới mất kết nối.
    LostAnswer,
    /// Nói không.
    Refuses,
}

/// Hãng không bao giờ trả lời, và số câu hỏi cùng treo nhiều nhất từng thấy: "hỏi cùng lúc" kiểm bằng số này, không bằng đồng hồ của máy chạy test.
#[derive(Default)]
pub(crate) struct Hung {
    now: AtomicUsize,
    most: AtomicUsize,
}

impl Hung {
    pub(crate) async fn forever<T>(&self) -> T {
        /// Bên hỏi hết hạn chờ thì future này bị bỏ giữa chừng: chỉ `Drop` còn chạy để đếm lùi.
        struct Leaves<'a>(&'a AtomicUsize);
        impl Drop for Leaves<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        let _leaves = Leaves(&self.now);
        std::future::pending().await
    }

    pub(crate) fn most(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
pub(crate) struct Book {
    pub mood: Mood,
    /// parcel_id → (mã vận đơn, đã huỷ, tiền thu hộ).
    pub bookings: BTreeMap<Uuid, (String, bool, i64)>,
    pub calls: Vec<String>,
    pub fee: Option<i64>,
    /// Điều hãng thấy ở lần đặt gần nhất.
    pub last_to: String,
    /// Chạy trong lúc hãng đang nhận đặt, sau khi đã ghi vận đơn.
    pub next_code: Option<String>,
}

#[derive(Default)]
pub(crate) struct FakeCarrier(pub(crate) Mutex<Book>);

/// Khoá ký của khách ở hãng.
fn secret(tenant: TenantId) -> String {
    format!("secret-of-{}", tenant.as_uuid())
}

pub(crate) fn sign(tenant: TenantId, body: &[u8]) -> String {
    hex(&hmac_sha256(secret(tenant).as_bytes(), body))
}

fn silent() -> Error {
    Error::unavailable(SILENT, "No answer.")
}

impl FakeCarrier {
    pub(crate) fn set(&self, mood: Mood) {
        self.0.lock().unwrap().mood = mood;
    }

    pub(crate) fn calls(&self, what: &str) -> usize {
        self.0.lock().unwrap().calls.iter().filter(|call| *call == what).count()
    }

    /// Vận đơn đang sống ở hãng.
    pub(crate) fn live(&self) -> usize {
        self.0.lock().unwrap().bookings.values().filter(|(_, gone, _)| !gone).count()
    }

    fn does<T>(&self, call: &str, work: impl FnOnce(&mut Book) -> T) -> Result<T, Error> {
        let mut book = self.0.lock().unwrap();
        book.calls.push(call.to_owned());
        match book.mood {
            Mood::Down => Err(silent()),
            Mood::Refuses => Err(Error::conflict(REFUSED, "The carrier says no.")),
            Mood::LostAnswer => {
                work(&mut book);
                Err(silent())
            }
            Mood::Kind => Ok(work(&mut book)),
        }
    }
}

#[autoxide_kernel::async_trait]
impl Carrier for FakeCarrier {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn title(&self) -> &'static str {
        "Hãng Giả"
    }

    async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
        Ok(true)
    }

    async fn quote(
        &self,
        _: &TenantContext,
        parcel: QuoteRequest<'_>,
    ) -> Result<Option<CarrierQuote>, Error> {
        let far = parcel.to_province_code == "79";
        self.does("quote", |book| {
            let fee = book.fee.unwrap_or(20_000);
            (!far).then(|| CarrierQuote::new(fee).within_days(1, 2))
        })
    }

    async fn book(
        &self,
        _: &TenantContext,
        parcel: BookRequest<'_>,
    ) -> Result<CarrierBooking, Error> {
        let code = self.does("book", |book| {
            book.last_to = format!("{}|{}", parcel.to.name, parcel.from.name);
            let count = book.bookings.len() + 1;
            let fresh = book.next_code.take().unwrap_or_else(|| format!("FK{count:06}"));
            let booking = (fresh, false, parcel.cash_minor);
            book.bookings.entry(parcel.parcel_id).or_insert(booking).0.clone()
        })?;
        Ok(CarrierBooking::new(code.clone()).with_reference(format!("ref-{code}")))
    }

    async fn find(
        &self,
        _: &TenantContext,
        booking: BookingRef<'_>,
    ) -> Result<Option<CarrierBooking>, Error> {
        let mut book = self.0.lock().unwrap();
        book.calls.push("find".to_owned());
        // Hãng từ chối việc nào thì cũng vẫn nói thật nó đang có gì.
        if matches!(book.mood, Mood::Down | Mood::LostAnswer) {
            return Err(silent());
        }
        let known = book.bookings.get(&booking.parcel_id).filter(|(_, gone, _)| !gone);
        Ok(known.map(|(code, ..)| CarrierBooking::new(code.clone())))
    }

    async fn cancel(&self, _: &TenantContext, booking: BookingRef<'_>) -> Result<(), Error> {
        self.does("cancel", |book| {
            if let Some(known) = book.bookings.get_mut(&booking.parcel_id) {
                known.1 = true;
            }
        })
    }

    async fn label(
        &self,
        _: &TenantContext,
        booking: BookingRef<'_>,
    ) -> Result<CarrierLabel, Error> {
        let text =
            format!("%PDF-1.4\nLABEL {} NGUOI-NHAN-BI-MAT", booking.tracking_code.unwrap_or("?"));
        self.does("label", |_| CarrierLabel::new("application/pdf", text.into_bytes()))
    }

    fn webhook(&self) -> Option<InboundWebhook> {
        Some(MESSAGES)
    }

    async fn check_message(
        &self,
        tenant: &TenantContext,
        message: &InboundRequest,
    ) -> Result<MessageCheck, Error> {
        // Test thì so thường cũng được; bộ nối thật phải so trong thời gian không đổi.
        let given = message.headers().get("x-signature");
        Ok(match given == Some(sign(tenant.id(), message.body()).as_str()) {
            true => MessageCheck::Genuine,
            false => MessageCheck::Refused,
        })
    }

    fn read_message(&self, message: &InboundRequest) -> Result<Vec<CarrierUpdate>, Error> {
        let body: Value = message.json()?;
        let updates = body["updates"].as_array().cloned().unwrap_or_default();
        Ok(updates.iter().map(update).collect())
    }
}

fn update(one: &Value) -> CarrierUpdate {
    let text = |name: &str| one[name].as_str().unwrap_or_default().to_owned();
    let at = Timestamp::parse_rfc3339(&text("at")).unwrap();
    let mut update = match ParcelStatus::parse(&text("status")) {
        Some(status) => CarrierUpdate::new(text("id"), text("code"), status, at),
        None => {
            let collected = one["collected"].as_i64().unwrap_or(0);
            CarrierUpdate::cash(text("id"), text("code"), collected, at)
        }
    };
    if let Some(reason) = one["reason"].as_str() {
        update = update.because(reason);
    }
    if let Some(place) = one["place"].as_str() {
        update = update.at_place(place);
    }
    if let Some(collected) = one["collected"].as_i64() {
        update = update.collected(collected);
    }
    update
}

/// Module của bộ nối: cắm hãng vào lúc khởi động, như bộ nối thật.
pub(crate) struct Connector(pub(crate) Arc<FakeCarrier>);

impl Module for Connector {
    fn manifest(&self) -> Manifest {
        Manifest::new("fake_carrier", "A carrier for tests.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn Carrier>(self.0.clone())
    }
}

/// Tên hãng sai hay trùng thì server không chạy, thay vì hai hãng nghe lẫn tin của nhau.
#[test]
fn ten_hang() {
    struct Named(&'static str, Option<InboundWebhook>);
    #[autoxide_kernel::async_trait]
    impl Carrier for Named {
        fn name(&self) -> &'static str {
            self.0
        }
        fn title(&self) -> &'static str {
            self.0
        }
        async fn ready(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
            Ok(true)
        }
        async fn quote(
            &self,
            _: &TenantContext,
            _: QuoteRequest<'_>,
        ) -> Result<Option<CarrierQuote>, Error> {
            Ok(None)
        }
        async fn book(
            &self,
            _: &TenantContext,
            _: BookRequest<'_>,
        ) -> Result<CarrierBooking, Error> {
            Err(silent())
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
            Err(silent())
        }
        fn webhook(&self) -> Option<InboundWebhook> {
            self.1
        }
    }
    let known = |names: &[(&'static str, Option<InboundWebhook>)]| {
        let all = names.iter().map(|(name, hook)| Arc::new(Named(name, *hook)) as Arc<dyn Carrier>);
        crate::carriers::checked(all.collect()).is_ok()
    };
    for name in ["ghn", "ghtk_2"] {
        assert!(known(&[(name, None)]), "{name}");
    }
    for name in ["", "Hoa", "co cach", "import", "a/b"] {
        assert!(!known(&[(name, None)]), "{name}");
    }
    assert!(known(&[("ghn", None), ("fake", Some(MESSAGES))]));
    assert!(!known(&[("ghn", None), ("ghn", None)]), "trùng tên");
    assert!(!known(&[("ghn", Some(MESSAGES))]), "địa chỉ nhận tin mang tên hãng khác");
}
