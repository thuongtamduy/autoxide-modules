//! Bảng quyết định của `scope.rs` trên cây thật: gốc → A, B; A → A1. Mỗi ô là (người gọi, nút của dòng) → mã lỗi, `hidden` là 404
//! của loại dòng. Module chỉ còn test đường đi của mình (REST, MCP); luật chung kiểm ở đây. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{Grant, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::scope::{self, Unit};

const READ: ScopedPermission = ScopedPermission::new("notes.read", "Read notes.");
const WRITE: ScopedPermission = ScopedPermission::new("notes.write", "Write notes.");
const UNIT: Unit = Unit::read_with(&READ);

const OUT: &str = "org_out_of_scope";
const DENIED: &str = "permission_denied";
const FROZEN: &str = "org_frozen";
const HIDDEN: &str = "notes.not_found";

struct Tree {
    app: TestApp,
    tenant: TenantContext,
    root: Uuid,
    a: Uuid,
    b: Uuid,
    a1: Uuid,
}

async fn tree(test: &TestDatabase) -> Tree {
    let app = TestApp::builder(test).build().await.unwrap();
    let tenant = app.default_tenant();
    let [a, b, a1] = [(); 3].map(|()| OrgId::from_uuid(Uuid::now_v7()));
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
    for (unit, parent) in [(a, root), (b, root), (a1, a)] {
        OrgTree::insert(&write, tenant.id(), unit, parent, 8).await.unwrap();
    }
    write.commit().await.unwrap();
    let [root, a, b, a1] = [root, a, b, a1].map(|unit| unit.as_uuid());
    Tree { app, tenant, root, a, b, a1 }
}

fn person(tenant: &TenantContext, grants: &[(&str, Uuid, Scope)]) -> Principal {
    let grants = grants
        .iter()
        .map(|(name, org, scope)| ((*name).to_owned(), Grant::new(OrgId::from_uuid(*org), *scope)));
    Principal::with_grants(Uuid::now_v7(), grants).in_tenant(tenant.id())
}

fn hidden() -> Error {
    Error::not_found(HIDDEN, "No such note.")
}

fn code(result: Result<(), Error>) -> String {
    result.err().map_or("ok".to_owned(), |error| error.code().to_owned())
}

/// Mã của (`read`, `require_at`, `require_write_at`, `duty`) khi đòi `WRITE` trên dòng ở `org`; `read` đòi `READ`.
async fn asked(tree: &Tree, who: &Principal, org: Uuid) -> [String; 4] {
    let read = tree.tenant.db().read_latest();
    let seen = scope::read(who, &read, &READ, org, hidden).await;
    let early = UNIT.require_at(who, &read, &WRITE, org, hidden).await;
    let transaction = tree.tenant.db().begin_write().await.unwrap();
    let write = UNIT.require_write_at(who, &transaction, &WRITE, org, hidden).await;
    let duty = UNIT.duty(who, &transaction, &WRITE, org, hidden).await;
    transaction.rollback().await.unwrap();
    [seen, early, write, duty].map(code)
}

#[tokio::test]
async fn ngoai_pham_vi_doc_thi_404_doc_duoc_thi_403() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let (root, a, b, a1) = (tree.root, tree.a, tree.b, tree.a1);
        let of = |grants: &[(&str, Uuid, Scope)]| person(&tree.tenant, grants);
        let (sub, unit) = (Scope::Subtree, Scope::Unit);
        let editor = of(&[("notes.read", a, sub), ("notes.write", a, sub)]);
        // Đọc cả nhánh A, chỉ ghi được đúng nút A.
        let narrow = of(&[("notes.read", a, sub), ("notes.write", a, unit)]);
        let reader = of(&[("notes.read", a, sub)]);
        // Có quyền ghi mà không có quyền đọc ở đâu cả.
        let blind = of(&[("notes.write", a, sub)]);
        let nobody = of(&[]);
        let ok = "ok";
        for (name, who, org, expected) in [
            ("editor A", &editor, a, [ok, ok, ok, ok]),
            ("editor A1", &editor, a1, [ok, ok, ok, ok]),
            ("editor B", &editor, b, [HIDDEN; 4]),
            ("editor gốc", &editor, root, [HIDDEN; 4]),
            ("narrow A", &narrow, a, [ok, ok, ok, ok]),
            ("narrow A1", &narrow, a1, [ok, OUT, OUT, OUT]),
            ("narrow B", &narrow, b, [HIDDEN; 4]),
            ("reader A", &reader, a, [ok, DENIED, DENIED, DENIED]),
            ("reader B", &reader, b, [HIDDEN; 4]),
            ("blind A", &blind, a, [DENIED, ok, ok, DENIED]),
            ("blind B", &blind, b, [DENIED, HIDDEN, HIDDEN, DENIED]),
            ("nobody A", &nobody, a, [DENIED, HIDDEN, HIDDEN, DENIED]),
        ] {
            assert_eq!(asked(&tree, who, org).await, expected, "{name}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nut_khoa_chan_ghi_khong_chan_viec_luat_bat() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let all = |org| [("notes.read", org, Scope::Subtree), ("notes.write", org, Scope::Subtree)];
        let editor = person(&tree.tenant, &all(tree.a));
        let other = person(&tree.tenant, &all(tree.b));
        let write = autoxide_testkit::all_tenants(tree.app.database()).begin_write().await.unwrap();
        let a = OrgId::from_uuid(tree.a);
        OrgTree::set_writable(&write, tree.tenant.id(), a, false).await.unwrap();
        write.commit().await.unwrap();
        for org in [tree.a, tree.a1] {
            assert_eq!(asked(&tree, &editor, org).await, ["ok", "ok", FROZEN, "ok"]);
            // Người ngoài không biết nút đang khoá.
            assert_eq!(asked(&tree, &other, org).await, [HIDDEN; 4]);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chuoi_nut_tu_duoi_len_goc() {
    TestDatabase::run(async |test| {
        let tree = tree(test).await;
        let read = tree.tenant.db().read_latest();
        assert_eq!(scope::root(&tree.tenant), tree.root);
        assert_eq!(root_of(tree.tenant.id()).as_uuid(), tree.root);
        let chain = async |org| scope::chain(&read, &tree.tenant, org).await.unwrap();
        assert_eq!(chain(tree.a1).await, [tree.a1, tree.a, tree.root]);
        assert_eq!(chain(tree.b).await, [tree.b, tree.root]);
        assert_eq!(chain(tree.root).await, [tree.root]);
        // Nút không có trong cây: chỉ nó và gốc.
        let unknown = Uuid::now_v7();
        assert_eq!(chain(unknown).await, [unknown, tree.root]);
    })
    .await
    .unwrap();
}
