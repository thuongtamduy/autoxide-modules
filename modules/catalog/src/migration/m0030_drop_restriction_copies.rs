//! Bỏ hai cột của `catalog_restriction` nói một lệnh ẩn được chép từ đâu (`target_org_id`, `origin_id`): không còn cách nào chép sổ sang khách
//! khác nên không gì đọc chúng nữa.

use autoxide_kernel::migration::prelude::*;

const TABLE: &str = "catalog_restriction";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0030_drop_restriction_copies"
    }

    fn up(&self, plan: &mut Plan) {
        // Lệnh ở nút gốc (ID của nút gốc là ID của khách) là của cả khách. Bản trước nhận ra điều đó lúc đọc, bản này chỉ đọc `whole`: dòng nào chưa
        // được ghi như vậy thì ghi ở đây, không thì thứ bị ẩn vì lý do pháp lý hiện lại ở website của cả khách.
        plan.sql("UPDATE catalog_restriction SET whole = TRUE WHERE org_id = tenant_id AND whole = FALSE");
        for column in ["target_org_id", "origin_id"] {
            // migration-safety: lõi 0.10 đòi dừng mọi máy chủ của bản trước khi nâng cấp, nên không bản cũ nào còn đọc hai cột.
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }

    // Mỗi lệnh là lệnh gốc của chính nó. Dựng lại cả bảng để hai cột về đúng chỗ cũ và không nhận `NULL`; index còn nguyên.
    fn down(&self, plan: &mut Plan) {
        for column in ["target_org_id", "origin_id"] {
            plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null(column)));
        }
        let home = |table: &str| {
            format!(
                "(SELECT t.org_id FROM {table} t WHERE t.tenant_id = catalog_restriction.tenant_id \
                 AND t.id = catalog_restriction.target_id)"
            )
        };
        // Thứ bị ẩn có thể đã bị xoá sau khi gỡ ẩn: khi đó chỉ còn nơi áp dụng.
        plan.sql(format!(
            "UPDATE catalog_restriction SET origin_id = id, target_org_id = CASE WHEN whole THEN org_id \
             ELSE COALESCE({}, {}, org_id) END",
            home("catalog_category"),
            home("catalog_product"),
        ));
        plan.rebuild_table(Rebuild::to(before()));
    }
}

/// `catalog_restriction` như m0024 dựng.
fn before() -> Table {
    Table::new(TABLE)
        .column(schema::uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::boolean("whole"))
        .column(schema::uuid("target_org_id"))
        .column(schema::uuid("origin_id"))
        .column(schema::string_len("target_kind", 16))
        .column(schema::uuid("target_id"))
        .column(schema::string_len("source", 16))
        .column(schema::boolean("urgent"))
        .column(schema::string_len("reason", 32))
        .column(schema::string_len("basis", 500))
        .column(schema::string_len_null("authority", 200))
        .column(schema::string_len_null("channel", 16))
        .column(schema::string_len_null("reference", 200))
        .column(schema::string_len_null("note", 1000))
        .column(schema::timestamp_with_time_zone("received_at"))
        .column(schema::timestamp_with_time_zone("due_at"))
        .column(schema::uuid("restricted_by"))
        .column(schema::string_len("restricted_by_kind", 16))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::string_len("name", 200))
        .column(schema::text("slugs"))
        .column(schema::timestamp_with_time_zone_null("lifted_at"))
        .column(schema::uuid_null("lifted_by"))
        .column(schema::string_len_null("lifted_by_kind", 16))
        .column(schema::string_len_null("lift_reason", 1000))
        .column(schema::string_len_null("lift_basis", 500))
        .column(schema::timestamp_with_time_zone_null("content_erased_at"))
        .column(schema::uuid_null("content_erased_by"))
        .column(schema::string_len_null("content_erased_by_kind", 16))
        .column(schema::string_len_null("erase_reason", 1000))
        .column(schema::text_null("content"))
        .primary_key(["tenant_id", "id"])
}
