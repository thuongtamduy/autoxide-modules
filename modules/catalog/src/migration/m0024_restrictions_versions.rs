//! Ẩn sản phẩm / danh mục vì lý do pháp lý (`restrictions.rs`) và bản đã đăng sau mỗi lần sửa (`versions.rs`).
//!
//! - `catalog_restriction`: sổ của mỗi lần ẩn — nguồn yêu cầu, căn cứ, hạn luật đặt, nơi áp dụng, ai ẩn / gỡ ẩn, và nguyên văn thứ đang
//!   công khai lúc ẩn. Dòng sống lâu hơn thứ bị ẩn. Đường đọc công khai hỏi sổ một lần mỗi request: thường không dòng nào chưa gỡ.
//! - `catalog_version`: người mua đã thấy gì, từ lúc nào tới lúc nào. `label` (dữ liệu nhãn) giữ lâu hơn `content` (phần còn lại).
//! - `catalog_document_holder`: tên người đứng tên giấy tờ trong các bản đó, để riêng: xoá tên một người là xoá một dòng ở đây, không sửa
//!   bản cũ nào.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0024_restrictions_versions"
    }

    fn up(&self, plan: &mut Plan) {
        restriction(plan);
        version(plan);
    }

    fn down(&self, plan: &mut Plan) {
        // Bản trước không biết sổ này: để nguyên thì hàng cơ quan đã yêu cầu gỡ hiện lại ngay khi lùi. Đưa hẳn chúng khỏi website, kể cả thứ
        // chỉ bị ẩn ở một chi nhánh (xuất sổ ra trước khi lùi).
        for (table, set) in [
            ("catalog_product", "status = 'draft', first_active_at = NULL"),
            ("catalog_category", "visible = FALSE"),
        ] {
            plan.sql(format!(
                "UPDATE {table} SET {set} WHERE EXISTS (SELECT 1 FROM catalog_restriction r \
                 WHERE r.tenant_id = {table}.tenant_id AND r.target_id = {table}.id AND r.lifted_at IS NULL)"
            ));
        }
        // Danh sách sắp theo giá đọc bảng dẫn xuất này trước khi xét trạng thái sản phẩm.
        plan.sql(
            "DELETE FROM catalog_price_span WHERE EXISTS (SELECT 1 FROM catalog_restriction r \
             WHERE r.tenant_id = catalog_price_span.tenant_id AND r.target_id = catalog_price_span.product_id \
             AND r.lifted_at IS NULL)",
        );
        plan.drop_table("catalog_document_holder");
        plan.drop_table("catalog_version");
        plan.drop_table("catalog_restriction");
    }
}

fn restriction(plan: &mut Plan) {
    const TABLE: &str = "catalog_restriction";
    plan.create_table(
        Table::new(TABLE)
            .column(schema::uuid("id"))
            .column(schema::uuid("tenant_id"))
            // Nơi áp dụng: nút này và các nút dưới nó. Nút của chính thứ bị ẩn thì `whole`: mọi website.
            .column(schema::uuid("org_id"))
            .column(schema::boolean("whole"))
            // Nút của thứ bị ẩn, ở khách đang giữ dòng này: khác nút hiện tại của nó thì dòng này là bản chép sau khi tách / gộp.
            .column(schema::uuid("target_org_id"))
            // ID của lệnh gốc: bản chép sau khi tách khách giữ nó, để gộp về rồi tách lại không nhân đôi sổ.
            .column(schema::uuid("origin_id"))
            // `product` hay `category`.
            .column(schema::string_len("target_kind", 16))
            .column(schema::uuid("target_id"))
            // `authority`, `complaint` hay `self_found`; `urgent` chỉ với cơ quan.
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
            // Tên và slug lúc bị ẩn, để đọc được sổ và xoá cache; slug rỗng: lúc đó chưa công khai.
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
            // Nguyên văn thứ người mua thấy (JSON). Để cuối bảng: SQLite phải đi qua mọi cột đứng trước cột cần đọc.
            .column(schema::text_null("content"))
            // Đi theo thứ bị ẩn khi tách khách, mà danh mục dùng chung thì được chép: hai khách có thể cùng giữ một ID.
            .primary_key(["tenant_id", "id"]),
    );
    // Sổ trong phạm vi người gọi, và sổ của một thứ.
    plan.create_index(
        Index::new("catalog_restriction_org_idx").on(TABLE, ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("catalog_restriction_target_idx").on(TABLE, ["tenant_id", "target_id", "id"]),
    );
    // Mỗi request công khai hỏi index này: chỉ gồm lệnh chưa gỡ, đủ mọi cột câu hỏi cần.
    plan.create_index(
        Index::new("catalog_restriction_active_idx")
            .on(TABLE, ["tenant_id", "target_kind", "target_id", "org_id", "whole"])
            .filter("\"lifted_at\" IS NULL"),
    );
    // Job dọn sổ hết hạn giữ: đi qua mọi khách, chỉ gồm lệnh đã gỡ.
    plan.create_index(
        Index::new("catalog_restriction_lifted_sweep_idx")
            .on(TABLE, ["lifted_at", "tenant_id"])
            .filter("\"lifted_at\" IS NOT NULL"),
    );
}

fn version(plan: &mut Plan) {
    const TABLE: &str = "catalog_version";
    plan.create_table(
        Table::new(TABLE)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            // `product` hay `category`.
            .column(schema::string_len("target_kind", 16))
            .column(schema::uuid("target_id"))
            .column(schema::timestamp_with_time_zone("shown_from"))
            // `NULL`: đang công khai.
            .column(schema::timestamp_with_time_zone_null("shown_to"))
            .column(schema::text("label"))
            // `NULL`: đã hết hạn giữ, chỉ còn dữ liệu nhãn.
            .column(schema::text_null("content")),
    );
    // Các bản của một thứ, mới nhất trước; bản lúc một giờ nào đó.
    plan.create_index(
        Index::new("catalog_version_target_idx")
            .on(TABLE, ["tenant_id", "target_id", "shown_from", "id"]),
    );
    // Mỗi thứ chỉ một bản đang công khai, kể cả khi hai lệnh ghi cùng lúc. Kèm nút vì khi gộp khách, danh mục dùng chung mà cả hai bên từng
    // sửa mang hai bản như vậy, mỗi bên một nút, cho tới khi `relocation::FixAfter` đóng bản của bên vừa gộp.
    plan.create_index(
        Index::unique("catalog_version_current_unique")
            .on(TABLE, ["tenant_id", "target_id", "org_id"])
            .filter("\"shown_to\" IS NULL"),
    );
    // Job dọn: đi qua mọi khách.
    plan.create_index(
        Index::new("catalog_version_ended_sweep_idx")
            .on(TABLE, ["shown_to", "tenant_id"])
            .filter("\"shown_to\" IS NOT NULL"),
    );
    const HOLDER: &str = "catalog_document_holder";
    plan.create_table(
        Table::new(HOLDER)
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("document_id"))
            .column(schema::string_len("name", 200))
            // Tên đã xoá theo yêu cầu: lúc nào, vì sao.
            .column(schema::timestamp_with_time_zone_null("erased_at"))
            .column(schema::string_len_null("erase_reason", 1000)),
    );
    plan.create_index(
        Index::new("catalog_document_holder_document_idx")
            .on(HOLDER, ["tenant_id", "document_id", "id"]),
    );
}
