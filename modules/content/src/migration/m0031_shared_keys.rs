//! Khoá chính (khách, id) cho chuyên mục / thẻ (kèm chữ và SEO) và hồ sơ tác giả, thay cho `id`.
//!
//! Từ core 0.5.0, tách một nhánh thành khách riêng thì chuyên mục và tác giả ở nút trên mà bài của nhánh dùng được CHÉP sang khách
//! mới, giữ nguyên `id` (`relocation.rs`). Hai nhánh dùng chung một chuyên mục mà tách vào cùng một database thì hai khách mới cùng
//! giữ một `id`: khoá chính chỉ có `id` không nhận dòng thứ hai, và lượt tách sau bị chặn.
//!
//! PostgreSQL đổi khoá chính tại chỗ. SQLite không đổi được khoá chính của bảng có sẵn nên dựng lại bảng; bảng con (chữ, SEO) phải
//! được tạo SAU `content_term` vì core đọc thứ tự tạo bảng để biết cha con. Index `(tenant_id, id)` cũ trùng khoá mới nên bỏ.
//!
//! Lùi khi hai khách trong database đang cùng giữ một `id` thì báo lỗi: khoá cũ không chứa được cả hai dòng.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const NIL: &str = "00000000-0000-0000-0000-000000000000";

/// Một bảng đổi khoá: cột (trừ `id`, `tenant_id` luôn đứng đầu) và index của nó.
struct Rekeyed {
    table: &'static str,
    columns: fn() -> Vec<schema::Column>,
    names: &'static str,
    indexes: fn() -> Vec<Index>,
    /// Index `(tenant_id, id)` mà khoá mới thay.
    list: Option<&'static str>,
}

const TABLES: [Rekeyed; 4] = [
    Rekeyed {
        table: "content_term",
        columns: || {
            vec![
                schema::string_len("kind", 16),
                schema::uuid_null("parent_id"),
                schema::timestamp_with_time_zone("created_at"),
                schema::timestamp_with_time_zone("updated_at"),
                schema::uuid("org_id").default(NIL),
            ]
        },
        names: "kind, parent_id, created_at, updated_at, org_id",
        indexes: || {
            let on = "content_term";
            vec![
                Index::new("content_term_kind_idx").on(on, ["tenant_id", "kind", "id"]),
                Index::new("content_term_parent_idx").on(on, ["tenant_id", "parent_id", "id"]),
                Index::new("content_term_org_idx").on(on, ["tenant_id", "org_id", "id"]),
                Index::new("content_term_root_idx")
                    .on(on, ["tenant_id", "kind", "id"])
                    .filter("\"parent_id\" IS NULL"),
            ]
        },
        list: Some("content_term_list_idx"),
    },
    Rekeyed {
        table: "content_term_text",
        columns: || {
            vec![
                schema::uuid("term_id"),
                schema::string_len("kind", 16),
                schema::string_len("locale", 16),
                schema::string_len("name", 200),
                schema::string_len("slug", 200),
                schema::string_len("description", 2000),
                schema::string_len("ai_label", 16).default("none"),
            ]
        },
        names: "term_id, kind, locale, name, slug, description, ai_label",
        indexes: || {
            let on = "content_term_text";
            vec![
                Index::unique("content_term_text_slug_unique")
                    .on(on, ["tenant_id", "kind", "locale", "slug"]),
                Index::unique("content_term_text_locale_unique")
                    .on(on, ["tenant_id", "term_id", "locale"]),
            ]
        },
        list: None,
    },
    Rekeyed {
        table: "content_term_seo",
        columns: || {
            vec![
                schema::uuid("term_id"),
                schema::string_len("locale", 16),
                schema::string_len("meta_title", 300),
                schema::string_len("meta_description", 1000),
                schema::string_len("canonical_url", 2048),
                schema::boolean("noindex").default(false),
                schema::uuid_null("og_file_id"),
                schema::timestamp_with_time_zone("updated_at"),
            ]
        },
        names: "term_id, locale, meta_title, meta_description, canonical_url, noindex, og_file_id, updated_at",
        indexes: || {
            vec![
                Index::unique("content_term_seo_locale_unique")
                    .on("content_term_seo", ["tenant_id", "term_id", "locale"]),
            ]
        },
        list: None,
    },
    Rekeyed {
        table: "content_author",
        columns: || {
            vec![
                schema::string_len("name", 200),
                schema::string_len("slug", 200),
                schema::string_len("bio", 2000),
                schema::uuid_null("photo_file_id"),
                schema::uuid_null("user_id"),
                schema::timestamp_with_time_zone("created_at"),
                schema::timestamp_with_time_zone("updated_at"),
                schema::uuid("org_id").default(NIL),
                schema::string_len("ai_label", 16).default("none"),
            ]
        },
        names: "name, slug, bio, photo_file_id, user_id, created_at, updated_at, org_id, ai_label",
        indexes: || {
            let on = "content_author";
            vec![
                Index::unique("content_author_slug_unique").on(on, ["tenant_id", "slug"]),
                Index::unique("content_author_user_unique").on(on, ["tenant_id", "user_id"]),
                Index::new("content_author_org_idx").on(on, ["tenant_id", "org_id", "id"]),
            ]
        },
        list: Some("content_author_list_idx"),
    },
];

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0031_shared_keys"
    }

    fn up(&self, plan: &mut Plan) {
        for table in &TABLES {
            table.rekey(plan, true);
        }
    }

    fn down(&self, plan: &mut Plan) {
        for table in &TABLES {
            table.rekey(plan, false);
        }
    }
}

impl Rekeyed {
    /// Khoá chính thành (khách, id) khi `shared`, hay `id` như trước.
    fn rekey(&self, plan: &mut Plan, shared: bool) {
        let table = self.table;
        let list = |plan: &mut Plan| {
            if let Some(name) = self.list {
                plan.create_index(Index::new(name).on(table, ["tenant_id", "id"]));
            }
        };
        if plan.backend() == DatabaseBackend::Postgres {
            // `ALTER` giữ khoá cả bảng ngay từ câu đầu: không có lúc nâng khoá giữa chừng để kẹt với một transaction đang ghi.
            let columns = if shared { "tenant_id, id" } else { "id" };
            plan.sql(format!(
                "ALTER TABLE {table} DROP CONSTRAINT {table}_pkey, \
                 ADD CONSTRAINT {table}_pkey PRIMARY KEY ({columns})"
            ));
            match self.list {
                Some(name) if shared => {
                    plan.drop_index(name, table);
                }
                _ if shared => {}
                _ => list(plan),
            }
            return;
        }
        let new = format!("{table}_rekeyed");
        let id = if shared { schema::uuid("id") } else { schema::pk_uuid("id") };
        let mut rebuilt = Table::new(&new).column(id).column(schema::uuid("tenant_id"));
        for column in (self.columns)() {
            rebuilt = rebuilt.column(column);
        }
        plan.create_table(if shared { rebuilt.primary_key(["tenant_id", "id"]) } else { rebuilt });
        let names = self.names;
        plan.sql(format!(
            "INSERT INTO {new} (id, tenant_id, {names}) SELECT id, tenant_id, {names} FROM {table}"
        ));
        plan.drop_table(table);
        plan.rename_table(&new, table);
        for index in (self.indexes)() {
            plan.create_index(index);
        }
        if !shared {
            list(plan);
        }
    }
}
