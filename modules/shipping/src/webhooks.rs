//! Địa chỉ nhận tin của hãng: `POST /shipping/webhooks/{carrier}/{token}`. Mỗi khách thuê một địa chỉ cho mỗi hãng.
//!
//! - `token` nêu khách và một mã dẫn xuất từ khoá của khách đó (HMAC trên tên hãng): không lưu ở đâu, không đoán được. Nó chỉ để tìm khách; chữ ký của hãng do bộ nối kiểm bằng khoá bí
//!   mật của khách đó, trên đúng các byte đã nhận.
//! - Sau khi tách hay gộp, hãng vẫn gửi tới địa chỉ cũ: core biết dữ liệu của khách đó đã sang đâu (`link_tenants`), và chỉ kiện đặt bằng tài khoản của khách ghi trong địa chỉ
//!   (`Parcel::booked_in`) mới nghe tin tới đó. Vì vậy tài khoản của khách này không bao giờ nói được gì về kiện của khách kia.
//! - Khung nhận webhook của core (`unstable::provider`) còn thử nghiệm nên không dùng (`docs/CORE-REQUESTS.md`).

use autoxide_kernel::error::Error;
use autoxide_kernel::http::Headers;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantId, link_token};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::api::CarrierMessage;
use crate::service::ShippingService;

const PURPOSE: &str = "shipping.webhook";
/// Một request nêu nhiều hơn chừng này tin thì không phải là một tin nhắn, mà là một file.
const UPDATES_MAX: usize = 500;

/// Mở khách ghi trong địa chỉ, và các khách dữ liệu của nó đã sang.
pub(crate) const RECEIVE: CrossTenant = CrossTenant::new(
    "shipping.receive_updates",
    "Open the tenant named by the address a carrier sends updates to, and those its parcels went to in a split or merge.",
);

fn unknown() -> Error {
    Error::not_found("shipping.webhook_unknown", "There is no such address.")
}

fn signed(key: &[u8; 32], carrier: &str) -> Result<Hmac<Sha256>, Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(Error::internal)?;
    mac.update(carrier.as_bytes());
    Ok(mac)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let pair = |at: usize| u8::from_str_radix(text.get(at..at + 2)?, 16).ok();
    (text.len() == 64).then(|| (0..64).step_by(2).map(pair).collect())?
}

impl ShippingService {
    /// Phần cuối của địa chỉ nhận tin, để dán vào trang của hãng.
    pub(crate) async fn webhook_path(
        &self,
        tenant: &TenantContext,
        carrier: &str,
    ) -> Result<String, Error> {
        let key = self.secret.derive_for(tenant.id(), PURPOSE).await?;
        let raw = hex(&signed(&key, carrier)?.finalize().into_bytes());
        Ok(format!("/api/v1/shipping/webhooks/{carrier}/{}", link_token(tenant, &raw)))
    }

    async fn is_address_of(
        &self,
        issuer: TenantId,
        carrier: &str,
        raw: &str,
    ) -> Result<bool, Error> {
        let Some(given) = unhex(raw) else { return Ok(false) };
        // Cả khoá gốc cũ còn trong hạn xoay: địa chỉ đã dán ở trang của hãng vẫn dùng được.
        for key in self.secret.verification_keys_for(issuer, PURPOSE).await? {
            // `verify_slice` so trong thời gian không đổi.
            if signed(&key, carrier)?.verify_slice(&given).is_ok() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Nhận một tin nhắn của hãng. Trả số tin trong đó.
    pub(crate) async fn carrier_message(
        &self,
        carrier: &str,
        token: &str,
        headers: &Headers,
        body: &[u8],
    ) -> Result<usize, Error> {
        let plug = self.carriers.get(carrier).ok_or_else(unknown)?;
        let mut link = self.directory.link_tenants(&RECEIVE, None, token)?.ok_or_else(unknown)?;
        let issuer = link.issued_by();
        if !self.is_address_of(issuer, carrier, link.raw()).await? {
            return Err(unknown());
        }
        let Some(first) = link.next().await? else {
            // Khách đang được dời, tách hay gộp thì 503 để hãng gửi lại; không còn khách nào thì địa chỉ này hết dùng.
            link.ensure_complete()?;
            return Err(unknown());
        };
        let message = CarrierMessage { headers, body };
        let updates = plug.read_webhook(&first, message).await.map_err(|error| {
            tracing::warn!(carrier, code = error.code(), "a message of a carrier was refused");
            if (400..500).contains(&error.kind().status()) { not_theirs() } else { error }
        })?;
        if updates.len() > UPDATES_MAX {
            return Err(not_theirs());
        }
        let mut left = Vec::new();
        for update in &updates {
            if !self.receive(&first, carrier, issuer.as_uuid(), update, false).await? {
                left.push(update);
            }
        }
        while !left.is_empty()
            && let Some(tenant) = link.next().await?
        {
            let mut still = Vec::new();
            for update in left {
                if !self.receive(&tenant, carrier, issuer.as_uuid(), update, false).await? {
                    still.push(update);
                }
            }
            left = still;
        }
        if !left.is_empty() {
            // Có khách chưa hỏi được: hãng gửi lại cả tin nhắn, tin nào đã nhận thì lần sau không làm gì.
            link.ensure_complete()?;
        }
        for update in left {
            self.receive(&first, carrier, issuer.as_uuid(), update, true).await?;
        }
        Ok(updates.len())
    }
}

/// Một câu cho mọi cách sai: chữ ký, nội dung không đọc được. Nói rõ hơn thì giúp người đang dò.
fn not_theirs() -> Error {
    Error::forbidden(
        "shipping.webhook_refused",
        "This message was not accepted: its signature is wrong or it cannot be read.",
    )
}
