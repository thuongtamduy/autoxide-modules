//! Permission của module: `engage.<phần>.<việc>`, theo phạm vi tổ chức (`ScopedPermission`): grant ở nút X với tới dữ
//! liệu của X và nút dưới. Handler REST chốt sớm `principal.may_attempt(&…)`, service kiểm nút của dòng; tool MCP khai
//! `.requires(…)`. Kiểm bằng permission, không bằng tên role. Endpoint công khai (gửi form, đăng ký bản tin, bình luận)
//! không cần permission.
//!
//! Mức rủi ro: đọc dữ liệu cá nhân là `SensitiveData` (quyền hỗ trợ "chỉ đọc" của nền tảng không kèm theo; tool MCP đòi
//! nó thì không khai `.read_only()` được); xoá không lấy lại được là `Destructive` (phải xác nhận lại), tách riêng khỏi việc
//! quản lý hằng ngày.
//!
//! Khai đủ từ đầu để ba phần làm song song không cùng sửa file này. Tên permission đã phát hành là hợp đồng.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const FORMS_READ: ScopedPermission = ScopedPermission::new(
    "engage.forms.read",
    "Read forms and what visitors sent through them (personal data).",
)
.with_risk(Risk::SensitiveData);

pub(crate) const FORMS_MANAGE: ScopedPermission =
    ScopedPermission::new("engage.forms.manage", "Create, change, open and close forms.");

pub(crate) const FORMS_REVIEW: ScopedPermission =
    ScopedPermission::new("engage.forms.review", "Mark submissions as read, archived or spam.");

pub(crate) const FORMS_DELETE: ScopedPermission = ScopedPermission::new(
    "engage.forms.delete",
    "Delete for good forms (with their submissions), submissions, or everything sent with one email address.",
)
.with_risk(Risk::Destructive);

pub(crate) const FORMS_EXPORT: ScopedPermission = ScopedPermission::new(
    "engage.forms.export",
    "Export submissions, or everything sent with one email address.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const NEWSLETTER_READ: ScopedPermission = ScopedPermission::new(
    "engage.newsletter.read",
    "Read newsletter lists, subscribers (personal data) and campaigns with their progress.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const NEWSLETTER_MANAGE: ScopedPermission = ScopedPermission::new(
    "engage.newsletter.manage",
    "Manage newsletter lists, subscribers and the do-not-send list; write campaign drafts.",
);

/// Tách khỏi `manage`: agent hay người soạn viết được thư nháp mà không gửi được cho ai.
pub(crate) const NEWSLETTER_SEND: ScopedPermission = ScopedPermission::new(
    "engage.newsletter.send",
    "Send, schedule, pause, resume and cancel newsletter campaigns.",
);

pub(crate) const NEWSLETTER_DELETE: ScopedPermission = ScopedPermission::new(
    "engage.newsletter.delete",
    "Delete for good newsletter lists, subscribers, or what is kept about one email address (the consent log stays \
     as long as the law requires).",
)
.with_risk(Risk::Destructive);

pub(crate) const NEWSLETTER_EXPORT: ScopedPermission = ScopedPermission::new(
    "engage.newsletter.export",
    "Export subscribers with the proof of their consent, or everything about one email address.",
)
.with_risk(Risk::SensitiveData);

pub(crate) const COMMENTS_READ: ScopedPermission = ScopedPermission::new(
    "engage.comments.read",
    "Read comments in every status, with their author, reports and moderation log (personal data).",
)
.with_risk(Risk::SensitiveData);

pub(crate) const COMMENTS_MODERATE: ScopedPermission = ScopedPermission::new(
    "engage.comments.moderate",
    "Approve, reject and hide comments, mark them as spam, answer reports and take comments down.",
);

pub(crate) const COMMENTS_MANAGE: ScopedPermission = ScopedPermission::new(
    "engage.comments.manage",
    "Block and unblock commenters; open and close the comments of a post.",
);

pub(crate) const COMMENTS_DELETE: ScopedPermission = ScopedPermission::new(
    "engage.comments.delete",
    "Delete comments for good, except those taken down that the law requires to keep.",
)
.with_risk(Risk::Destructive);

pub(crate) fn all() -> Vec<Permission> {
    [
        FORMS_READ,
        FORMS_MANAGE,
        FORMS_REVIEW,
        FORMS_DELETE,
        FORMS_EXPORT,
        NEWSLETTER_READ,
        NEWSLETTER_MANAGE,
        NEWSLETTER_SEND,
        NEWSLETTER_DELETE,
        NEWSLETTER_EXPORT,
        COMMENTS_READ,
        COMMENTS_MODERATE,
        COMMENTS_MANAGE,
        COMMENTS_DELETE,
    ]
    .map(|permission| permission.permission())
    .to_vec()
}
