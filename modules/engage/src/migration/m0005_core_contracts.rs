//! Chuyển sang hợp đồng ổn định của core 0.3: bộ đếm và token form của core thay bộ đếm tự viết; không giữ bản sao "đã xác thực số
//! điện thoại" nữa; số điện thoại trong bài gửi tra được khi người gửi đòi xem hay xoá dữ liệu; thư bản tin xếp cùng transaction nên
//! không còn trạng thái "đang trao"; đăng ký giữ phiên bản thông báo quyền riêng tư người đọc đã xem.

use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};

const HELPERS: &[HelperTable] = &[HelperTable::Throttle, HelperTable::AntispamNonces];
const PHONE: &str = "engage_form_submission_phone";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_core_contracts"
    }

    fn up(&self, plan: &mut Plan) {
        // Bộ đếm cũ chỉ sống tới một ngày: bỏ thẳng, trần đếm lại từ đầu.
        plan.drop_table("engage_submit_limit");
        helper_tables(plan, "engage", HELPERS);

        plan.create_table(
            Table::new(PHONE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("form_id"))
                .column(schema::uuid("submission_id"))
                // Dạng quốc tế: `+` và tối đa 15 chữ số.
                .column(schema::string_len("phone", 16)),
        );
        plan.create_index(
            Index::unique("engage_form_submission_phone_unique")
                .on(PHONE, ["tenant_id", "phone", "submission_id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_phone_submission_idx")
                .on(PHONE, ["tenant_id", "submission_id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_phone_form_idx").on(PHONE, ["tenant_id", "form_id"]),
        );
        plan.create_index(
            Index::new("engage_form_submission_phone_org_idx")
                .on(PHONE, ["tenant_id", "org_id", "id"]),
        );
        // Bài đã nhận trước đây: mỗi bài một dòng trống nghĩa là "chưa đọc số điện thoại". Đọc câu trả lời là việc của code, làm khi có yêu
        // cầu theo số điện thoại đầu tiên của khách (`forms/person.rs`): bảng lớn không làm migration chạy lâu. ID của dòng là ID bài gửi.
        plan.sql(
            "INSERT INTO engage_form_submission_phone (id, tenant_id, org_id, form_id, submission_id, phone) \
             SELECT id, tenant_id, org_id, form_id, id, '' FROM engage_form_submission",
        );
        // Hai cột "đã xác thực số" của `engage_comment_account` không ai đọc nữa nhưng GIỮ nguyên: lùi về bản trước thì người bình luận vẫn
        // còn được xác thực. Bản sau mới bỏ.

        // `NULL`: đăng ký khi khách chưa nối bản tin với một mục đích của module `privacy`, hay người được nhập.
        plan.alter_table(
            Alter::table("engage_newsletter_subscription")
                .add_column(schema::integer_null("notice_version")),
        );
        // Thư của lượt gửi chết giữa chừng, không biết đã trao chưa: coi như bỏ lỡ (thà thiếu một thư còn hơn gửi hai).
        plan.sql(
            "UPDATE engage_newsletter_delivery SET status = 'skipped', reason = 'interrupted' \
             WHERE status = 'claimed'",
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("engage_newsletter_subscription").drop_column("notice_version"),
        );
        plan.drop_table(PHONE);
        drop_helper_tables(plan, "engage", HELPERS);
        plan.create_table(
            Table::new("engage_submit_limit")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("key", 64))
                .column(schema::timestamp_with_time_zone("window_start"))
                .column(schema::integer("hits"))
                .column(schema::timestamp_with_time_zone("expires_at")),
        );
        plan.create_index(
            Index::unique("engage_submit_limit_key_unique")
                .on("engage_submit_limit", ["tenant_id", "key", "window_start"]),
        );
        plan.create_index(
            Index::new("engage_submit_limit_expires_sweep_idx")
                .on("engage_submit_limit", ["expires_at"]),
        );
    }
}
