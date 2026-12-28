//! Bốn mốc thời gian mà module phải nhớ thay vì đoán: cửa hàng được báo về một tin chờ quá lâu lúc nào, tài khoản của khách bị gộp về đây lúc nào, kiện mang mã hãng trả từ lúc nào, lần cuối hãng trả lời nhãn của kiện là cho lệnh hỏi lúc nào; mã người gõ có thể là của những tài khoản nào; và index cho danh sách tin cần người xem.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct KnownWhen;

impl Migration for KnownWhen {
    fn name(&self) -> &'static str {
        "m0002_known_when"
    }

    fn up(&self, plan: &mut Plan) {
        let at = schema::timestamp_with_time_zone_null;
        plan.alter_table(Alter::table("shipping_account").add_column(at("joined_at")));
        plan.alter_table(Alter::table("shipping_parcel").add_column(at("label_asked_at")));
        plan.alter_table(Alter::table("shipping_parcel").add_column(at("code_at")));
        plan.alter_table(
            Alter::table("shipping_parcel").add_column(schema::text_null("code_homes")),
        );
        plan.alter_table(Alter::table("shipping_update").add_column(at("told_at")));
        plan.create_index(
            Index::new("shipping_update_problem_idx")
                .on("shipping_update", ["tenant_id", "id"])
                .filter("problem IS NOT NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("shipping_update_problem_idx", "shipping_update");
        plan.alter_table(Alter::table("shipping_update").drop_column("told_at"));
        plan.alter_table(Alter::table("shipping_parcel").drop_column("code_homes"));
        plan.alter_table(Alter::table("shipping_parcel").drop_column("code_at"));
        plan.alter_table(Alter::table("shipping_parcel").drop_column("label_asked_at"));
        plan.alter_table(Alter::table("shipping_account").drop_column("joined_at"));
    }
}
