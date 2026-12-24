//! Dữ liệu cá nhân của cả ba phần, theo TÀI KHOẢN và theo email / số điện thoại của người KHÔNG có tài khoản. Kernel chỉ cho mỗi
//! module đăng ký MỘT `PersonalData`, MỘT `SubjectData` và (khi module tắt) MỘT bên nhận `USER_DELETED`, nên file này gom phần của
//! từng `Section` rồi đăng ký một lần, cả khi module bật lẫn tắt.
//!
//! Mỗi phần viết [`PersonPart`] và trả nó ở `Section::person_part`. Module `privacy` của core gọi vào đây khi nhân sự xuất hay xoá một
//! người, cả khách; lệnh theo email riêng của form và bản tin làm việc trong phạm vi nút của người gọi.

use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::module::{DormantContext, StartContext};
use autoxide_kernel::privacy::{PersonalData, Subject, SubjectData, USER_DELETED, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Dữ liệu một phần của module giữ về một tài khoản. Chỉ dùng database của khách (không cần service): khi module tắt
/// vẫn chạy đúng như khi bật.
#[autoxide_kernel::async_trait]
pub(crate) trait PersonPart: Send + Sync {
    /// Tên phần trong bản xuất: `forms`, `newsletter`, `comments`.
    fn name(&self) -> &'static str;

    /// Mọi thứ phần này giữ về `user_id`, dạng JSON người đọc hiểu được, không secret.
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error>;

    /// Tài khoản đã bị xoá: xoá hay tách dữ liệu khỏi người đó. Có thể bị gọi lại cho cùng một người.
    async fn forget(&self, tenant: &TenantContext, user_id: Uuid) -> Result<(), Error>;

    /// Mọi thứ phần này giữ về `subject` (đã chuẩn hoá, không bao giờ là một tài khoản) trong cả khách; `null` khi không giữ gì.
    async fn export_subject(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<Value, Error>;

    /// Xoá mọi thứ về `subject` trong cả khách, trừ phần luật bắt giữ. Gọi lại khi không còn gì thì vẫn `Ok`.
    async fn forget_subject(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error>;
}

/// Tài khoản của bên gọi khi đó là phiên đăng nhập của CHÍNH người ấy. API key (máy chủ website gọi hộ mọi khách), AI agent,
/// app và nhân viên nền tảng vào hộ thì `None`: gắn dữ liệu của khách vào chủ key là xuất nhầm, xoá nhầm dữ liệu người khác.
pub(crate) fn own_session(principal: &Principal) -> Option<Uuid> {
    let own = principal.actor_kind() == ActorKind::Human
        && principal.is_session()
        && principal.api_key_id().is_none()
        && principal.operator_from().is_none();
    own.then(|| principal.user_id())
}

type Parts = Vec<Arc<dyn PersonPart>>;

/// Đăng ký khi module bật.
pub(crate) fn start(context: &mut StartContext<'_>, parts: Parts) -> Result<(), Error> {
    let people = Arc::new(People { parts });
    context.contribute::<dyn PersonalData>(people.clone())?;
    context.contribute::<dyn SubjectData>(people.clone())?;
    context.subscribe(Subscription::new(USER_DELETED, people))
}

/// Đăng ký khi module tắt.
pub(crate) fn dormant(context: &mut DormantContext<'_>, parts: Parts) -> Result<(), Error> {
    let people = Arc::new(People { parts });
    context.personal_data(people.clone())?;
    context.subject_data(people.clone())?;
    context.on_user_deleted(people)
}

pub(crate) struct People {
    pub(crate) parts: Parts,
}

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let mut all = Map::new();
        for part in &self.parts {
            all.insert(part.name().to_owned(), part.export(tenant, user_id).await?);
        }
        Ok(Value::Object(all))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for People {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else { return Ok(()) };
        // Một phần lỗi không được chặn phần khác xoá; lỗi đầu tiên trả ra để kernel giao lại event.
        let mut failed = None;
        for part in &self.parts {
            if let Err(error) = part.forget(&event.tenant, user_id).await {
                tracing::warn!(part = part.name(), %error, "a deleted user is not forgotten yet");
                failed.get_or_insert(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

#[autoxide_kernel::async_trait]
impl SubjectData for People {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        let mut all = Map::new();
        for part in &self.parts {
            let data = part.export_subject(tenant, subject).await.inspect_err(|error| {
                // Chỉ tên phần và mã lỗi: câu lỗi có thể nhắc lại địa chỉ.
                tracing::error!(
                    part = part.name(),
                    code = error.code(),
                    "data subject not exported"
                );
            })?;
            if !data.is_null() {
                all.insert(part.name().to_owned(), data);
            }
        }
        Ok(if all.is_empty() { Value::Null } else { Value::Object(all) })
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        // Như khi xoá tài khoản: một phần lỗi không chặn phần khác xoá.
        let mut failed = None;
        for part in &self.parts {
            if let Err(error) = part.forget_subject(tenant, subject).await {
                tracing::error!(
                    part = part.name(),
                    code = error.code(),
                    "data subject not erased yet"
                );
                failed.get_or_insert(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }
}
