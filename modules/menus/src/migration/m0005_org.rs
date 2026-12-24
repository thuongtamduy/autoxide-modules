//! Nhiều website theo nút tổ chức (M9, đi cùng `content` C16): `menus_menu.org_id` — menu thuộc website của một nút
//! của cây tổ chức trong core. Dữ liệu của cả khách mang nút GỐC (`org_id = tenant_id`, luật của core; không `NULL`:
//! điều kiện lọc theo phạm vi của kernel không khớp dòng `NULL`). Menu cũ được gán nút gốc ngay trong migration này.
//! Mục menu đi theo menu của nó, không có cột riêng.
//!
//! Menu nay duy nhất theo (khách, nút, vị trí, ngôn ngữ): mỗi website có `header` của riêng nó; website không có menu ở
//! nút mình thì dùng menu của nút trên gần nhất (`public.rs`).
//!
//! Giá trị mặc định (UUID toàn số 0) chỉ để thêm được cột NOT NULL vào bảng đã có dòng; câu `UPDATE` ngay sau ghi giá
//! trị thật, mọi lệnh ghi của module ghi luôn cột này.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_org"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("menus_menu")
                .add_column(schema::uuid("org_id").default("00000000-0000-0000-0000-000000000000")),
        );
        plan.sql("UPDATE menus_menu SET org_id = tenant_id");
        // Danh sách quản trị theo phạm vi: `org_id IN (nhánh)` rồi sắp theo id.
        plan.create_index(
            Index::new("menus_menu_org_idx").on("menus_menu", ["tenant_id", "org_id", "id"]),
        );
        // Một menu một (nút, vị trí, ngôn ngữ). Index cũ (không nút) là tiền tố khác thứ tự nên bỏ; index mới cũng phục
        // vụ endpoint công khai (`org_id IN (chuỗi nút của website)` + vị trí + ngôn ngữ).
        plan.drop_index("menus_menu_location_unique", "menus_menu");
        plan.create_index(
            Index::unique("menus_menu_org_location_unique")
                .on("menus_menu", ["tenant_id", "org_id", "location", "locale"]),
        );
    }

    // Lùi: hai website có menu cùng vị trí và ngôn ngữ (chỉ có được sau bản này) làm index duy nhất cũ không dựng lại
    // được: lùi khi đó báo lỗi, không tự xoá menu.
    fn down(&self, plan: &mut Plan) {
        plan.drop_index("menus_menu_org_location_unique", "menus_menu");
        plan.create_index(
            Index::unique("menus_menu_location_unique")
                .on("menus_menu", ["tenant_id", "location", "locale"]),
        );
        plan.drop_index("menus_menu_org_idx", "menus_menu");
        plan.alter_table(Alter::table("menus_menu").drop_column("org_id"));
    }
}
