//! Permission của module: `catalog.<việc>`, theo phạm vi tổ chức (`ScopedPermission`): grant ở nút X với tới dữ liệu của X và
//! nút dưới (`scope.rs`). Handler REST chốt sớm `principal.may_attempt(&…)`, service kiểm nút của dòng.

use autoxide_kernel::access::{Permission, Risk, ScopedPermission};

pub(crate) const CATALOG_READ: ScopedPermission = ScopedPermission::new(
    "catalog.read",
    "Read products with their variants and prices, categories and brands, drafts included.",
);

pub(crate) const CATALOG_WRITE: ScopedPermission = ScopedPermission::new(
    "catalog.write",
    "Create and change products and their variants, prices excepted. Changes to a product on sale show at once.",
);

/// Như `catalog.write` nhưng chỉ với sản phẩm do chính bên gọi tạo và chưa từng mở bán, cho agent (`ai_label.rs`).
pub(crate) const CATALOG_WRITE_OWN: ScopedPermission = ScopedPermission::new(
    "catalog.write_own",
    "Create products as drafts; change only the ones you created yourself (same account and same API key) that have never \
     been on sale, prices excepted.",
);

/// Tách khỏi `catalog.write`: sửa mô tả và đặt giá thường là hai người.
pub(crate) const CATALOG_PRICES_WRITE: ScopedPermission =
    ScopedPermission::new("catalog.prices.write", "Set and remove the prices of variants.")
        .with_risk(Risk::Money);

pub(crate) const CATALOG_PUBLISH: ScopedPermission =
    ScopedPermission::new("catalog.publish", "Put products on sale and stop selling them.");

pub(crate) const CATALOG_DELETE: ScopedPermission = ScopedPermission::new(
    "catalog.delete",
    "Move products to the trash, restore them, and delete them for good.",
)
.with_risk(Risk::Destructive);

/// Không đánh dấu `Destructive`: chỉ bỏ được bản nháp của chính mình, vào thùng rác, và API key của agent không xác nhận lại được.
pub(crate) const CATALOG_DELETE_OWN: ScopedPermission = ScopedPermission::new(
    "catalog.delete_own",
    "Move to the trash the products you created yourself (same account and same API key) that have never been on sale.",
);

pub(crate) const CATALOG_MANAGE: ScopedPermission = ScopedPermission::new(
    "catalog.manage",
    "Manage categories, brands, attributes and collections.",
);

/// Tách khỏi `catalog.read`: số giấy phép, ghi chú, file quét không phải ai xem hàng cũng được xem.
pub(crate) const CATALOG_DOCUMENTS_READ: ScopedPermission = ScopedPermission::new(
    "catalog.documents.read",
    "Read the documents of products and of the business (licences, certificates), with their files and notes.",
);

pub(crate) const CATALOG_DOCUMENTS_WRITE: ScopedPermission = ScopedPermission::new(
    "catalog.documents.write",
    "Add and change the documents of products and of the business; a person also confirms and withdraws them.",
);

/// Tách khỏi `catalog.publish`: người nhận yêu cầu của cơ quan ẩn được ngay mà không cần quyền mở bán.
pub(crate) const CATALOG_RESTRICTIONS_MANAGE: ScopedPermission = ScopedPermission::new(
    "catalog.restrictions.manage",
    "Hide products and categories from buyers for legal reasons, and read the records and evidence of such restrictions.",
);

/// Đưa thứ từng bị yêu cầu gỡ trở lại website: rủi ro cao, quyền riêng.
pub(crate) const CATALOG_RESTRICTIONS_LIFT: ScopedPermission = ScopedPermission::new(
    "catalog.restrictions.lift",
    "Lift legal restrictions, so buyers see the product or category again, and erase the evidence kept with lifted ones.",
)
.with_risk(Risk::Destructive);

/// Tách khỏi `catalog.read`: xem được hàng không có nghĩa là được lấy file đang bán, hay biết nó tên gì.
pub(crate) const CATALOG_DIGITAL_READ: ScopedPermission = ScopedPermission::new(
    "catalog.digital.read",
    "See and download the files sold with digital products, every version.",
);

pub(crate) const CATALOG_DIGITAL_WRITE: ScopedPermission = ScopedPermission::new(
    "catalog.digital.write",
    "Add, replace, stop selling and recall the files of digital products, and set how buyers download them.",
);

pub(crate) fn all() -> Vec<Permission> {
    vec![
        CATALOG_READ.permission(),
        CATALOG_WRITE.permission(),
        CATALOG_WRITE_OWN.permission(),
        CATALOG_PRICES_WRITE.permission(),
        CATALOG_PUBLISH.permission(),
        CATALOG_DELETE.permission(),
        CATALOG_DELETE_OWN.permission(),
        CATALOG_MANAGE.permission(),
        CATALOG_DOCUMENTS_READ.permission(),
        CATALOG_DOCUMENTS_WRITE.permission(),
        CATALOG_RESTRICTIONS_MANAGE.permission(),
        CATALOG_RESTRICTIONS_LIFT.permission(),
        CATALOG_DIGITAL_READ.permission(),
        CATALOG_DIGITAL_WRITE.permission(),
    ]
}
