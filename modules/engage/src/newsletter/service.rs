//! Service của phần bản tin: mọi luật ở đây và ở các file cùng thư mục (`impl NewsletterService` chia theo việc). Handler REST
//! và tool MCP chỉ lấy dữ liệu vào, kiểm quyền sớm, gọi một hàm.
//!
//! **Thứ tự khoá** (PostgreSQL): dòng chờ của form → danh sách → đợt gửi → người đăng ký → đăng ký, dòng giao thư, dòng không gửi;
//! mỗi loại theo ID tăng dần. Mọi việc đổi trạng thái của một người khoá dòng người đó trước, nên xác nhận, huỷ, nhập, xoá và gửi
//! cùng lúc chạy nối tiếp nhau.

use std::sync::Arc;

use autoxide_kernel::access::{Principal, Recheck};
use autoxide_kernel::antispam::{Limits, SpamGuard};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::privacy::{SensitiveReads, SubjectConsents};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext, TenantDirectory};
use uuid::Uuid;

use super::entity::{List, Subscriber, Subscription};
use super::rules::link_invalid;
use super::settings::{Pace, Settings};
use crate::mail::SharedMailer;
use crate::switches::Switches;

/// Lý do token trong link của thư mở khách khác khách của request: kernel chỉ nhận lý do khai trong manifest.
pub(crate) const LINK: CrossTenant = CrossTenant::new(
    "engage.newsletter_link",
    "Open the tenant named by the token of a newsletter link (confirm, preferences, one-click unsubscribe).",
);

/// Thứ service cần từ kernel và phần chung của module.
pub(crate) struct NewsletterService {
    pub(super) outbox: Outbox,
    pub(super) jobs: JobQueue,
    pub(super) secret: Arc<SecretKey>,
    pub(super) mailer: SharedMailer,
    pub(super) translations: Translations,
    pub(super) settings: Settings,
    pub(super) switches: Switches,
    /// Token form, câu đố chống máy của core.
    pub(super) guard: Arc<SpamGuard>,
    /// Trần theo tài khoản / API key mà [`Self::guard`] áp.
    pub(super) guard_limits: Limits,
    /// Tìm khách theo token trong link.
    pub(super) directory: TenantDirectory,
    /// Sổ đồng ý chung của module `privacy`, nếu máy chủ có (`purpose.rs`).
    pub(super) consents: Option<Arc<dyn SubjectConsents>>,
    /// Ghi lại mỗi lần đọc dữ liệu cá nhân không che.
    pub(super) reads: Arc<SensitiveReads>,
    /// Nhịp trao thư quảng cáo cho module `mail`.
    pub(super) pace: Pace,
    /// Kiểm lại quyền của người hẹn giờ khi đợt gửi tới giờ.
    pub(super) recheck: Recheck,
}

impl NewsletterService {
    /// Khách mà token của link nêu, và phần thô của token; bên gọi tìm dòng có băm của phần thô rồi mới tin. Token hỏng, khách không có hay đang bị
    /// ngừng đều là [`link_invalid`], như khi không dòng nào khớp: người lạ không dò được khách nào có ở đây.
    pub(super) async fn open_link<'t>(
        &self,
        request: Option<&TenantContext>,
        token: &'t str,
    ) -> Result<(TenantContext, &'t str), Error> {
        let found = self.directory.resolve_link_token(&LINK, request, token).await?;
        found.ok_or_else(link_invalid)
    }

    /// Ghi vào nhật ký kiểm toán rằng `principal` vừa đọc email không che ở các dòng `ids` loại `kind`. Ghi hỏng thì lệnh đọc hỏng.
    pub(super) async fn note_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        self.reads.record(tenant, principal, "engage", kind, ids, &["email"]).await
    }
}

/// Ngôn ngữ của thư từ giá trị lưu (`vi` / `en`).
pub(crate) fn language(locale: &str) -> Language {
    Language::from_tag(locale).unwrap_or(Language::Vi)
}

/// Khoá các người đăng ký `ids` (theo ID tăng dần) và đọc bản mới nhất của họ.
pub(crate) async fn lock_subscribers(
    transaction: &TenantTx,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<Vec<Subscriber>, Error> {
    transaction
        .find::<Subscriber>()
        .filter(Subscriber::ID.is_in(ids))
        .for_update()
        .order_asc(Subscriber::ID)
        .all()
        .await
}

/// Giữ các danh sách `ids` không bị xoá tới hết transaction; danh sách đã xoá thì không có trong kết quả.
pub(crate) async fn hold_lists(
    transaction: &TenantTx,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<Vec<List>, Error> {
    transaction
        .find::<List>()
        .filter(List::ID.is_in(ids))
        .for_share()
        .order_asc(List::ID)
        .all()
        .await
}

/// Đăng ký của `subscribers`, theo ID.
pub(crate) async fn subscriptions_of(
    transaction: &TenantTx,
    subscribers: &[Subscriber],
) -> Result<Vec<Subscription>, Error> {
    transaction
        .find::<Subscription>()
        .filter(Subscription::SUBSCRIBER_ID.is_in(subscribers.iter().map(|person| person.id)))
        .order_asc(Subscription::ID)
        .all()
        .await
}

/// Tên của các danh sách `ids`, để ghi nhật ký và viết thư.
pub(crate) async fn list_names(
    transaction: &TenantTx,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<std::collections::HashMap<Uuid, String>, Error> {
    let lists = transaction.find::<List>().filter(List::ID.is_in(ids)).all().await?;
    Ok(lists.into_iter().map(|list| (list.id, list.name)).collect())
}
