//! Cả module cùng lúc: tách / gộp khách nhiều vòng, lùi rồi nâng migration, số câu truy vấn, đầu vào lạ, job gặp dữ liệu hỏng.

mod edges;
mod jobs;
mod limits;
mod migrations;
mod missed;
mod orders;
mod queries;
mod roundtrip;
mod third;

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::{ALL, Tree, id, ok_as};

pub(crate) fn sqlite(app: &TestApp) -> bool {
    app.database().backend() == DatabaseBackend::Sqlite
}

pub(crate) type Dump = BTreeMap<String, BTreeSet<String>>;

/// Mọi dòng của module ở khách này, theo bảng; `without`: `bảng.cột` hay `*.cột` không so.
pub(crate) async fn dump(tenant: &TenantContext, without: &[&str]) -> Dump {
    let own = |name: &str| {
        name.starts_with("catalog_")
            && !["catalog_migrations", "catalog_events", "catalog_jobs"].contains(&name)
            && !name.contains("_fts")
            && !name.contains("_search")
            && !name.contains("_text_index")
    };
    let schema = autoxide_testkit::schema_snapshot_where(tenant.database(), own).await.unwrap();
    let sqlite = tenant.database().backend() == DatabaseBackend::Sqlite;
    let mut all = Dump::new();
    for table in schema.tables.iter().filter(|table| !table.virtual_table) {
        if !table.columns.iter().any(|one| one.name == "tenant_id") {
            continue;
        }
        let skipped = |column: &str| {
            column == "tenant_id"
                || without.iter().any(|one| {
                    *one == format!("{}.{column}", table.name) || *one == format!("*.{column}")
                })
        };
        let columns: Vec<String> =
            table.columns.iter().map(|one| one.name.clone()).filter(|one| !skipped(one)).collect();
        let rows = kit::rows(tenant, &table.name, &columns, sqlite).await;
        all.insert(table.name.clone(), rows.into_iter().collect());
    }
    all
}

/// Chỗ khác nhau, đọc được.
pub(crate) fn differences(before: &Dump, after: &Dump) -> Vec<String> {
    let mut found = Vec::new();
    let none = BTreeSet::new();
    let tables: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for table in tables {
        let (old, new) = (before.get(table).unwrap_or(&none), after.get(table).unwrap_or(&none));
        found.extend(old.difference(new).map(|row| format!("- {table}: {row}")));
        found.extend(new.difference(old).map(|row| format!("+ {table}: {row}")));
    }
    found
}

pub(crate) fn boss() -> Principal {
    let mut all: Vec<String> = ALL.map(str::to_owned).to_vec();
    all.extend(
        [
            "files.upload",
            "files.share",
            "files.share_permanent",
            "files.manage",
            "kernel.settings.manage",
        ]
        .map(str::to_owned),
    );
    Principal::new(Uuid::from_u128(crate::tests::ADA), all)
}

/// Dài hơn mọi test.
const CACHE_SECONDS: &str = "3600";

/// Khách `acme`, cây gốc → A → A1, gốc → B; hai chỗ để tách vào; có `files`.
pub(crate) async fn acme(test: &TestDatabase) -> (TestApp, Tree) {
    let app = TestApp::builder(test)
        .tenant("acme")
        .placement("spare")
        .placement("other")
        .principal_in("acme", "ada", boss())
        .publish_users()
        .module(autoxide_files::module())
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        // Khách, cài đặt và gói đã đọc nằm trong bộ nhớ đệm, mặc định 10 giây theo đồng hồ THẬT: máy tải nặng thì hết hạn giữa một lượt đo số câu.
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", CACHE_SECONDS)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant("acme").await.unwrap();
    let tree = Tree::planned(root_of(tenant.id())).plant(&app, Some("acme")).await;
    (app, tree)
}

/// Thêm nút P giữa gốc và A. Một nút đã tách rồi gộp thì không tách lại được (khách cũ của nó còn ở trạng thái `merged`), nên muốn tách gộp
/// nhiều lần cùng một đống dữ liệu thì tách lần lượt A1, A, P.
pub(crate) async fn nest(app: &TestApp, tree: &Tree) -> autoxide_kernel::tenancy::OrgId {
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    let unit = OrgId::from_uuid(Uuid::now_v7());
    let tenant = app.tenant("acme").await.unwrap();
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    OrgTree::insert(&write, tenant.id(), unit, tree.root, 8).await.unwrap();
    OrgTree::move_subtree(&write, tenant.id(), tree.a, unit, 8).await.unwrap();
    write.commit().await.unwrap();
    unit
}

/// `body` tạo ở nút `org`.
pub(crate) fn at(mut body: Value, org: autoxide_kernel::tenancy::OrgId) -> Value {
    body["org_id"] = json!(org.as_uuid());
    body
}

