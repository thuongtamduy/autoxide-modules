//! Bảng của phần form: định nghĩa form, từng phiên bản của các trường, bài người xem gửi, và email có trong bài gửi (để
//! tìm mọi bài của một người khi họ yêu cầu xem hay xoá dữ liệu).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0002_forms"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("engage_form")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::string_len("key", 64))
                .column(schema::string_len("name", 200))
                .column(schema::string_len("status", 16))
                // Ngôn ngữ gốc của form: chữ nào thiếu bản dịch thì dùng bản này; thư báo cũng viết bằng nó.
                .column(schema::string_len("default_locale", 16))
                .column(schema::integer("version"))
                // Bốn cột JSON (chữ, đọc / ghi cả khối): các trường, nguồn được gửi, email báo, lời cảm ơn.
                .column(schema::text("fields"))
                .column(schema::text("allowed_origins"))
                .column(schema::text("notify_emails"))
                .column(schema::text("success_message"))
                .column(schema::integer("retention_days"))
                .column(schema::uuid_null("created_by"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Khoá duy nhất trong cả khách (không theo nút): website hỏi form chỉ bằng khoá.
        plan.create_index(
            Index::unique("engage_form_key_unique").on("engage_form", ["tenant_id", "key"]),
        );
        plan.create_index(
            Index::new("engage_form_tenant_list_idx").on("engage_form", ["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("engage_form_org_list_idx").on("engage_form", ["tenant_id", "org_id", "id"]),
        );
        plan.create_index(
            Index::new("engage_form_created_by_idx").on("engage_form", ["tenant_id", "created_by"]),
        );

        plan.create_table(
            Table::new("engage_form_version")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("form_id"))
                .column(schema::integer("version"))
                .column(schema::string_len("default_locale", 16))
                .column(schema::text("fields"))
                .column(schema::timestamp_with_time_zone("created_at")),
        );
        plan.create_index(
            Index::unique("engage_form_version_unique")
                .on("engage_form_version", ["tenant_id", "form_id", "version"]),
        );
        plan.create_index(
            Index::new("engage_form_version_org_idx")
                .on("engage_form_version", ["tenant_id", "org_id", "id"]),
        );

        plan.create_table(
            Table::new("engage_form_submission")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("form_id"))
                .column(schema::integer("form_version"))
                .column(schema::string_len("status", 16))
                // Vì sao bị giữ ở `spam` (`trap`, `email_limit`, `links`, `duplicate`, `manual`); trống khi không phải spam.
                .column(schema::string_len_null("spam_reason", 32))
                // JSON `{khoá trường: câu trả lời}`.
                .column(schema::text("answers"))
                // JSON: nguyên văn từng ô đồng ý đã đánh dấu, ngôn ngữ, phiên bản, thời điểm (bằng chứng đồng ý).
                .column(schema::text("consents"))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len_null("page_url", 2048))
                // Khoá client tự sinh cho một lần gửi: gửi lại (bấm hai lần, mạng chập chờn) không tạo hai bài.
                .column(schema::uuid_null("submission_key"))
                .column(schema::string_len("content_hash", 64))
                // Tài khoản đang đăng nhập lúc gửi: chỉ để xuất / xoá theo tài khoản.
                .column(schema::uuid_null("user_id"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                // Hạn đã báo cho người gửi: không việc gì (kéo dài hạn của form, bỏ khỏi spam) giữ bài quá lúc này.
                .column(schema::timestamp_with_time_zone("kept_until"))
                // Hạn xoá đang áp: `kept_until`, hoặc sớm hơn khi bài là spam.
                .column(schema::timestamp_with_time_zone("expires_at")),
        );
        plan.create_index(
            Index::unique("engage_form_submission_key_unique")
                .on("engage_form_submission", ["tenant_id", "form_id", "submission_key"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_org_idx")
                .on("engage_form_submission", ["tenant_id", "org_id", "id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_form_idx")
                .on("engage_form_submission", ["tenant_id", "form_id", "id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_status_idx")
                .on("engage_form_submission", ["tenant_id", "form_id", "status", "id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_hash_idx")
                .on("engage_form_submission", ["tenant_id", "form_id", "content_hash"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_user_idx")
                .on("engage_form_submission", ["tenant_id", "user_id"]),
        );
        // Job xoá theo hạn lưu quét cả database.
        plan.create_index(
            Index::new("engage_form_submission_expires_sweep_idx")
                .on("engage_form_submission", ["expires_at"]),
        );

        plan.create_table(
            Table::new("engage_form_submission_email")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("form_id"))
                .column(schema::uuid("submission_id"))
                .column(schema::string_len("email", 254)),
        );
        plan.create_index(
            Index::unique("engage_form_submission_email_unique")
                .on("engage_form_submission_email", ["tenant_id", "email", "submission_id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_email_submission_idx")
                .on("engage_form_submission_email", ["tenant_id", "submission_id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_email_form_idx")
                .on("engage_form_submission_email", ["tenant_id", "form_id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_email_org_idx")
                .on("engage_form_submission_email", ["tenant_id", "org_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("engage_form_submission_email");
        plan.drop_table("engage_form_submission");
        plan.drop_table("engage_form_version");
        plan.drop_table("engage_form");
    }
}
