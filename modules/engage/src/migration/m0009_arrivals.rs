//! Dữ liệu tự nói về mình, để đúng cả khi nó đổi khách (`relocation.rs`) mà dòng ở bảng khác không đi cùng:
//!
//! - `engage_comment.author_forgotten_at`: tài khoản của người viết đã bị xoá. Trước đây suy ra từ `engage_comment_account`, mà bảng đó ở
//!   lại khách cũ khi tách.
//! - `engage_comment.withdrawn_at`: chính người viết đã xoá bình luận; còn nguyên qua mọi quyết định sau đó của người duyệt.
//! - `engage_newsletter_subscription.notice_tenant_id`, `.notice_purpose`: thông báo quyền riêng tư `notice_version` là của khách nào, cho mục đích
//!   nào. Dòng cũ không ghi mục đích nên để trống cả hai: đăng ký đang chờ xác nhận thì phải đăng ký lại, đăng ký đã xác nhận không đổi gì.
//! - `engage_newsletter_campaign.run_tenant_id`: khách đã xếp lượt gửi hiện tại; lượt đó không theo đợt sang khách khác.
//!
//! Điền cho dòng có sẵn: chỉ khi có bằng chứng, không suy từ riêng việc thiếu dòng. Bình luận của người đã xoá tài khoản mà không còn bằng chứng nào thì
//! lượt rà mỗi đêm của module `privacy` tìm ra, vì từ nay `privacy.rs` nêu mọi bình luận chưa có dấu.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const COMMENT: &str = "engage_comment";
const SUBSCRIPTION: &str = "engage_newsletter_subscription";
const CAMPAIGN: &str = "engage_newsletter_campaign";

/// Khách này từng nhận dữ liệu của khách khác: không biết dòng nào là của ai, để trống.
const ONLY_HOME: &str = "NOT EXISTS (SELECT 1 FROM engage_newsletter_home h \
     WHERE h.tenant_id = {table}.tenant_id AND h.home_id <> {table}.tenant_id)";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_arrivals"
    }

    fn up(&self, plan: &mut Plan) {
        for column in ["author_forgotten_at", "withdrawn_at"] {
            let column = schema::timestamp_with_time_zone_null(column);
            plan.alter_table(Alter::table(COMMENT).add_column(column));
        }
        for (table, column) in [(SUBSCRIPTION, "notice_tenant_id"), (CAMPAIGN, "run_tenant_id")] {
            plan.alter_table(Alter::table(table).add_column(schema::uuid_null(column)));
        }

        plan.alter_table(
            Alter::table(SUBSCRIPTION).add_column(schema::string_len_null("notice_purpose", 100)),
        );

        // Chỉ bản đã gỡ hay đã xoá: bản còn hiện của người đã xoá tài khoản là việc xoá đang dở, có dấu thì không ai gỡ nó nữa.
        plan.sql(
            "UPDATE engage_comment SET author_forgotten_at = (\
             SELECT a.forgotten_at FROM engage_comment_account a \
             WHERE a.tenant_id = engage_comment.tenant_id AND a.user_id = engage_comment.author_id) \
             WHERE status IN ('removed', 'deleted') AND author_id IS NOT NULL",
        );
        // Dấu ở sổ tài khoản chỉ giữ 30 ngày. Nhật ký thì còn: máy (không phải người viết) xoá bình luận khi tài khoản bị xoá.
        plan.sql(
            "UPDATE engage_comment SET author_forgotten_at = (\
             SELECT MIN(l.created_at) FROM engage_comment_action l \
             WHERE l.tenant_id = engage_comment.tenant_id AND l.user_id = engage_comment.author_id \
             AND l.action = 'deleted_by_author' AND l.actor_kind = 'system') \
             WHERE status IN ('removed', 'deleted') AND author_id IS NOT NULL \
             AND author_forgotten_at IS NULL AND NOT EXISTS (\
             SELECT 1 FROM engage_comment_account a \
             WHERE a.tenant_id = engage_comment.tenant_id AND a.user_id = engage_comment.author_id)",
        );
        // Cả nhật ký cũng không có khi mọi bình luận của người đó đã bị gỡ sẵn lúc họ xoá tài khoản. Bằng chứng còn lại: khách này đã có sổ tài khoản từ trước
        // khi bình luận được viết, mà ai viết ở đây cũng có dòng trong sổ. Khách vừa tách thì mọi dòng trong sổ đều mới hơn bình luận sang cùng nó.
        plan.sql(format!(
            "UPDATE {COMMENT} SET author_forgotten_at = updated_at WHERE id IN (\
             SELECT c.id FROM {COMMENT} c JOIN (\
             SELECT tenant_id, MIN(created_at) AS first FROM engage_comment_account GROUP BY tenant_id) s \
             ON s.tenant_id = c.tenant_id \
             WHERE c.status = 'removed' AND c.author_id IS NOT NULL AND c.author_forgotten_at IS NULL \
             AND c.created_at > s.first AND NOT EXISTS (\
             SELECT 1 FROM engage_comment_account a \
             WHERE a.tenant_id = c.tenant_id AND a.user_id = c.author_id) AND {})",
            ONLY_HOME.replace("{table}", "c")
        ));
        plan.sql(
            "UPDATE engage_comment SET withdrawn_at = updated_at \
             WHERE status = 'deleted' AND author_id IS NOT NULL",
        );
        plan.sql(
            "UPDATE engage_comment SET withdrawn_at = (\
             SELECT MIN(l.created_at) FROM engage_comment_action l \
             WHERE l.tenant_id = engage_comment.tenant_id AND l.comment_id = engage_comment.id \
             AND l.action = 'deleted_by_author') WHERE status = 'removed'",
        );
        plan.sql(format!(
            "UPDATE {CAMPAIGN} SET run_tenant_id = tenant_id \
             WHERE status IN ('scheduled', 'sending') AND {}",
            ONLY_HOME.replace("{table}", CAMPAIGN)
        ));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(CAMPAIGN).drop_column("run_tenant_id"));
        for column in ["notice_purpose", "notice_tenant_id"] {
            plan.alter_table(Alter::table(SUBSCRIPTION).drop_column(column));
        }
        for column in ["withdrawn_at", "author_forgotten_at"] {
            plan.alter_table(Alter::table(COMMENT).drop_column(column));
        }
    }
}
