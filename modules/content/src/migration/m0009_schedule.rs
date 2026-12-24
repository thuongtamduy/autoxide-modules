//! Lịch đăng / gỡ của mục (`content_schedule`, `schedules.rs`): đến giờ thì job của khách chạy đúng đường đăng / gỡ
//! tay. Bảng job (`content_jobs`) đã có từ m0008.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_schedule"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_schedule")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Chỉ giữ ID của mục (cùng module, không foreign key: xoá mục thì service xoá lịch cùng transaction).
                .column(schema::uuid("entry_id"))
                // `publish` hay `unpublish`.
                .column(schema::string_len("action", 16))
                // Giờ hẹn (UTC).
                .column(schema::timestamp_with_time_zone("run_at"))
                // `pending`, `done`, `failed`, `canceled`.
                .column(schema::string_len("status", 16))
                // Lịch đăng: phiên bản của mục người hẹn đã duyệt (`updated_at` lúc hẹn); mục đổi sau đó thì không đăng.
                .column(schema::timestamp_with_time_zone_null("entry_version"))
                // Ảnh chụp quyền của người hẹn (JSON) để job chạy như chính họ; bỏ khi lịch không còn chờ.
                .column(schema::text_null("requested_by"))
                // Mã lỗi (i18n key) khi chạy hỏng (`failed`) hay lý do huỷ tự động (`canceled`).
                .column(schema::string_len_null("error_code", 100))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                // Lúc lịch thôi chờ (chạy xong, hỏng hay bị huỷ).
                .column(schema::timestamp_with_time_zone_null("finished_at")),
        );
        // Các lịch của một mục theo id (danh sách), và lịch đến hạn của mục (job) — cùng tiền tố `(tenant_id, entry_id)`.
        plan.create_index(
            Index::new("content_schedule_entry_idx")
                .on("content_schedule", ["tenant_id", "entry_id", "id"]),
        );
        plan.create_index(
            Index::new("content_schedule_due_idx")
                .on("content_schedule", ["tenant_id", "entry_id", "status", "run_at"]),
        );
        // Danh sách lịch của khách theo id, không lọc trạng thái.
        plan.create_index(
            Index::new("content_schedule_list_idx").on("content_schedule", ["tenant_id", "id"]),
        );
        // Danh sách lịch của khách lọc theo trạng thái (lịch còn chờ), theo id.
        plan.create_index(
            Index::new("content_schedule_status_idx")
                .on("content_schedule", ["tenant_id", "status", "id"]),
        );
        // Xoá tài khoản: tìm lịch người đó hẹn.
        plan.create_index(
            Index::new("content_schedule_created_by_idx")
                .on("content_schedule", ["tenant_id", "created_by"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_schedule");
    }
}
