//! Bảng của phần bản tin. Riêng của module; giải thích từng cột ở `migration/m0003_newsletter.rs`.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Trạng thái của một đăng ký.
pub(crate) const PENDING: &str = "pending";
pub(crate) const SUBSCRIBED: &str = "subscribed";
pub(crate) const UNSUBSCRIBED: &str = "unsubscribed";

/// Danh sách nhận thư. Mỗi danh sách một ngôn ngữ và một mục đích: chữ đồng ý (`consent_text`) là của danh sách.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_list", scope = tenant)]
pub(crate) struct List {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Tên trong địa chỉ và trong form của website, duy nhất trong khách.
    pub key: String,
    pub name: String,
    /// `find::search_text` của tên và khoá: ghi cùng câu với `name`.
    pub search_text: String,
    pub description: String,
    pub locale: String,
    /// Website cho người xem tự đăng ký.
    pub public: bool,
    /// Chữ người xem đọc trước khi bấm đồng ý; đổi chữ thì tăng `consent_version`.
    pub consent_text: String,
    pub consent_version: i32,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một địa chỉ email ở một nút tổ chức.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_subscriber", scope = tenant)]
pub(crate) struct Subscriber {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Đã chuẩn hoá (`address.rs`).
    pub email: String,
    pub email_hash: String,
    pub name: Option<String>,
    pub locale: String,
    pub user_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Một người ở một danh sách.
///
/// Người đã từ chối mà có ai gửi lại email của họ vào form thì dòng VẪN là `unsubscribed`, chỉ thêm `confirm_hash`: chỉ
/// bấm link trong thư mới đổi được trạng thái.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_subscription", scope = tenant)]
pub(crate) struct Subscription {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub list_id: Uuid,
    pub subscriber_id: Uuid,
    pub status: String,
    pub confirm_hash: Option<String>,
    pub confirm_expires_at: Option<Timestamp>,
    /// Chữ đồng ý lúc gửi form: chép sang nhật ký khi người đó xác nhận.
    pub consent_text: Option<String>,
    pub consent_version: Option<i32>,
    /// Phiên bản thông báo quyền riêng tư (module `privacy`) người đó đã đọc, khi khách nối bản tin với một mục đích.
    pub notice_version: Option<i32>,
    /// Khách có thông báo đó. Đăng ký đi sang khách khác (tách, gộp) thì "phiên bản 1" ở đấy là một thông báo khác.
    pub notice_tenant_id: Option<Uuid>,
    /// Mục đích của thông báo đó: mỗi mục đích đánh số phiên bản riêng.
    pub notice_purpose: Option<String>,
    pub source: Option<String>,
    pub requested_at: Option<Timestamp>,
    pub confirmed_at: Option<Timestamp>,
    pub unsubscribed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Subscription {
    /// Người đó đã đọc đúng bản `version` của thông báo cho mục đích `purpose` ở khách `tenant`.
    pub(crate) fn read_notice(&self, tenant: Uuid, purpose: &str, version: i32) -> bool {
        self.notice_version == Some(version)
            && self.notice_purpose.as_deref() == Some(purpose)
            && self.notice_tenant_id == Some(tenant)
    }

    /// Đang chờ người đó bấm link của lần hỏi gần nhất. Người ĐANG nhận cũng có thể được hỏi lại (đồng ý trong sổ chung của `privacy`
    /// không còn hiệu lực, `signup.rs`): lần hỏi mới hơn lần xác nhận cuối là chưa trả lời. Link đã bấm rồi thì không hỏi gì nữa.
    pub(crate) fn awaits_answer(&self) -> bool {
        self.status != SUBSCRIBED || self.confirmed_at < self.requested_at
    }
}

/// Đăng ký vừa gửi từ website, chờ job (`signup.rs`).
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_request", scope = tenant)]
pub(crate) struct Request {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub email: String,
    pub name: Option<String>,
    pub locale: String,
    pub source: Option<String>,
    pub lists: String,
    pub counted: bool,
    pub requested_at: Timestamp,
}

/// Một dòng của nhật ký đồng ý / từ chối. Chỉ thêm; lần sửa duy nhất là bỏ `email` khi người đó yêu cầu xoá dữ liệu.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_consent", scope = tenant)]
pub(crate) struct Consent {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub list_id: Uuid,
    pub list_name: String,
    pub subscription_id: Uuid,
    pub operation_id: Uuid,
    pub email: Option<String>,
    pub email_hash: String,
    pub action: String,
    pub channel: String,
    pub consent_text: Option<String>,
    pub consent_version: Option<i32>,
    pub source: Option<String>,
    pub actor_id: Option<Uuid>,
    pub requested_at: Timestamp,
    pub at: Timestamp,
}

/// Địa chỉ không gửi bản tin nào, ở mọi danh sách của khách. Mỗi lý do một dòng: gỡ dòng này không gỡ lý do khác.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_blocked", scope = tenant)]
pub(crate) struct Blocked {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// Nút lúc ghi dòng; chỉ đổi khi dòng chép quay về lúc gộp khách (`homes.rs`). Khác `org_id` chỉ khi dòng được chép từ nút trên của một nhánh đã tách; là phần của khoá
    /// duy nhất, để dòng chép không trùng dòng của chính nhánh.
    pub set_at_org_id: Uuid,
    pub email: Option<String>,
    pub email_hash: String,
    pub reason: String,
    pub note: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
}

impl Blocked {
    /// Dòng như người của khách đang giữ nó được thấy: bản chép từ khách cũ mà email, ghi chú chưa kịp bỏ (`homes.rs`) thì không nêu. Mọi đường trả dòng
    /// này ra ngoài đều qua đây.
    pub(crate) fn shown(self) -> Blocked {
        if self.org_id == self.set_at_org_id {
            return self;
        }
        Blocked { email: None, note: None, created_by: None, ..self }
    }
}

/// Thư của một đợt gửi tới một người. Bảng giữ token của link huỷ và lựa chọn (chỉ băm).
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_delivery", scope = tenant)]
pub(crate) struct Delivery {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub campaign_id: Uuid,
    pub list_id: Uuid,
    /// Đăng ký mà thư này gửi theo.
    pub subscription_id: Uuid,
    pub subscriber_id: Option<Uuid>,
    pub email_hash: String,
    pub status: String,
    pub token_hash: Option<String>,
    pub reason: Option<String>,
    pub due_at: Timestamp,
    pub sent_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

/// Trạng thái của một đợt gửi.
pub(crate) mod campaign_status {
    pub(crate) const DRAFT: &str = "draft";
    pub(crate) const SCHEDULED: &str = "scheduled";
    pub(crate) const SENDING: &str = "sending";
    pub(crate) const PAUSED: &str = "paused";
    pub(crate) const DONE: &str = "done";
    pub(crate) const CANCELED: &str = "canceled";
    /// Đến giờ hẹn mà không gửi được (`error_code` nói vì sao).
    pub(crate) const FAILED: &str = "failed";
}

/// Trạng thái của một lá thư.
pub(crate) mod delivery_status {
    /// Chưa tới lượt, hay hoãn vì đủ trần 24 giờ (`due_at`).
    pub(crate) const PENDING: &str = "pending";
    /// Đã xếp vào hàng đợi của module `mail`, cùng transaction.
    pub(crate) const SENT: &str = "sent";
    pub(crate) const SKIPPED: &str = "skipped";
    pub(crate) const FAILED: &str = "failed";
}

/// Một đợt gửi tới một danh sách.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_campaign", scope = tenant)]
pub(crate) struct Campaign {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub list_id: Uuid,
    /// Chủ đề người soạn viết; nhãn quảng cáo do máy chủ thêm lúc gửi (`compose.rs`).
    pub subject: String,
    /// `find::search_text` của chủ đề: ghi cùng câu với `subject`.
    pub search_text: String,
    pub body_text: String,
    /// Đã lọc (`compose::clean_html`).
    pub body_html: Option<String>,
    pub status: String,
    pub scheduled_at: Option<Timestamp>,
    /// Tăng mỗi lần gửi, hẹn, tiếp tục, bỏ hẹn: job của lượt cũ thấy khác số thì dừng.
    pub run: i32,
    /// Khách đã xếp lượt này. Lượt gửi không theo đợt sang khách khác (`relocation.rs`): khác khách đang giữ đợt thì không có job nào chạy nó.
    pub run_tenant_id: Option<Uuid>,
    /// Ảnh chụp quyền của người hẹn (JSON của `PrincipalSnapshot`), chỉ khi `scheduled`.
    pub requested_by: Option<String>,
    pub error_code: Option<String>,
    /// Lúc bắt đầu: chỉ người xác nhận trước lúc này mới nhận.
    pub started_at: Option<Timestamp>,
    /// Người đăng ký cuối cùng đã lập dòng giao thư; `None` khi chưa lập ai.
    pub audience_after: Option<Uuid>,
    /// Đã lập dòng giao thư cho mọi người nhận.
    pub audience_ready: bool,
    pub finished_at: Option<Timestamp>,
    pub created_by: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
