//! Permission của module: `promotions.<việc>`, theo nút của CHƯƠNG TRÌNH (`ScopedPermission`). Người mua dùng khuyến mại, gõ mã thì không cần permission nào.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const PROMOTIONS_READ: ScopedPermission = ScopedPermission::new(
    "promotions.read",
    "See promotions, what they gave, and try them on a basket. Codes are not shown.",
);

pub(crate) const PROMOTIONS_WRITE: ScopedPermission = ScopedPermission::new(
    "promotions.write",
    "Prepare promotions: add, change and delete them while they do not run.",
);

/// Tách khỏi `promotions.write`: người soạn không tự cho nó chạy, và lời khai với pháp luật là của người bật.
pub(crate) const PROMOTIONS_PUBLISH: ScopedPermission = ScopedPermission::new(
    "promotions.publish",
    "Turn promotions on and off, also for one unit, and record what was declared to the authorities.",
)
.with_risk(Risk::Money);

/// Mã chưa dùng là tiền: ai đọc được là dùng được.
pub(crate) const CODES_READ: ScopedPermission =
    ScopedPermission::new("promotions.codes.read", "See and export discount codes.")
        .with_risk(Risk::SensitiveData);

pub(crate) const CODES_MANAGE: ScopedPermission = ScopedPermission::new(
    "promotions.codes.manage",
    "Add, generate and import discount codes, change how often they may be used, and turn them off.",
)
.with_risk(Risk::Money);

pub(crate) const PROMOTIONS_MANAGE: ScopedPermission = ScopedPermission::new(
    "promotions.manage",
    "Set for a unit how much one order may be discounted and how many codes it may use.",
);

pub(crate) fn all() -> Vec<Permission> {
    [
        PROMOTIONS_READ,
        PROMOTIONS_WRITE,
        PROMOTIONS_PUBLISH,
        CODES_READ,
        CODES_MANAGE,
        PROMOTIONS_MANAGE,
    ]
    .into_iter()
    .map(ScopedPermission::permission)
    .collect()
}
