//! Mỗi khách đứng riêng: bỏ các cột chỉ để dữ liệu đi được từ khách này sang khách khác.
//!
//! Bản trước cho dữ liệu đổi khách, nên vài dòng còn mang dấu của khách cũ mà việc xử lý chưa chạy xong. Bỏ dấu đi thì chúng trông như dòng bình thường,
//! nên ở đây chốt chúng về phía an toàn trước:
//!
//! - Đợt bản tin đã hẹn hay đang gửi mà lượt gửi do khách khác xếp: dừng, chờ người xem rồi gửi lại. Người nhận đã đồng ý với người gửi cũ.
//! - Đăng ký đọc thông báo quyền riêng tư của khách khác: phiên bản về 0, không bao giờ khớp với thông báo của khách này; đăng ký còn trong hàng chờ thì
//!   xoá, người đó đăng ký lại.
//! - Dòng không gửi chép từ khách khác: vẫn chặn, chỉ còn HMAC. Trùng dòng của chính nút đó (cùng địa chỉ, cùng lý do) thì bỏ, không mất lệnh chặn nào.
//! - Lệnh chặn bình luận vô thời hạn của người còn tài khoản: bỏ ngày kết thúc (của tài khoản cùng ID ở khách kia), nếu không job dọn sẽ xoá lệnh.
//!
//! `engage_newsletter_home` ở lại: khoá đã băm các địa chỉ từ chối mang từ khách khác sang (`newsletter/address.rs`).

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const BLOCKED: &str = "engage_newsletter_blocked";
const UNIQUE: &str = "engage_newsletter_blocked_unique";
const SUBSCRIPTION: &str = "engage_newsletter_subscription";
const CAMPAIGN: &str = "engage_newsletter_campaign";

/// Lý do ghi trên đợt bị dừng (`error_code`). Bản trước cũng ghi mã này; giao diện dịch nó bằng `locales/`.
const STOPPED_CODE: &str = "engage.newsletter_tenant_changed";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0010_tenants_stand_alone"
    }

    fn up(&self, plan: &mut Plan) {
        settle_campaigns(plan);
        settle_notices(plan);
        settle_blocks(plan);

        // migration-safety: bản này đòi dừng mọi máy chủ cũ trước khi nâng cấp, nên không bản cũ nào còn đọc các cột.
        plan.alter_table(Alter::table(CAMPAIGN).drop_column("run_tenant_id"));
        // migration-safety: như trên.
        plan.alter_table(Alter::table(SUBSCRIPTION).drop_column("notice_tenant_id"));
        plan.drop_index(UNIQUE, BLOCKED);
        // migration-safety: như trên.
        plan.alter_table(Alter::table(BLOCKED).drop_column("set_at_org_id"));
        plan.create_index(unique("org_id"));
    }

    // Dữ liệu lúc này đều là của chính khách đang giữ: điền các cột như bản trước ghi cho dữ liệu của mình.
    fn down(&self, plan: &mut Plan) {
        plan.drop_index(UNIQUE, BLOCKED);
        plan.alter_table(Alter::table(BLOCKED).add_column(schema::uuid_null("set_at_org_id")));
        plan.sql(format!("UPDATE {BLOCKED} SET set_at_org_id = org_id"));
        plan.rebuild_table(Rebuild::to(blocked()));
        plan.create_index(unique("set_at_org_id"));

        for (table, column) in [(SUBSCRIPTION, "notice_tenant_id"), (CAMPAIGN, "run_tenant_id")] {
            plan.alter_table(Alter::table(table).add_column(schema::uuid_null(column)));
        }
        plan.sql(format!(
            "UPDATE {SUBSCRIPTION} SET notice_tenant_id = tenant_id WHERE notice_purpose IS NOT NULL"
        ));
        // Bản trước có `notice_purpose` đứng sau cột vừa dựng lại: chép sang một cột mới ở cuối để thứ tự cột y như cũ.
        let kept = "notice_purpose_kept";
        let column = schema::string_len_null(kept, 100);
        plan.alter_table(Alter::table(SUBSCRIPTION).add_column(column));
        plan.sql(format!("UPDATE {SUBSCRIPTION} SET {kept} = notice_purpose"));
        plan.alter_table(Alter::table(SUBSCRIPTION).drop_column("notice_purpose"));
        plan.alter_table(Alter::table(SUBSCRIPTION).rename_column(kept, "notice_purpose"));
        plan.sql(format!("UPDATE {CAMPAIGN} SET run_tenant_id = tenant_id WHERE run > 0"));
    }
}

