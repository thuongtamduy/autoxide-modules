//! Nhiều website theo nút tổ chức (C16): cột `org_id` (nút của cây tổ chức trong core) trên các bảng có dữ liệu riêng
//! của một website.
//!
//! - Theo luật của core, dữ liệu của cả khách mang nút GỐC: `org_id = tenant_id` (`autoxide_kernel::tenancy::root_of`),
//!   không dùng `NULL` — điều kiện lọc theo phạm vi của kernel (`Principal::scope`) không khớp dòng `NULL`. Dữ liệu cũ
//!   được gán nút gốc ngay trong migration này (một câu `UPDATE` chuẩn SQL mỗi bảng, chạy như nhau trên hai database).
//! - `content_entry` (mục), `content_term` (chuyên mục / thẻ), `content_author` (tác giả), `content_redirect` (chuyển
//!   hướng), `content_placement` (vị trí hiển thị; banner theo vị trí của nó) mang nút thật.
//! - `content_published`, `content_schedule`, `content_entry_ai` chép nút của mục (chỉ `transfer.rs` đổi, cùng transaction) để
//!   danh sách công khai / lịch / chờ duyệt lọc theo nút bằng index, không phải đọc lại bảng mục.
//! - Khoá vị trí nay duy nhất theo (khách, nút, khoá): mỗi website có `home.hero` của riêng nó.
//!
//! Giá trị mặc định (UUID toàn số 0) chỉ để thêm được cột NOT NULL vào bảng đã có dòng; câu `UPDATE` ngay sau ghi giá
//! trị thật, mọi lệnh ghi của module ghi luôn cột này. Mặc định đó VẪN Ở LẠI trên cột (bỏ mặc định trên SQLite phải
//! dựng lại bảng): migration sau này chèn dòng bằng SQL tay thì phải ghi `org_id`, không thì dòng nằm ở một nút không
//! có (người có quyền cả khách thấy trong danh sách, mở theo id lại 404).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const NIL: &str = "00000000-0000-0000-0000-000000000000";

/// Bảng có `org_id` và index danh sách theo nút của nó (`tenant_id`, `org_id`, rồi cột sắp).
const TABLES: [(&str, &str, &[&str]); 8] = [
    ("content_entry", "content_entry_org_idx", &["tenant_id", "org_id", "id"]),
    ("content_term", "content_term_org_idx", &["tenant_id", "org_id", "id"]),
    ("content_author", "content_author_org_idx", &["tenant_id", "org_id", "id"]),
    ("content_redirect", "content_redirect_org_idx", &["tenant_id", "org_id", "id"]),
    ("content_placement", "content_placement_org_idx", &["tenant_id", "org_id", "id"]),
    ("content_schedule", "content_schedule_org_idx", &["tenant_id", "org_id", "id"]),
    (
        "content_entry_ai",
        "content_entry_ai_org_idx",
        &["tenant_id", "org_id", "review_pending", "entry_id"],
    ),
    // Bảng đã đăng: index công khai ở dưới (nút ở CUỐI index sắp theo ngày đăng).
    ("content_published", "content_published_org_idx", &["tenant_id", "org_id", "entry_id"]),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0013_org"
    }

    fn up(&self, plan: &mut Plan) {
        for (table, index, columns) in TABLES {
            plan.alter_table(Alter::table(table).add_column(schema::uuid("org_id").default(NIL)));
            plan.sql(format!("UPDATE {table} SET org_id = tenant_id"));
            plan.create_index(Index::new(index).on(table, columns.iter().copied()));
        }
        // Danh sách công khai và sitemap của một website: `org_id IN (nút của website và các nút trên)` — vài giá trị.
        // Đặt nút ở cuối index đang phục vụ việc sắp (ngày đăng / id) để keyset vẫn đi thẳng trong index, điều kiện nút
        // lọc ngay trên index (không đọc dòng). Index mới chứa index cũ làm tiền tố nên bỏ index cũ.
        plan.drop_index("content_published_list_idx", "content_published");
        plan.create_index(Index::new("content_published_site_list_idx").on(
            "content_published",
            ["tenant_id", "locale", "kind", "published_at", "entry_id", "org_id"],
        ));
        plan.drop_index("content_published_sitemap_idx", "content_published");
        plan.create_index(
            Index::new("content_published_site_sitemap_idx")
                .on("content_published", ["tenant_id", "locale", "kind", "entry_id", "org_id"]),
        );
        // Khoá vị trí theo website.
        plan.drop_index("content_placement_key_unique", "content_placement");
        plan.create_index(
            Index::unique("content_placement_org_key_unique")
                .on("content_placement", ["tenant_id", "org_id", "key"]),
        );
    }

    // Lùi: trả index cũ rồi bỏ cột. Khoá vị trí trùng giữa hai website (chỉ có được sau bản này) làm index duy nhất cũ
    // không dựng lại được: lùi khi đó báo lỗi, không tự xoá vị trí.
    fn down(&self, plan: &mut Plan) {
        plan.drop_index("content_placement_org_key_unique", "content_placement");
        plan.create_index(
            Index::unique("content_placement_key_unique")
                .on("content_placement", ["tenant_id", "key"]),
        );
        plan.drop_index("content_published_site_sitemap_idx", "content_published");
        plan.create_index(
            Index::new("content_published_sitemap_idx")
                .on("content_published", ["tenant_id", "locale", "kind", "entry_id"]),
        );
        plan.drop_index("content_published_site_list_idx", "content_published");
        plan.create_index(
            Index::new("content_published_list_idx").on(
                "content_published",
                ["tenant_id", "locale", "kind", "published_at", "entry_id"],
            ),
        );
        for (table, index, _) in TABLES.iter().rev() {
            plan.drop_index(*index, *table);
            plan.alter_table(Alter::table(*table).drop_column("org_id"));
        }
    }
}
