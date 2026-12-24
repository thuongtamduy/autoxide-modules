//! Để lệnh chặn đặt ở nút TRÊN một nhánh được chép sang khách mới khi nhánh đó tách ra (`relocation.rs`, core 0.5.0):
//!
//! - Khoá chính (khách, id) thay cho `id` ở `engage_comment_block` và `engage_newsletter_blocked`: bản chép giữ nguyên `id`, và hai
//!   nhánh tách vào cùng một database thì hai khách mới cùng giữ một `id`.
//! - `engage_newsletter_blocked.set_at_org_id`: nút lúc ghi dòng, không đổi khi dòng được chép. Khoá duy nhất tính theo nó: lời từ
//!   chối mọi bản tin có một dòng ở nhánh và một dòng ở gốc (`newsletter/leave.rs`), mà bản chép của dòng ở gốc nằm đúng ở nút của
//!   nhánh — tính theo `org_id` thì hai dòng trùng nhau và mọi lượt tách nhánh có người từ chối đều bị chặn.
//!
//! PostgreSQL đổi tại chỗ; SQLite không đổi được khoá chính của bảng có sẵn nên dựng lại bảng. Index `(tenant_id, id)` cũ trùng khoá
//! mới nên bỏ. Lùi thì bản chép trùng dòng của chính nhánh bị bỏ (cùng địa chỉ, cùng lý do, cùng nút: không mất lệnh chặn nào); hai khách
//! trong database đang cùng giữ một `id` thì báo lỗi, vì khoá cũ không chứa được cả hai dòng.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const BLOCKED: &str = "engage_newsletter_blocked";
const BLOCK: &str = "engage_comment_block";
const UNIQUE: &str = "engage_newsletter_blocked_unique";
/// Index `(tenant_id, id)` mà khoá mới thay.
const LISTS: [(&str, &str); 2] = [
    (BLOCKED, "engage_newsletter_blocked_tenant_list_idx"),
    (BLOCK, "engage_comment_block_list_idx"),
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_shared_keys"
    }

    fn up(&self, plan: &mut Plan) {
        if plan.backend() == DatabaseBackend::Postgres {
            for (table, list) in LISTS {
                postgres_key(plan, table, "tenant_id, id");
                plan.drop_index(list, table);
            }
            // Thêm cột rỗng được, điền, rồi mới bắt buộc: không để lại giá trị mặc định vô nghĩa trên cột.
            plan.sql(format!("ALTER TABLE {BLOCKED} ADD COLUMN set_at_org_id uuid"));
            plan.sql(format!("UPDATE {BLOCKED} SET set_at_org_id = org_id"));
            plan.sql(format!("ALTER TABLE {BLOCKED} ALTER COLUMN set_at_org_id SET NOT NULL"));
            plan.drop_index(UNIQUE, BLOCKED);
            plan.create_index(unique("set_at_org_id"));
        } else {
            rebuild_blocked(plan, true);
            rebuild_block(plan, true);
        }
    }

    fn down(&self, plan: &mut Plan) {
        plan.sql(format!(
            "DELETE FROM {BLOCKED} WHERE set_at_org_id <> org_id AND EXISTS (\
             SELECT 1 FROM {BLOCKED} AS own WHERE own.tenant_id = {BLOCKED}.tenant_id \
             AND own.org_id = {BLOCKED}.org_id AND own.email_hash = {BLOCKED}.email_hash \
             AND own.reason = {BLOCKED}.reason AND own.id <> {BLOCKED}.id \
             AND (own.set_at_org_id = own.org_id OR own.id < {BLOCKED}.id))"
        ));
        if plan.backend() == DatabaseBackend::Postgres {
            plan.drop_index(UNIQUE, BLOCKED);
            plan.alter_table(Alter::table(BLOCKED).drop_column("set_at_org_id"));
            plan.create_index(unique("org_id"));
            for (table, list) in LISTS {
                postgres_key(plan, table, "id");
                plan.create_index(Index::new(list).on(table, ["tenant_id", "id"]));
            }
        } else {
            rebuild_blocked(plan, false);
            rebuild_block(plan, false);
        }
    }
}

