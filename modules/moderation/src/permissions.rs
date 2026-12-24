//! Permission của module: `moderation.<việc>`, theo phạm vi tổ chức (`ScopedPermission`). Xem một mục còn cần quyền ĐỌC của chính loại dữ
//! liệu đó ở nút của nó (`Kind::read`): người không xem được hàng thì không thấy mục, tên hay đoạn trích của hàng.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const MODERATION_READ: ScopedPermission = ScopedPermission::new(
    "moderation.read",
    "See what needs a second look, among the records you may already read, and the words that are looked for.",
);

pub(crate) const MODERATION_REVIEW: ScopedPermission = ScopedPermission::new(
    "moderation.review",
    "Mark what needs a second look as fine, and undo that.",
);

/// Chỉ có hiệu lực ở nút gốc: từ khoá dùng chung cả khách.
pub(crate) const MODERATION_MANAGE: ScopedPermission = ScopedPermission::new(
    "moderation.manage",
    "Change the words that are looked for in the whole tenant, and check everything again.",
);

/// Chỉ có hiệu lực ở nút gốc. Riêng khỏi `moderation.manage`: người này đặt khoá trả tiền của cửa hàng và quyết định gửi dữ liệu ra ngoài.
pub(crate) const MODERATION_AI: ScopedPermission = ScopedPermission::new(
    "moderation.ai",
    "Set up checks by an AI service for the whole tenant: its key, what is sent to it and how much, and turn them off.",
)
.with_risk(Risk::Money);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        MODERATION_READ.permission(),
        MODERATION_REVIEW.permission(),
        MODERATION_MANAGE.permission(),
        MODERATION_AI.permission(),
    ]
}
