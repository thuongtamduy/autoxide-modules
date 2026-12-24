//! Thư bị trả lại: module `mail` báo qua event `mail.delivery_failed`. Địa chỉ không tồn tại (`hard`) thì đưa vào danh sách không
//! gửi; lỗi khác chỉ ghi vào lá thư đó.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::address::AddressKeys;
use super::entity::{Delivery, Subscriber, delivery_status};
use super::leave::Refusal;
use super::sending::DELIVERY_KEY;
use super::service::NewsletterService;

/// Đầu `dedupe_key` của thư gửi trước core 0.3: chúng có thể bị trả lại sau khi nâng.
const OLD_KEY: &str = "engage:newsletter:delivery:";

pub(crate) const HARD_BOUNCE: &str = "hard_bounce";

/// Phần của event mà module cần. Event cố ý không mang địa chỉ (bảng event và webhook không giữ email), nên người nhận tra từ dòng
/// giao thư trong `dedupe_key`.
#[derive(Debug, Deserialize)]
struct Failure {
    dedupe_key: Option<String>,
    /// Event cũ không có trường này: coi như không phải lỗi địa chỉ.
    #[serde(default)]
    hard: bool,
}

impl NewsletterService {
    /// Ghi một thư bị trả lại. Nhận lại cùng event thì không đổi gì thêm; thư của module khác thì bỏ qua.
    async fn record_bounce(&self, tenant: &TenantContext, failure: Failure) -> Result<(), Error> {
        let id = failure
            .dedupe_key
            .as_deref()
            .and_then(|key| key.strip_prefix(DELIVERY_KEY).or_else(|| key.strip_prefix(OLD_KEY)))
            .and_then(|id| Uuid::parse_str(id).ok());
        let Some(id) = id else { return Ok(()) };
        let address = if failure.hard { self.address_of(tenant, id).await? } else { None };
        let keys = AddressKeys::load(&self.secret, tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        // Người trước, lá thư sau: cùng thứ tự khoá với lúc gửi (`sending.rs`).
        if let Some(address) = &address {
            // Địa chỉ hỏng thì hỏng ở mọi nút đang có nó. Người vừa xoá dữ liệu không còn ở đây nên không bị ghi lại email.
            let people = self.lock_people(&transaction, address, None).await?;
            let mut by = Refusal::by_reader(address, keys.hash(address)?, "other", "");
            by.actor = Actor::system();
            for person in &people {
                self.block(&transaction, tenant, person.org_id, HARD_BOUNCE, &by).await?;
            }
        }
        transaction
            .update::<Delivery>()
            .set(Delivery::STATUS, delivery_status::FAILED.to_owned())
            .set(Delivery::REASON, Some("bounced".to_owned()))
            .filter(Delivery::ID.eq(id))
            .filter(Delivery::STATUS.eq(delivery_status::SENT.to_owned()))
            .exec()
            .await?;
        transaction.commit().await
    }

    /// Địa chỉ của người nhận thư `delivery`; `None` khi dữ liệu của họ đã xoá.
    async fn address_of(
        &self,
        tenant: &TenantContext,
        delivery: Uuid,
    ) -> Result<Option<String>, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<Delivery>().filter(Delivery::ID.eq(delivery)).one().await?;
        let Some(person) = row.and_then(|row| row.subscriber_id) else { return Ok(None) };
        let person = read.find::<Subscriber>().filter(Subscriber::ID.eq(person)).one().await?;
        Ok(person.map(|person| person.email))
    }
}

/// Nghe event `mail.delivery_failed`.
pub(crate) struct Bounces(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Bounces {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        match serde_json::from_value::<Failure>(event.payload.clone()) {
            Ok(failure) => self.0.record_bounce(&event.tenant, failure).await,
            Err(error) => {
                tracing::warn!(event_id = %event.id, %error, "unreadable mail failure event: skipped");
                Ok(())
            }
        }
    }
}