/// Một câu `ALTER` giữ khoá cả bảng từ đầu: không có lúc nâng khoá giữa chừng để kẹt với một transaction đang ghi.
fn postgres_key(plan: &mut Plan, table: &str, columns: &str) {
    plan.sql(format!(
        "ALTER TABLE {table} DROP CONSTRAINT {table}_pkey, \
         ADD CONSTRAINT {table}_pkey PRIMARY KEY ({columns})"
    ));
}

fn unique(unit: &str) -> Index {
    Index::unique(UNIQUE).on(BLOCKED, ["tenant_id", unit, "email_hash", "reason"])
}

/// SQLite: dựng `table` lại với `columns`; `shared`: khoá (khách, id). `copied` là các cột chép sang, `from` là giá trị của chúng.
fn rebuild(
    plan: &mut Plan,
    table: &str,
    columns: Vec<schema::Column>,
    shared: bool,
    (copied, from): (&str, &str),
) {
    let new = format!("{table}_rekeyed");
    let id = if shared { schema::uuid("id") } else { schema::pk_uuid("id") };
    let mut rebuilt = Table::new(&new).column(id).column(schema::uuid("tenant_id"));
    for column in columns {
        rebuilt = rebuilt.column(column);
    }
    plan.create_table(if shared { rebuilt.primary_key(["tenant_id", "id"]) } else { rebuilt });
    plan.sql(format!(
        "INSERT INTO {new} (id, tenant_id, {copied}) SELECT id, tenant_id, {from} FROM {table}"
    ));
    plan.drop_table(table);
    plan.rename_table(&new, table);
    if !shared {
        for (_, list) in LISTS.iter().filter(|(of, _)| *of == table) {
            plan.create_index(Index::new(*list).on(table, ["tenant_id", "id"]));
        }
    }
}

fn rebuild_blocked(plan: &mut Plan, shared: bool) {
    let mut columns = vec![
        schema::uuid("org_id"),
        schema::string_len_null("email", 320),
        schema::string_len("email_hash", 64),
        schema::string_len("reason", 32),
        schema::string_len_null("note", 500),
        schema::uuid_null("created_by"),
        schema::timestamp_with_time_zone("created_at"),
    ];
    let same = "org_id, email, email_hash, reason, note, created_by, created_at";
    if shared {
        columns.push(schema::uuid("set_at_org_id"));
        let (copied, from) = (format!("{same}, set_at_org_id"), format!("{same}, org_id"));
        rebuild(plan, BLOCKED, columns, shared, (&copied, &from));
    } else {
        rebuild(plan, BLOCKED, columns, shared, (same, same));
    }
    plan.create_index(unique(if shared { "set_at_org_id" } else { "org_id" }));
    for (name, columns) in [
        ("engage_newsletter_blocked_address_idx", &["tenant_id", "email_hash"][..]),
        ("engage_newsletter_blocked_email_idx", &["tenant_id", "email"]),
        ("engage_newsletter_blocked_org_idx", &["tenant_id", "org_id", "id"]),
        ("engage_newsletter_blocked_author_idx", &["tenant_id", "created_by"]),
    ] {
        plan.create_index(Index::new(name).on(BLOCKED, columns.iter().copied()));
    }
}

fn rebuild_block(plan: &mut Plan, shared: bool) {
    let columns = vec![
        schema::uuid("org_id"),
        schema::uuid("user_id"),
        schema::timestamp_with_time_zone("starts_at"),
        schema::timestamp_with_time_zone_null("until"),
        schema::string_len("reason", 1000),
        schema::boolean("by_authority").default(false),
        schema::uuid_null("created_by"),
        schema::timestamp_with_time_zone_null("lifted_at"),
        schema::uuid_null("lifted_by"),
        schema::string_len_null("lift_reason", 1000),
        schema::timestamp_with_time_zone_null("ended_at"),
        schema::timestamp_with_time_zone("created_at"),
    ];
    let same = "org_id, user_id, starts_at, until, reason, by_authority, created_by, lifted_at, lifted_by, \
         lift_reason, ended_at, created_at";
    rebuild(plan, BLOCK, columns, shared, (same, same));
    for (name, columns) in [
        ("engage_comment_block_user_idx", &["tenant_id", "user_id", "id"][..]),
        ("engage_comment_block_org_idx", &["tenant_id", "org_id", "id"]),
        ("engage_comment_block_ended_sweep_idx", &["ended_at"]),
    ] {
        plan.create_index(Index::new(name).on(BLOCK, columns.iter().copied()));
    }
}