/// Không job nào chạy các lượt này nữa; để nguyên thì đợt nằm "đang gửi" mãi. Đợt đã hẹn thì hẹn lại, đợt đang gửi thì tiếp tục: đúng lệnh mỗi
/// trạng thái nhận.
fn settle_campaigns(plan: &mut Plan) {
    plan.sql(format!(
        "UPDATE {CAMPAIGN} SET status = CASE status WHEN 'scheduled' THEN 'failed' ELSE 'paused' END, \
         error_code = '{STOPPED_CODE}', requested_by = NULL \
         WHERE status IN ('scheduled', 'sending') \
         AND (run_tenant_id IS NULL OR run_tenant_id <> tenant_id)"
    ));
}

fn settle_notices(plan: &mut Plan) {
    plan.sql(format!(
        "UPDATE {SUBSCRIPTION} SET notice_version = 0 WHERE notice_version IS NOT NULL \
         AND notice_tenant_id IS NOT NULL AND notice_tenant_id <> tenant_id"
    ));
    // Hàng chờ ghi thông báo đã đọc trong JSON; mọi danh sách của một dòng chung một thông báo.
    for (backend, own) in [
        (DatabaseBackend::Sqlite, "lower(hex(tenant_id))"),
        (DatabaseBackend::Postgres, "replace(CAST(tenant_id AS text), '-', '')"),
    ] {
        plan.sql_for(
            backend,
            format!(
                "DELETE FROM engage_newsletter_request WHERE lists LIKE '%\"tenant_id\":\"%' \
                 AND replace(lists, '-', '') NOT LIKE '%\"tenant_id\":\"' || {own} || '\"%'"
            ),
        );
    }
}

fn settle_blocks(plan: &mut Plan) {
    plan.sql(format!(
        "UPDATE {BLOCKED} SET email = NULL, note = NULL, created_by = NULL \
         WHERE set_at_org_id <> org_id"
    ));
    plan.sql(format!(
        "DELETE FROM {BLOCKED} WHERE set_at_org_id <> org_id AND EXISTS (\
         SELECT 1 FROM {BLOCKED} AS own WHERE own.tenant_id = {BLOCKED}.tenant_id \
         AND own.org_id = {BLOCKED}.org_id AND own.email_hash = {BLOCKED}.email_hash \
         AND own.reason = {BLOCKED}.reason AND own.id <> {BLOCKED}.id \
         AND (own.set_at_org_id = own.org_id OR own.id < {BLOCKED}.id))"
    ));
    plan.sql(
        "UPDATE engage_comment_block SET ended_at = NULL \
         WHERE ended_at IS NOT NULL AND until IS NULL AND lifted_at IS NULL AND EXISTS (\
         SELECT 1 FROM engage_comment_account a WHERE a.tenant_id = engage_comment_block.tenant_id \
         AND a.user_id = engage_comment_block.user_id AND a.forgotten_at IS NULL)",
    );
}

fn unique(unit: &str) -> Index {
    Index::unique(UNIQUE).on(BLOCKED, ["tenant_id", unit, "email_hash", "reason"])
}

/// `engage_newsletter_blocked` của bản trước.
fn blocked() -> Table {
    Table::new(BLOCKED)
        .column(schema::uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::string_len_null("email", 320))
        .column(schema::string_len("email_hash", 64))
        .column(schema::string_len("reason", 32))
        .column(schema::string_len_null("note", 500))
        .column(schema::uuid_null("created_by"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::uuid("set_at_org_id"))
        .primary_key(["tenant_id", "id"])
}
