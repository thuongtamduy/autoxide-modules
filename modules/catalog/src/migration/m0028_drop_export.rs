//! Bỏ `catalog_export`, `catalog_export_part` (m0020): file xuất nay do khung xuất của core giữ. Hai bảng chỉ chứa file tạm, giữ một ngày; người
//! cần thì xuất lại.

use autoxide_kernel::migration::prelude::*;

use super::m0020_create_export;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0028_drop_export"
    }

    fn up(&self, plan: &mut Plan) {
        // Job của cách xuất cũ còn chờ (dựng file, xoá file sau một ngày): không còn ai chạy chúng, và job lạ thì chặn việc tách / gộp khách.
        // raw-sql: hàng đợi job của kernel không có record công khai.
        plan.sql(
            "DELETE FROM catalog_jobs WHERE kind IN ('catalog.export', 'catalog.expire_export')",
        );
        m0020_create_export::Migration.down(plan);
    }

    /// Hai bảng trống: file cũ không lấy lại được.
    fn down(&self, plan: &mut Plan) {
        m0020_create_export::Migration.up(plan);
    }
}
