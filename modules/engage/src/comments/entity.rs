//! Bảng của phần bình luận. Riêng của module; giải thích từng cột ở `migration/m0004_comments.rs`.

use autoxide_kernel::db::{Record, RecordInfo, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Trạng thái của một bình luận.
pub(crate) mod status {
    /// Chờ người duyệt.
    pub(crate) const PENDING: &str = "pending";
    pub(crate) const PUBLISHED: &str = "published";
    /// Người duyệt không cho hiện (hay ẩn đi), không phải vì vi phạm pháp luật.
    pub(crate) const REJECTED: &str = "rejected";
    pub(crate) const SPAM: &str = "spam";
    /// Gỡ vì vi phạm pháp luật: giữ bản gốc tới `purge_at`, tính vào số lần vi phạm.
    pub(crate) const REMOVED: &str = "removed";
    /// Người viết xoá (hay tài khoản bị xoá).
    pub(crate) const DELETED: &str = "deleted";

    pub(crate) const ALL: [&str; 6] = [PENDING, PUBLISHED, REJECTED, SPAM, REMOVED, DELETED];
}

/// Vì sao một bình luận chờ duyệt.
pub(crate) mod held {
    pub(crate) const FIRST_COMMENT: &str = "first_comment";
    pub(crate) const LINKS: &str = "links";
    pub(crate) const WORDS: &str = "words";
    pub(crate) const REPORTS: &str = "reports";
}

/// Trạng thái của một báo vi phạm / yêu cầu gỡ.
pub(crate) mod report_status {
    pub(crate) const OPEN: &str = "open";
    /// Đã xử lý: bình luận không còn hiện.
    pub(crate) const UPHELD: &str = "upheld";
    /// Đã xem, giữ bình luận.
    pub(crate) const DISMISSED: &str = "dismissed";

    pub(crate) const ALL: [&str; 3] = [OPEN, UPHELD, DISMISSED];
}

/// Luồng bình luận của một bài. Mọi lệnh ghi vào bình luận của bài khoá dòng này trước.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_comment_thread", scope = tenant)]
pub(crate) struct Thread {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub entry_id: Uuid,
    pub closed: bool,
    pub entry_deleted: bool,
    pub comment_count: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_comment", scope = tenant)]
pub(crate) struct Comment {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub entry_id: Uuid,
    pub root_id: Option<Uuid>,
    pub reply_to_id: Option<Uuid>,
    pub author_id: Option<Uuid>,
    pub author_name: String,
    /// Tài khoản của người viết đã bị xoá: tên và chữ này không bao giờ hiện lại. Ghi ở đây chứ không suy từ [`Account`]: sổ đó ở lại khách cũ
    /// khi tách, và dấu ở đó chỉ giữ 30 ngày.
    pub author_forgotten_at: Option<Timestamp>,
    /// Chính người viết đã xoá. Còn nguyên khi người duyệt gỡ vì vi phạm sau đó, nên khôi phục là trở về "đã xoá".
    pub withdrawn_at: Option<Timestamp>,
    pub body: String,
    pub status: String,
    pub listed: bool,
    pub held_for: Option<String>,
    pub reply_count: i32,
    pub open_reports: i32,
    pub reports_cleared: bool,
    pub edited_at: Option<Timestamp>,
    pub removed_at: Option<Timestamp>,
    pub basis: Option<String>,
    pub kept_until: Option<Timestamp>,
    pub purge_at: Option<Timestamp>,
    pub created_at: Timestamp,
    /// Đổi mỗi lần sửa hay đổi trạng thái; cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

impl Comment {
    pub(crate) fn is(&self, status: &str) -> bool {
        self.status == status
    }

    /// Còn chữ để xem và xử lý không (người viết xoá rồi thì hết, trừ khi còn việc hay hạn giữ).
    pub(crate) fn has_text(&self) -> bool {
        !self.body.is_empty()
    }

    /// Luật còn bắt giữ bản gốc không.
    pub(crate) fn kept(&self, now: Timestamp) -> bool {
        self.kept_until.is_some_and(|until| until > now)
    }

    /// Người viết không muốn hay không còn để nó hiện nữa: người duyệt cho hiện cũng không đăng lại.
    pub(crate) fn author_gone(&self) -> bool {
        self.author_id.is_none()
            || self.author_forgotten_at.is_some()
            || self.withdrawn_at.is_some()
    }

    /// Bỏ chữ và người viết, chỉ còn chỗ của nó trong luồng.
    pub(crate) fn wipe(&mut self, now: Timestamp) {
        status::DELETED.clone_into(&mut self.status);
        self.body.clear();
        self.author_name.clear();
        self.author_id = None;
        self.held_for = None;
        self.basis = None;
        self.edited_at = None;
        // Job dọn xoá hẳn dòng khi không còn trả lời nào bám vào.
        self.purge_at = Some(now);
    }

    /// Người viết xoá. Còn việc đang xử lý hay còn hạn luật giữ thì chỉ ẩn, chữ ở lại cho người duyệt; xong thì xoá chữ.
    pub(crate) fn withdraw(&mut self, now: Timestamp) {
        self.withdrawn_at = self.withdrawn_at.or(Some(now));
        if self.open_reports > 0 || self.kept(now) {
            status::DELETED.clone_into(&mut self.status);
            self.held_for = None;
            self.purge_at = self.kept_until;
        } else {
            self.wipe(now);
        }
    }
}

/// Tài khoản bình luận: tên hiển thị.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_comment_account", scope = tenant)]
pub(crate) struct Account {
    /// Không còn là khoá (`m0006`), chỉ giữ để lùi được.
    pub id: Uuid,
    pub tenant_id: TenantKey,
    #[record(primary_key)]
    pub user_id: Uuid,
    pub display_name: Option<String>,
    pub approved_name: Option<String>,
    pub forgotten_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Báo vi phạm của người xem, hay yêu cầu gỡ (cơ quan, tự phát hiện): một việc có hạn.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_comment_report", scope = tenant)]
pub(crate) struct Report {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub entry_id: Uuid,
    pub comment_id: Uuid,
    pub source: String,
    pub urgent: bool,
    pub reason: String,
    pub note: Option<String>,
    pub reference: Option<String>,
    pub reporter_id: Option<Uuid>,
    pub reporter_key: Option<String>,
    pub network_key: Option<String>,
    pub status: String,
    pub received_at: Timestamp,
    pub due_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
    pub resolved_by: Option<Uuid>,
    pub created_at: Timestamp,
}

/// Một dòng nhật ký duyệt: chỉ thêm, job xoá khi hết hạn giữ. Không chứa chữ của bình luận.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_comment_action", scope = tenant)]
pub(crate) struct Action {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub entry_id: Option<Uuid>,
    pub comment_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub actor_id: Option<Uuid>,
    pub actor_kind: String,
    pub action: String,
    pub from_status: Option<String>,
    pub to_status: Option<String>,
    pub reason: Option<String>,
    pub basis: Option<String>,
    pub created_at: Timestamp,
}

/// Một lần chặn một tài khoản bình luận, ở nút `org_id` và các nút dưới.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_comment_block", scope = tenant)]
pub(crate) struct Block {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub user_id: Uuid,
    pub starts_at: Timestamp,
    pub until: Option<Timestamp>,
    pub reason: String,
    pub by_authority: bool,
    pub created_by: Option<Uuid>,
    pub lifted_at: Option<Timestamp>,
    pub lifted_by: Option<Uuid>,
    pub lift_reason: Option<String>,
    pub ended_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

impl Block {
    pub(crate) fn active(&self, now: Timestamp) -> bool {
        self.lifted_at.is_none() && self.until.is_none_or(|until| until > now)
    }
}

pub(crate) fn records() -> [RecordInfo; 6] {
    [
        RecordInfo::of::<Thread>(),
        RecordInfo::of::<Comment>(),
        RecordInfo::of::<Account>(),
        RecordInfo::of::<Report>(),
        RecordInfo::of::<Action>(),
        RecordInfo::of::<Block>(),
    ]
}
