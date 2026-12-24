//! Phần dùng chung của ba phần: outbox (`engage_events`), hàng đợi job (`engage_jobs`) và bộ đếm giới hạn số lần gửi
//! (`engage_submit_limit`, xem `limits.rs`).

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

/// Bảng phụ do kernel định nghĩa, module sở hữu.
const HELPERS: &[HelperTable] = &[HelperTable::Events, HelperTable::Jobs];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0001_base"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("engage_submit_limit")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // HMAC (64 chữ số hex) của "việc + người gửi": không lưu địa chỉ IP hay email.
                .column(schema::string_len("key", 64))
                .column(schema::timestamp_with_time_zone("window_start"))
                .column(schema::integer("hits"))
                .column(schema::timestamp_with_time_zone("expires_at")),
        );
        // Một bộ đếm mỗi (khoá, khung giờ): hai request tới cùng lúc cộng vào cùng một dòng.
        plan.create_index(
            Index::unique("engage_submit_limit_key_unique")
                .on("engage_submit_limit", ["tenant_id", "key", "window_start"]),
        );
        // Job dọn quét cả database theo hạn: index không bắt đầu bằng `tenant_id` thì tên kết bằng `_sweep_idx`.
        plan.create_index(
            Index::new("engage_submit_limit_expires_sweep_idx")
                .on("engage_submit_limit", ["expires_at"]),
        );
        helper_tables(plan, "engage", HELPERS);
    }

    fn down(&self, plan: &mut Plan) {
        drop_helper_tables(plan, "engage", HELPERS);
        plan.drop_table("engage_submit_limit");
    }
}
