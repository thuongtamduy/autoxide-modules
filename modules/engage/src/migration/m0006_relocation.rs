//! Để tách một nhánh thành khách riêng và gộp hai khách mà không mất gì:
//!
//! - `engage_newsletter_home`: các khách mà dữ liệu bản tin của một khách từng ở. Email chỉ còn lại dạng HMAC bằng khoá CỦA KHÁCH
//!   ghi ra nó; dữ liệu sang khách khác mà không nhớ khách cũ thì danh sách không gửi hết khớp (`newsletter/homes.rs`).
//! - Lời từ chối mọi bản tin ghi ở một nhánh có thêm một dòng ở nút gốc: nhánh tách đi thì khách còn lại vẫn nhớ.
//! - Dòng tài khoản bình luận có khoá (khách, tài khoản) thay vì ID riêng: người có mặt ở cả hai khách thì lượt gộp thấy đó là cùng
//!   một dòng và giữ dòng của khách nhận, thay vì vướng trùng. ID của tài khoản không làm khoá một mình được: hai khách trong cùng
//!   database có thể cùng giữ dòng của một người.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const HOME: &str = "engage_newsletter_home";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_relocation"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new(HOME)
                .column(schema::uuid("tenant_id"))
                // ID của khách mà dữ liệu từng ở (kể cả chính khách này).
                .column(schema::uuid("home_id"))
                .primary_key(["tenant_id", "home_id"]),
        );
        // Khách đã có dữ liệu bản tin: HMAC đang lưu là của chính khách đó.
        plan.sql(
            "INSERT INTO engage_newsletter_home (tenant_id, home_id) \
             SELECT known.tenant_id, known.tenant_id FROM (\
             SELECT tenant_id FROM engage_newsletter_subscriber \
             UNION SELECT tenant_id FROM engage_newsletter_consent \
             UNION SELECT tenant_id FROM engage_newsletter_blocked \
             UNION SELECT tenant_id FROM engage_newsletter_delivery) AS known",
        );
        rebuild_accounts(plan, true);
        for (backend, new_id) in [
            (DatabaseBackend::Sqlite, "randomblob(16)"),
            (DatabaseBackend::Postgres, "gen_random_uuid()"),
        ] {
            plan.sql_for(backend, remember_refusals_at_root(new_id));
        }
    }

    fn down(&self, plan: &mut Plan) {
        rebuild_accounts(plan, false);
        plan.drop_table(HOME);
    }
}

const ACCOUNT: &str = "engage_comment_account";
const NEW_ACCOUNT: &str = "engage_comment_account_new";
const ACCOUNT_COLUMNS: &str = "id, tenant_id, user_id, phone_verified, phone_changed_at, display_name, approved_name, \
     forgotten_at, created_at, updated_at";

/// Dựng lại `engage_comment_account` với khoá chính (khách, tài khoản) hay, khi lùi, `id` như `m0004`. SQLite không đổi được khoá
/// chính của bảng có sẵn; bảng nhỏ (mỗi người bình luận một dòng) nên làm như nhau trên cả hai database.
fn rebuild_accounts(plan: &mut Plan, keyed_by_user: bool) {
    let id = if keyed_by_user { schema::uuid("id") } else { schema::pk_uuid("id") };
    let table = Table::new(NEW_ACCOUNT)
        .column(id)
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("user_id"))
        .column(schema::boolean("phone_verified").default(false))
        .column(schema::timestamp_with_time_zone_null("phone_changed_at"))
        .column(schema::string_len_null("display_name", 80))
        .column(schema::string_len_null("approved_name", 80))
        .column(schema::timestamp_with_time_zone_null("forgotten_at"))
        .column(schema::timestamp_with_time_zone("created_at"))
        .column(schema::timestamp_with_time_zone("updated_at"));
    plan.create_table(if keyed_by_user {
        table.primary_key(["tenant_id", "user_id"])
    } else {
        table
    });
    plan.sql(format!(
        "INSERT INTO {NEW_ACCOUNT} ({ACCOUNT_COLUMNS}) SELECT {ACCOUNT_COLUMNS} FROM {ACCOUNT}"
    ));
    plan.drop_table(ACCOUNT);
    plan.rename_table(NEW_ACCOUNT, ACCOUNT);
    // PostgreSQL giữ tên cũ của index khoá chính khi đổi tên bảng; SQLite không đặt tên cho nó.
    plan.sql_for(
        DatabaseBackend::Postgres,
        format!("ALTER INDEX {NEW_ACCOUNT}_pkey RENAME TO {ACCOUNT}_pkey"),
    );
    if !keyed_by_user {
        plan.create_index(
            Index::unique("engage_comment_account_user_unique")
                .on(ACCOUNT, ["tenant_id", "user_id"]),
        );
    }
    plan.create_index(
        Index::new("engage_comment_account_forgotten_sweep_idx").on(ACCOUNT, ["forgotten_at"]),
    );
}

/// Lời từ chối mọi bản tin đã ghi ở một nhánh: thêm một dòng chỉ có HMAC ở nút gốc, như bản này ghi từ nay (`newsletter/leave.rs`).
/// Mỗi database một hàm sinh ID ngẫu nhiên (`new_id`), phần còn lại như nhau.
fn remember_refusals_at_root(new_id: &str) -> String {
    format!(
        "INSERT INTO engage_newsletter_blocked (id, tenant_id, org_id, email_hash, reason, created_at) \
         SELECT {new_id}, known.tenant_id, known.tenant_id, known.email_hash, 'refused_all', known.since FROM (\
         SELECT tenant_id, email_hash, MIN(created_at) AS since FROM engage_newsletter_blocked \
         WHERE reason = 'refused_all' GROUP BY tenant_id, email_hash \
         HAVING SUM(CASE WHEN org_id = tenant_id THEN 1 ELSE 0 END) = 0) AS known"
    )
}
