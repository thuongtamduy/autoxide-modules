//! Bảng `content_redirect` (chuyển hướng theo khách và ngôn ngữ: đường dẫn nguồn → đích, hay 410) và
//! `content_redirect_lock` (một dòng mỗi khách, để các thay đổi chuyển hướng chạy lần lượt khi kiểm vòng / chuỗi).
//!
//! Độ dài tính sao cho mọi cột trong index nằm dưới giới hạn một dòng index của PostgreSQL (khoảng 2700 byte):
//! đường dẫn tối đa 1024 byte (service kiểm theo byte, không theo ký tự).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0005_create_redirect"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("content_redirect")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("locale", 35))
                // Đường dẫn nguồn đã chuẩn hoá (bắt đầu bằng `/`, không query, không `/` cuối).
                .column(schema::string_len("from_path", 1024))
                // Đích như trả cho trình duyệt (đường dẫn `/…` hay URL `http(s)://…`, chỉ ký tự ASCII); rỗng khi 410.
                .column(schema::string_len_null("to_url", 2048))
                // Đích chuẩn hoá như nguồn khi đích nằm trong site (để đi theo chuỗi chuyển hướng); rỗng khi đích là
                // site khác hay 410.
                .column(schema::string_len_null("to_path", 1024))
                .column(schema::integer("status_code"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at")),
        );
        // Một nguồn một chuyển hướng trong một ngôn ngữ; database từ chối trùng kể cả khi hai request tới cùng lúc.
        // Cũng là index của việc tra "nguồn → đích".
        plan.create_index(
            Index::unique("content_redirect_from_unique")
                .on("content_redirect", ["tenant_id", "locale", "from_path"]),
        );
        // Đi ngược chuỗi: chuyển hướng nào trỏ tới một đường dẫn.
        plan.create_index(
            Index::new("content_redirect_to_idx")
                .on("content_redirect", ["tenant_id", "locale", "to_path"]),
        );
        // Danh sách phân trang theo id (UUIDv7 = thứ tự tạo), có hay không lọc ngôn ngữ.
        plan.create_index(
            Index::new("content_redirect_list_idx").on("content_redirect", ["tenant_id", "id"]),
        );
        plan.create_index(
            Index::new("content_redirect_locale_list_idx")
                .on("content_redirect", ["tenant_id", "locale", "id"]),
        );

        plan.create_table(
            Table::new("content_redirect_lock")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id")),
        );
        plan.create_index(
            Index::unique("content_redirect_lock_unique")
                .on("content_redirect_lock", ["tenant_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("content_redirect_lock");
        plan.drop_table("content_redirect");
    }
}