pub(crate) async fn settle(app: &TestApp) {
    for _ in 0..200 {
        let mut any = 0;
        any += app.deliver_events().await.unwrap();
        any += app.run_jobs().await.unwrap();
        if any == 0 {
            return;
        }
    }
    panic!("job sinh job mãi");
}

/// `GET /public<uri>` ở khách `tenant`.
pub(crate) async fn page(app: &TestApp, tenant: &str, uri: &str) -> (u16, Value) {
    let uri = format!("/api/v1/catalog/public{uri}");
    let answer = app.get(&uri).header("autoxide-tenant", tenant).send().await.unwrap();
    let status = answer.status_code().as_u16();
    let body = if uri.contains("sitemap") { json!(answer.text()) } else { answer.json() };
    (status, body)
}

pub(crate) async fn category_at(
    app: &TestApp,
    who: &str,
    name: &str,
    org: Uuid,
    parent: Option<&str>,
) -> String {
    let body = json!({"org_id": org, "parent_id": parent, "translations": [{"locale": "vi", "name": name}]});
    id(&ok_as(app, who, "POST", "/categories", Some(body)).await)
}

/// Chỗ test dùng phần thử nghiệm của core.
#[cfg(test)]
mod kit {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;
    use uuid::Uuid;

    fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("catalog", crate::migration::all())]).unwrap()
    }

    /// Lùi một bước; `false`: không còn gì để lùi.
    pub(crate) async fn down(app: &TestApp) -> bool {
        !migrator().down(app.database(), "catalog", 1).await.unwrap().is_empty()
    }

    /// Lùi tới ngay trước migration `name`.
    pub(crate) async fn down_to(app: &TestApp, name: &str) {
        let all = crate::migration::all();
        let at = all.iter().position(|one| one.name() == name).unwrap();
        let steps = u32::try_from(all.len() - at).unwrap();
        migrator().down(app.database(), "catalog", steps).await.unwrap();
    }

    pub(crate) async fn up(app: &TestApp) {
        migrator().up(app.database()).await.unwrap();
    }

    /// Lùi tới trước `name` rồi nâng lại, trên một database.
    pub(crate) async fn again_from(database: &autoxide_kernel::database::Database, name: &str) {
        let all = crate::migration::all();
        let at = all.iter().position(|one| one.name() == name).unwrap();
        let steps = u32::try_from(all.len() - at).unwrap();
        migrator().down(database, "catalog", steps).await.unwrap();
        migrator().up(database).await.unwrap();
    }

    /// Chạy SQL ghi trên khách.
    pub(crate) async fn run(tenant: &TenantContext, text: &str) -> u64 {
        let write = tenant.db().begin_write().await.unwrap();
        let count = write.sql(text).execute().await;
        let count = count.unwrap_or_else(|error| panic!("{text}: {error:?}"));
        write.commit().await.unwrap();
        count
    }

    /// Đổi cấu trúc bảng: để một bảng từ chối vài dòng.
    pub(crate) async fn schema(database: &autoxide_kernel::database::Database, text: &str) {
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        let done = write.sql(text).execute().await;
        done.unwrap_or_else(|error| panic!("{text}: {error:?}"));
        write.commit().await.unwrap();
    }

    /// Một cột chữ của câu đọc.
    pub(crate) async fn text(tenant: &TenantContext, text: &str) -> Vec<String> {
        let read = tenant.db().read_latest();
        let rows: Vec<(String,)> =
            read.sql(text).all().await.unwrap_or_else(|e| panic!("{text}: {e:?}"));
        rows.into_iter().map(|(one,)| one).collect()
    }

    /// Mọi dòng của bảng ở khách này, mỗi dòng một chuỗi `cột=giá trị|…` theo các cột `columns`.
    pub(crate) async fn rows(
        tenant: &TenantContext,
        table: &str,
        columns: &[String],
        sqlite: bool,
    ) -> Vec<String> {
        let each: Vec<String> = columns
            .iter()
            .map(|one| {
                if sqlite {
                    format!("'{one}=' || quote(\"{one}\")")
                } else {
                    format!("'{one}=' || coalesce(\"{one}\"::text, 'NULL')")
                }
            })
            .collect();
        let sql =
            format!("SELECT {} FROM {table} WHERE tenant_id = :tenant", each.join(" || '|' || "));
        let mut rows = text(tenant, &sql).await;
        rows.sort();
        rows
    }

    pub(crate) fn uuid(id: Uuid, sqlite: bool) -> String {
        if sqlite { format!("X'{}'", id.simple()) } else { format!("'{id}'") }
    }
}
