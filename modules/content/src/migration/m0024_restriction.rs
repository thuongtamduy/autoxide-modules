//! Ẩn bài vì lý do pháp lý (`restrictions.rs`).
//!
//! - `content_restriction`: sổ của mỗi lần ẩn — nguồn yêu cầu, căn cứ, số văn bản, hạn luật đặt, ai ẩn / gỡ ẩn, và nguyên
//!   văn bản đang đăng lúc ẩn. Dòng sống lâu hơn mục (luật bắt giữ dấu vết), nên không theo mục khi mục bị xoá.
//! - `restricted` trên `content_entry` và `content_published`: chép từ sổ để đường đọc công khai lọc ngay trên dòng, không
//!   phải hỏi thêm một bảng ở mỗi request. Dữ liệu có trước: `false`.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "content_restriction";
const OLD_INDEX: &str = "content_published_site_sitemap_idx";
const NEW_INDEX: &str = "content_published_shown_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0024_restriction"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(TABLE)
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid("entry_id"))
                // `authority`, `complaint` hay `self_found`; `urgent` chỉ với cơ quan.
                .column(schema::string_len("source", 16))
                .column(schema::boolean("urgent").default(false))
                .column(schema::string_len("reason", 32))
                .column(schema::string_len("basis", 500))
                // Cơ quan nào yêu cầu và yêu cầu tới bằng cách nào (`document`, `phone`, `electronic`): luật cho cả gọi điện.
                .column(schema::string_len_null("authority", 200))
                .column(schema::string_len_null("channel", 16))
                .column(schema::string_len_null("reference", 200))
                .column(schema::string_len_null("note", 1000))
                .column(schema::timestamp_with_time_zone("received_at"))
                .column(schema::timestamp_with_time_zone("due_at"))
                .column(schema::uuid("restricted_by"))
                .column(schema::string_len("restricted_by_kind", 16))
                .column(schema::timestamp_with_time_zone("created_at"))
                // Mục lúc bị ẩn, để đọc được sổ cả khi mục đã xoá.
                .column(schema::string_len("kind", 16))
                .column(schema::string_len("locale", 16))
                .column(schema::string_len("title", 200))
                .column(schema::text_null("published_path"))
                .column(schema::timestamp_with_time_zone_null("lifted_at"))
                .column(schema::uuid_null("lifted_by"))
                .column(schema::string_len_null("lifted_by_kind", 16))
                .column(schema::string_len_null("lift_reason", 1000))
                .column(schema::string_len_null("lift_basis", 500))
                .column(schema::timestamp_with_time_zone_null("content_erased_at"))
                .column(schema::uuid_null("content_erased_by"))
                .column(schema::string_len_null("content_erased_by_kind", 16))
                .column(schema::string_len_null("erase_reason", 1000))
                // Nguyên văn bản đang đăng lúc ẩn (JSON); `NULL` khi mục không đang đăng. Để cuối bảng: SQLite phải đi qua mọi
                // cột đứng trước cột cần đọc, mà cột này có thể hơn 512 KiB.
                .column(schema::text_null("content")),
        );
        // Sổ trong phạm vi người gọi, và sổ của một mục (cũng để biết mục còn lệnh ẩn nào chưa gỡ).
        plan.create_index(
            Index::new("content_restriction_org_idx").on(TABLE, ["tenant_id", "org_id", "id"]),
        );
        plan.create_index(
            Index::new("content_restriction_entry_idx").on(TABLE, ["tenant_id", "entry_id", "id"]),
        );
        // Danh sách đang ẩn: ít dòng giữa sổ dài.
        plan.create_index(
            Index::new("content_restriction_active_idx")
                .on(TABLE, ["tenant_id", "id"])
                .filter("\"lifted_at\" IS NULL"),
        );
        // Job dọn sổ hết hạn giữ: đi qua mọi khách nên duyệt cả index này, nhưng nó chỉ gồm lệnh đã gỡ.
        plan.create_index(
            Index::new("content_restriction_lifted_idx")
                .on(TABLE, ["tenant_id", "lifted_at"])
                .filter("\"lifted_at\" IS NOT NULL"),
        );
        for table in ["content_entry", "content_published"] {
            plan.alter_table(
                Alter::table(table).add_column(schema::boolean("restricted").default(false)),
            );
        }
        // Trang chuyên mục / thẻ, trang tác giả và sitemap chỉ đi trong index này (m0013): thiếu cờ ở cuối thì phải đọc từng
        // dòng, qua cả thân bài.
        plan.drop_index(OLD_INDEX, "content_published");
        plan.create_index(Index::new(NEW_INDEX).on(
            "content_published",
            ["tenant_id", "locale", "kind", "entry_id", "org_id", "restricted"],
        ));
    }

    fn down(&self, plan: &mut Plan) {
        // Bản trước không biết cờ này: để nguyên thì nội dung cơ quan đã yêu cầu gỡ hiện lại ngay khi lùi. Gỡ hẳn chúng khỏi
        // website; bản nháp và phiên bản còn, sổ và bản gốc thì mất cùng bảng (xuất ra trước khi lùi).
        plan.sql(
            "DELETE FROM content_seo WHERE stage = 'published' AND entry_id IN \
             (SELECT entry_id FROM content_published WHERE restricted)",
        );
        plan.sql("DELETE FROM content_published WHERE restricted");
        // Địa chỉ cũ của chúng dẫn tới chỗ không còn gì: thành "đã gỡ", như khi gỡ thường.
        plan.sql(
            "UPDATE content_redirect SET status_code = 410, to_url = NULL, to_path = NULL \
             WHERE source = 'auto' AND entry_id IN (SELECT id FROM content_entry WHERE restricted)",
        );
        plan.sql(
            "UPDATE content_entry SET status = 'draft', has_unpublished_changes = FALSE \
             WHERE restricted AND status = 'published'",
        );
        plan.drop_index(NEW_INDEX, "content_published");
        plan.create_index(
            Index::new(OLD_INDEX)
                .on("content_published", ["tenant_id", "locale", "kind", "entry_id", "org_id"]),
        );
        for table in ["content_published", "content_entry"] {
            plan.alter_table(Alter::table(table).drop_column("restricted"));
        }
        plan.drop_table(TABLE);
    }
}
