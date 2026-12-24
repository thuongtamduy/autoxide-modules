//! Bảng của phần bình luận (`engage_comment…`, xem `comments/entity.rs`): bình luận, luồng theo bài, tài khoản bình luận,
//! báo vi phạm / yêu cầu gỡ, nhật ký duyệt, chặn. Chỉ giữ ID của bài (`content`) và tài khoản (`auth`).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_comments"
    }

    fn up(&self, plan: &mut Plan) {
        threads(plan);
        comments(plan);
        accounts(plan);
        reports(plan);
        actions(plan);
        blocks(plan);
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("engage_comment_block");
        plan.drop_table("engage_comment_action");
        plan.drop_table("engage_comment_report");
        plan.drop_table("engage_comment_account");
        plan.drop_table("engage_comment");
        plan.drop_table("engage_comment_thread");
    }
}

fn threads(plan: &mut Plan) {
    plan.create_table(
        Table::new("engage_comment_thread")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            // Nút (website) của bài; bài chuyển nút thì mọi dòng của luồng đổi theo.
            .column(schema::uuid("org_id"))
            .column(schema::uuid("entry_id"))
            // Người quản lý đóng: không nhận bình luận mới, bình luận cũ vẫn hiện.
            .column(schema::boolean("closed").default(false))
            // Bài đã bị xoá hẳn: ẩn hết, chờ job xoá.
            .column(schema::boolean("entry_deleted").default(false))
            // Số bình luận đang hiện (cả trả lời).
            .column(schema::integer("comment_count").default(0))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    // Một luồng mỗi bài: hai bình luận đầu tiên tới cùng lúc dùng chung một dòng (cũng là dòng khoá của luồng).
    plan.create_index(
        Index::unique("engage_comment_thread_entry_unique")
            .on("engage_comment_thread", ["tenant_id", "entry_id"]),
    );
    plan.create_index(
        Index::new("engage_comment_thread_list_idx")
            .on("engage_comment_thread", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_thread_org_idx")
            .on("engage_comment_thread", ["tenant_id", "org_id", "id"]),
    );
}

fn comments(plan: &mut Plan) {
    plan.create_table(
        Table::new("engage_comment")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("entry_id"))
            // Bình luận gốc của luồng; NULL: chính nó là gốc. Chỉ hai cấp.
            .column(schema::uuid_null("root_id"))
            // Bình luận được trả lời (có thể là một trả lời khác cùng gốc).
            .column(schema::uuid_null("reply_to_id"))
            // Tài khoản viết; NULL sau khi người viết xoá bình luận hay xoá tài khoản.
            .column(schema::uuid_null("author_id"))
            // Tên hiển thị LÚC GỬI: người duyệt duyệt cả tên, đổi tên sau không đổi bình luận cũ.
            .column(schema::string_len("author_name", 80))
            // Chữ thuần đã kiểm (`comments/text.rs`); HTML dựng khi đọc.
            .column(schema::text("body"))
            // `pending`, `published`, `rejected`, `spam`, `removed` (gỡ vì vi phạm), `deleted` (người viết xoá).
            .column(schema::string_len("status", 16))
            // Có mặt trên website: đang hiện, hay là chỗ giữ của một gốc đã mất mà còn trả lời đang hiện.
            .column(schema::boolean("listed").default(false))
            // Vì sao chờ duyệt: `first_comment`, `links`, `words`, `reports`.
            .column(schema::string_len_null("held_for", 16))
            // Số trả lời đang hiện (chỉ ở gốc).
            .column(schema::integer("reply_count").default(0))
            // Số báo vi phạm / yêu cầu gỡ đang chờ xử lý.
            .column(schema::integer("open_reports").default(0))
            // Người duyệt đã bác báo vi phạm: báo thêm không tự ẩn nữa (vẫn vào hàng việc).
            .column(schema::boolean("reports_cleared").default(false))
            .column(schema::timestamp_with_time_zone_null("edited_at"))
            .column(schema::timestamp_with_time_zone_null("removed_at"))
            // Căn cứ gỡ người duyệt ghi.
            .column(schema::string_len_null("basis", 500))
            // Từng bị gỡ vì vi phạm: luật bắt giữ bản gốc tới mốc này, kể cả khi sau đó được khôi phục hay người viết xoá.
            .column(schema::timestamp_with_time_zone_null("kept_until"))
            // Job xoá sau mốc này. NULL: không có hạn.
            .column(schema::timestamp_with_time_zone_null("purge_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    // Website: gốc của một bài (`root_id` NULL) hay trả lời của một gốc, chỉ dòng có mặt, theo id.
    plan.create_index(
        Index::new("engage_comment_show_idx")
            .on("engage_comment", ["tenant_id", "entry_id", "root_id", "listed", "id"]),
    );
    // Quản trị: danh sách, hàng chờ theo trạng thái, theo nút, theo tài khoản, theo bài.
    plan.create_index(
        Index::new("engage_comment_list_idx").on("engage_comment", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_status_idx").on("engage_comment", ["tenant_id", "status", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_org_idx").on("engage_comment", ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_author_idx")
            .on("engage_comment", ["tenant_id", "author_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_entry_idx")
            .on("engage_comment", ["tenant_id", "entry_id", "id"]),
    );
    // Trả lời của một gốc, mọi trạng thái (gốc có được xoá hẳn không).
    plan.create_index(
        Index::new("engage_comment_root_idx").on("engage_comment", ["tenant_id", "root_id", "id"]),
    );
    // Job dọn quét cả database theo hạn.
    plan.create_index(
        Index::new("engage_comment_purge_sweep_idx").on("engage_comment", ["purge_at"]),
    );
}

fn accounts(plan: &mut Plan) {
    plan.create_table(
        Table::new("engage_comment_account")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("user_id"))
            // Chủ tài khoản tự xác thực một số di động Việt Nam (không giữ số).
            .column(schema::boolean("phone_verified").default(false))
            // Giờ của event số điện thoại mới nhất đã áp dụng: event tới sai thứ tự thì bỏ.
            .column(schema::timestamp_with_time_zone_null("phone_changed_at"))
            .column(schema::string_len_null("display_name", 80))
            // Tên của bình luận gần nhất được người duyệt cho hiện; trùng tên hiện tại thì khỏi chờ duyệt.
            .column(schema::string_len_null("approved_name", 80))
            // Tài khoản đã bị xoá: dòng rỗng giữ ít ngày để event số điện thoại tới trễ không dựng lại cờ, rồi job xoá.
            .column(schema::timestamp_with_time_zone_null("forgotten_at"))
            .column(schema::timestamp_with_time_zone("created_at"))
            .column(schema::timestamp_with_time_zone("updated_at")),
    );
    plan.create_index(
        Index::unique("engage_comment_account_user_unique")
            .on("engage_comment_account", ["tenant_id", "user_id"]),
    );
    plan.create_index(
        Index::new("engage_comment_account_forgotten_sweep_idx")
            .on("engage_comment_account", ["forgotten_at"]),
    );
}

fn reports(plan: &mut Plan) {
    plan.create_table(
        Table::new("engage_comment_report")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid("entry_id"))
            .column(schema::uuid("comment_id"))
            // `user` (ai cũng báo được), `authority` (cơ quan yêu cầu), `self_found` (tự phát hiện).
            .column(schema::string_len("source", 16))
            .column(schema::boolean("urgent").default(false))
            .column(schema::string_len("reason", 16))
            .column(schema::string_len_null("note", 1000))
            // Số văn bản / mã yêu cầu của cơ quan.
            .column(schema::string_len_null("reference", 200))
            .column(schema::uuid_null("reporter_id"))
            // HMAC của người báo (tài khoản hay khối mạng) để mỗi người tính một lần; xoá khi xử lý xong.
            .column(schema::string_len_null("reporter_key", 64))
            // HMAC của mạng người báo (IPv6 gom /48): tự ẩn cần đủ số MẠNG khác nhau; xoá khi xử lý xong.
            .column(schema::string_len_null("network_key", 64))
            // `open`, `upheld`, `dismissed`.
            .column(schema::string_len("status", 16))
            .column(schema::timestamp_with_time_zone("received_at"))
            // Hạn luật đặt (`comments/law.rs`).
            .column(schema::timestamp_with_time_zone("due_at"))
            .column(schema::timestamp_with_time_zone_null("resolved_at"))
            .column(schema::uuid_null("resolved_by"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::unique("engage_comment_report_reporter_unique")
            .on("engage_comment_report", ["tenant_id", "comment_id", "reporter_key"]),
    );
    // Hàng việc: theo hạn trong một trạng thái.
    plan.create_index(
        Index::new("engage_comment_report_queue_idx")
            .on("engage_comment_report", ["tenant_id", "status", "due_at", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_report_org_idx")
            .on("engage_comment_report", ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_report_entry_idx")
            .on("engage_comment_report", ["tenant_id", "entry_id"]),
    );
    plan.create_index(
        Index::new("engage_comment_report_by_idx")
            .on("engage_comment_report", ["tenant_id", "reporter_id"]),
    );
    plan.create_index(
        Index::new("engage_comment_report_resolved_sweep_idx")
            .on("engage_comment_report", ["resolved_at"]),
    );
}

fn actions(plan: &mut Plan) {
    plan.create_table(
        Table::new("engage_comment_action")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            .column(schema::uuid("org_id"))
            .column(schema::uuid_null("entry_id"))
            .column(schema::uuid_null("comment_id"))
            // Tài khoản bị tác động (người viết, người bị chặn).
            .column(schema::uuid_null("user_id"))
            // Ai làm; NULL: hệ thống (tự ẩn khi đủ báo cáo).
            .column(schema::uuid_null("actor_id"))
            .column(schema::string_len("actor_kind", 16))
            .column(schema::string_len("action", 24))
            .column(schema::string_len_null("from_status", 16))
            .column(schema::string_len_null("to_status", 16))
            .column(schema::string_len_null("reason", 1000))
            .column(schema::string_len_null("basis", 500))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::new("engage_comment_action_list_idx")
            .on("engage_comment_action", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_action_org_idx")
            .on("engage_comment_action", ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_action_comment_idx")
            .on("engage_comment_action", ["tenant_id", "comment_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_action_user_idx")
            .on("engage_comment_action", ["tenant_id", "user_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_action_entry_idx")
            .on("engage_comment_action", ["tenant_id", "entry_id"]),
    );
    plan.create_index(
        Index::new("engage_comment_action_created_sweep_idx")
            .on("engage_comment_action", ["created_at"]),
    );
}

fn blocks(plan: &mut Plan) {
    plan.create_table(
        Table::new("engage_comment_block")
            .column(schema::pk_uuid("id"))
            .column(schema::uuid("tenant_id"))
            // Chặn có hiệu lực ở nút này và mọi nút dưới.
            .column(schema::uuid("org_id"))
            .column(schema::uuid("user_id"))
            .column(schema::timestamp_with_time_zone("starts_at"))
            // Hết hạn chặn (không gồm mốc này); NULL: vô thời hạn.
            .column(schema::timestamp_with_time_zone_null("until"))
            .column(schema::string_len("reason", 1000))
            // Chặn theo yêu cầu của cơ quan có thẩm quyền.
            .column(schema::boolean("by_authority").default(false))
            .column(schema::uuid_null("created_by"))
            .column(schema::timestamp_with_time_zone_null("lifted_at"))
            .column(schema::uuid_null("lifted_by"))
            .column(schema::string_len_null("lift_reason", 1000))
            // Hết hiệu lực từ lúc nào (hết hạn hay bỏ chặn): job xoá sau hạn giữ nhật ký. NULL: vô thời hạn, chưa bỏ.
            .column(schema::timestamp_with_time_zone_null("ended_at"))
            .column(schema::timestamp_with_time_zone("created_at")),
    );
    plan.create_index(
        Index::new("engage_comment_block_user_idx")
            .on("engage_comment_block", ["tenant_id", "user_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_block_list_idx").on("engage_comment_block", ["tenant_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_block_org_idx")
            .on("engage_comment_block", ["tenant_id", "org_id", "id"]),
    );
    plan.create_index(
        Index::new("engage_comment_block_ended_sweep_idx").on("engage_comment_block", ["ended_at"]),
    );
}
