//! Permission của module: `content.<việc>`, theo phạm vi tổ chức (`ScopedPermission`, C16): grant ở nút X với tới dữ
//! liệu của X và nút dưới (`scope.rs`). Handler REST chốt sớm `principal.may_attempt(&…)`, service kiểm nút của dòng;
//! tool MCP khai `.requires(…)`. Kiểm bằng permission, không bằng tên role.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const CONTENT_READ: ScopedPermission =
    ScopedPermission::new("content.read", "Read posts and pages, drafts included.");

pub(crate) const CONTENT_WRITE: ScopedPermission =
    ScopedPermission::new("content.write", "Create and change posts and pages.");

/// Như `content.write` nhưng chỉ với mục do chính bên gọi tạo (cùng tài khoản, cùng khoá API) — cho agent. Không
/// đăng được (cần `content.publish` hay `content.publish_own`): gửi duyệt (`review.rs`).
pub(crate) const CONTENT_WRITE_OWN: ScopedPermission = ScopedPermission::new(
    "content.write_own",
    "Create posts and pages as drafts; change, label and send for review only the ones you created yourself \
     (same account and same API key).",
);

/// Như `content.delete` nhưng chỉ với mục do chính bên gọi tạo và không đang đăng. Không đánh dấu `Destructive`:
/// chỉ xoá được bản nháp của chính mình (không gỡ gì khỏi website), và API key của agent không xác nhận lại được.
pub(crate) const CONTENT_DELETE_OWN: ScopedPermission = ScopedPermission::new(
    "content.delete_own",
    "Delete for good the posts and pages you created yourself (same account and same API key) that are not \
     published.",
);

pub(crate) const CONTENT_DELETE: ScopedPermission =
    ScopedPermission::new("content.delete", "Delete posts and pages for good.")
        .with_risk(Risk::Destructive);

pub(crate) const CONTENT_PUBLISH: ScopedPermission = ScopedPermission::new(
    "content.publish",
    "Publish, take down, archive and unarchive posts and pages; change the categories, tags and authors of a \
     published one.",
);

/// Như `content.publish` nhưng chỉ với mục do chính bên gọi tạo — cho người viết tự đăng bài của mình (`publish_own.rs`).
pub(crate) const CONTENT_PUBLISH_OWN: ScopedPermission = ScopedPermission::new(
    "content.publish_own",
    "Publish, schedule, take down, archive and unarchive the posts and pages you created yourself (same account and \
     same API key). One labelled `ai_generated` still needs someone with `content.publish`.",
);

pub(crate) const CONTENT_MANAGE: ScopedPermission = ScopedPermission::new(
    "content.manage",
    "Manage categories, tags, redirects and author profiles.",
);

pub(crate) const CONTENT_PLACEMENTS_MANAGE: ScopedPermission = ScopedPermission::new(
    "content.placements.manage",
    "Manage the display placements of the website and their banners.",
);

/// Ẩn bài vì lý do pháp lý và đọc sổ. Tách khỏi `content.publish`: người lo pháp lý không cần quyền biên tập, và biên tập
/// viên không tự đọc được yêu cầu của cơ quan.
pub(crate) const CONTENT_RESTRICTIONS_MANAGE: ScopedPermission = ScopedPermission::new(
    "content.restrictions.manage",
    "Hide posts and pages for legal reasons, and read the record of legal restrictions.",
);

/// Tách khỏi quyền ẩn: ẩn nhầm sửa lại được, còn đưa nội dung cơ quan đã yêu cầu gỡ trở lại website thì không lấy lại được.
pub(crate) const CONTENT_RESTRICTIONS_LIFT: ScopedPermission = ScopedPermission::new(
    "content.restrictions.lift",
    "Lift legal restrictions, so that readers see the posts and pages again.",
)
.with_risk(Risk::Destructive);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        CONTENT_READ.permission(),
        CONTENT_WRITE.permission(),
        CONTENT_WRITE_OWN.permission(),
        CONTENT_DELETE.permission(),
        CONTENT_DELETE_OWN.permission(),
        CONTENT_PUBLISH.permission(),
        CONTENT_PUBLISH_OWN.permission(),
        CONTENT_MANAGE.permission(),
        CONTENT_PLACEMENTS_MANAGE.permission(),
        CONTENT_RESTRICTIONS_MANAGE.permission(),
        CONTENT_RESTRICTIONS_LIFT.permission(),
    ]
}
