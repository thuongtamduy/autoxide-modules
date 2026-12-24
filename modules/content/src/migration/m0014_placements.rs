//! Vị trí hiển thị (`content_placement`) và banner (`content_banner`) của website.
//!
//! - Vị trí: một ô có tên trên website (`home.hero`, `sidebar`…), khoá duy nhất theo khách. Dùng chung mọi ngôn ngữ:
//!   bố cục website không đổi theo ngôn ngữ, banner mới theo ngôn ngữ.
//! - Banner: nội dung hiện ở một vị trí, theo ngôn ngữ, thứ tự (`position`), khung giờ (`starts_at` / `ends_at`, UTC)
//!   và bật / tắt. Chỉ giữ ID vị trí (cùng module, như mọi bảng con của module này) và ID file ảnh của module `files`
//!   (core, không foreign key xuyên module).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0014_placements"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_placement")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                // Khoá ổn định website dùng để gọi (`home.hero`): chữ thường ASCII, số, nối bằng `.`, `-`, `_`.
                .column(schema::string_len("key", 64))
                .column(schema::string_len("name", 200))
                .column(schema::timestamp_with_time_zone("created_at"))
                // Đổi khi sửa tên hay sắp lại thứ tự banner: phiên bản (`ETag`) của vị trí.
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Tra theo khoá (mọi endpoint) và chặn trùng khoá trong một khách.
        plan.create_index(
            Index::unique("content_placement_key_unique")
                .on("content_placement", ["tenant_id", "key"]),
        );
        // Danh sách quản trị (keyset theo id).
        plan.create_index(
            Index::new("content_placement_list_idx").on("content_placement", ["tenant_id", "id"]),
        );

        plan.create_table(
            Table::new("content_banner")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("placement_id"))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("title", 200))
                .column(schema::string_len("subtitle", 500))
                // Đã kiểm và chuẩn hoá (chỉ ASCII nhìn thấy được), tối đa 2048 byte; rỗng: không có link.
                .column(schema::string_len("link_url", 2048))
                .column(schema::uuid_null("image_file_id"))
                .column(schema::integer("position"))
                .column(schema::timestamp_with_time_zone_null("starts_at"))
                .column(schema::timestamp_with_time_zone_null("ends_at"))
                .column(schema::boolean("enabled").default(true))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Đọc công khai và sắp lại: banner của một vị trí, một ngôn ngữ, theo thứ tự.
        plan.create_index(
            Index::new("content_banner_show_idx")
                .on("content_banner", ["tenant_id", "placement_id", "locale", "position", "id"]),
        );
        // Danh sách quản trị của một vị trí (keyset theo id).
        plan.create_index(
            Index::new("content_banner_placement_idx")
                .on("content_banner", ["tenant_id", "placement_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_banner");
        plan.drop_table("content_placement");
    }
}
