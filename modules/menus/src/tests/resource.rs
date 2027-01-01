//! Loại bản ghi `menus.menu` (`resource.rs`), qua REST thật của module `files`: ai xem được menu thì thấy tên nó ở
//! `GET /files/{id}/usages` và ảnh của nó ở `GET /files?attached_to=…`; người khác nhận câu trả lời y như menu không có.

use std::collections::BTreeMap;

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::features::upload_as;

const ADA: u128 = 0xada;
const CAT: u128 = 0xca7;
const KIND: &str = "menus.menu";
const READ: &str = "menus.read";

struct Setup {
    app: TestApp,
    tenant: TenantContext,
    north: OrgId,
    south: OrgId,
}

/// Người giữ `menus` ở nút `org`, kèm quyền quản lý mọi file của khách.
fn member(user: u128, org: OrgId, menus: &[(&str, Scope)]) -> Principal {
    let files = ("files.manage".to_owned(), Grant::new(org, Scope::Tenant));
    let menus = menus.iter().map(|(name, scope)| ((*name).to_owned(), Grant::new(org, *scope)));
    Principal::with_grants(Uuid::from_u128(user), menus.chain([files]))
}

/// Khách a: `ada` mọi quyền; `reader` chỉ đọc menu; `clerk` không quyền nào của `menus`; `writer` viết, xoá mà không đọc;
/// `elsewhere` đọc ở nhánh khác; hai `key_…`: API key của người đọc cả khách, gắn một đơn vị. Khách c: `cat` mọi quyền.
async fn setup(test: &TestDatabase) -> Setup {
    let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
    let full = [READ, "menus.write", "menus.delete", "files.upload", "files.manage"];
    let key = |unit| {
        member(ADA, north, &[(READ, Scope::Tenant)]).via_api_key(Uuid::now_v7()).with_fence(unit)
    };
    let app = TestApp::builder(test)
        .tenant("a")
        .tenant("c")
        .user_in("a", "ada", ADA, &full)
        .user_in("a", "reader", 2, &["files.manage", READ])
        .user_in("a", "clerk", 3, &["files.manage"])
        .user_in("a", "writer", 4, &["files.manage", "menus.write", "menus.delete"])
        .principal_in("a", "elsewhere", member(5, south, &[(READ, Scope::Subtree)]))
        .principal_in("a", "key_north", key(north))
        .principal_in("a", "key_south", key(south))
        .user_in("c", "cat", CAT, &full)
        .module(autoxide_files::module())
        .module(content::module())
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant("a").await.unwrap();
    let write = tenant.db().begin_write().await.unwrap();
    let _ = OrgTree::insert_root(&write, tenant.id()).await;
    for unit in [north, south] {
        OrgTree::insert(&write, tenant.id(), unit, root_of(tenant.id()), 8).await.unwrap();
    }
    write.commit().await.unwrap();
    Setup { app, tenant, north, south }
}

/// Menu `name` ở nút `org`, có một ô nổi bật dùng ảnh `file`; trả id.
async fn menu(app: &TestApp, org: OrgId, name: &str, file: &str) -> String {
    let new = json!({"name": name, "location": "header", "locale": "vi", "org_id": org.as_uuid()});
    let made = app.post("/api/v1/menus").token("ada").json(new).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    let menu = made.json()["data"]["id"].as_str().unwrap().to_owned();
    let item = json!({"label": "A", "url": "/a", "feature": {"title": "Ô", "image_file_id": file}});
    let added = app.post(&format!("/api/v1/menus/{menu}/items")).token("ada");
    let added = added.header("if-match", "*").json(item).send().await.unwrap();
    assert_eq!(added.status_code(), StatusCode::CREATED, "{}", added.text());
    menu
}

async fn delete(app: &TestApp, menu: &str) {
    let gone = app.delete(&format!("/api/v1/menus/{menu}")).token("ada").header("if-match", "*");
    assert!(gone.send().await.unwrap().status_code().is_success());
}

async fn get(app: &TestApp, who: &str, path: &str) -> (StatusCode, String) {
    let answer = app.get(path).token(who).send().await.unwrap();
    (answer.status_code(), answer.text())
}

/// Câu trả lời nguyên chữ của danh sách file lọc theo menu `id`.
async fn listed(app: &TestApp, who: &str, id: &str) -> (StatusCode, String) {
    get(app, who, &format!("/api/v1/files?count=true&attached_to={KIND}:{id}")).await
}

fn rows((status, body): (StatusCode, String)) -> Vec<Value> {
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    body["data"].as_array().unwrap().clone()
}

async fn usages(app: &TestApp, who: &str, file: &str) -> Vec<Value> {
    rows(get(app, who, &format!("/api/v1/files/{file}/usages")).await)
}

/// Mã lỗi của trang hoạt động (chương trình thử không có module `audit`): người xem được menu nhận
/// `kernel.record_history_unavailable`, người không xem được nhận `kernel.record_not_found`.
async fn activity(app: &TestApp, who: &str, id: &str) -> String {
    let (_, body) = get(app, who, &format!("/api/v1/kernel/records/{KIND}/{id}/activity")).await;
    let body: Value = serde_json::from_str(&body).unwrap();
    body["code"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn menu_hien_ten_cho_nguoi_xem_duoc_va_chi_ho() {
    TestDatabase::run(async |test| {
        let Setup { app, tenant, north, .. } = setup(test).await;
        let file = upload_as(&app, "ada").await;
        let menu = menu(&app, north, "Menu chính", &file).await;
        for who in ["ada", "reader"] {
            let found = usages(&app, who, &file).await;
            assert_eq!(found.len(), 1);
            assert_eq!(found[0]["record"], json!(format!("{KIND}:{menu}")), "{who}");
            assert_eq!(
                (&found[0]["title"], &found[0]["url"]),
                (&json!("Menu chính"), &Value::Null)
            );
            let held = rows(listed(&app, who, &menu).await);
            assert_eq!((held.len(), &held[0]["id"]), (1, &json!(file)), "{who}");
            assert_eq!(activity(&app, who, &menu).await, "kernel.record_history_unavailable");
        }

        let missing = Uuid::now_v7().to_string();
        for who in ["clerk", "writer", "elsewhere", "key_north", "key_south"] {
            let hidden = listed(&app, who, &menu).await;
            for other in [missing.as_str(), "not-an-id"] {
                assert_eq!(hidden, listed(&app, who, other).await, "{who} {other}");
            }
            assert!(rows(hidden).is_empty(), "{who}");
            let found = usages(&app, who, &file).await;
            assert_eq!(found.len(), 1, "{who}: vẫn đếm");
            let text = json!(found).to_string();
            assert!(!text.contains("Menu chính") && !text.contains(&menu), "{who}: {text}");
            assert_eq!(activity(&app, who, &menu).await, "kernel.record_not_found", "{who}");
        }
        assert_eq!(
            listed(&app, "reader", "not-an-id").await,
            listed(&app, "reader", &missing).await
        );

        // Khách khác gắn file của mình vào đúng khoá đó; rồi menu đã xoá mà còn sót liên kết.
        let attachments = app.api::<dyn Attachments>().unwrap();
        let key = RecordKey::new(KIND, &menu).unwrap();
        let attach = async |tenant: &TenantContext, user: u128, file: &str| {
            let who = Principal::new(Uuid::from_u128(user), ["files.upload".to_owned()]);
            let who = who.in_tenant(tenant.id());
            attachments.attach(tenant, &who, &key, file.parse().unwrap()).await.unwrap();
        };
        let theirs = upload_as(&app, "cat").await;
        attach(&app.tenant("c").await.unwrap(), CAT, &theirs).await;
        delete(&app, &menu).await;
        while app.deliver_events().await.unwrap() > 0 {}
        attach(&tenant, ADA, &file).await;
        for (who, file) in [("cat", &theirs), ("ada", &file)] {
            let found = usages(&app, who, file).await;
            assert_eq!((found.len(), &found[0]["record"]), (1, &Value::Null), "{who}");
            let gone = listed(&app, who, &menu).await;
            assert_eq!(gone, listed(&app, who, &missing).await, "{who}");
            assert!(rows(gone).is_empty(), "{who}");
        }
    })
    .await
    .unwrap();
}

/// Bộ lọc của chính module, hỏi thẳng sổ đối tượng (core chưa hỏi tới khi quyền chỉ ở một nhánh): theo nút, theo đơn vị của API key. Cả
/// lô một câu, đọc bản vừa commit.
#[tokio::test]
async fn loc_theo_don_vi_va_mot_cau_cho_ca_lo() {
    TestDatabase::run(async |test| {
        let Setup { app, tenant, north, south } = setup(test).await;
        let file = upload_as(&app, "ada").await;
        let a = menu(&app, north, "Menu A", &file).await;
        let b = menu(&app, south, "Menu B", &file).await;
        let names = async |caller: &Principal, ids: &[&str]| -> BTreeMap<String, String> {
            let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
            let caller = caller.clone().in_tenant(tenant.id());
            let resources = app.modules().resources();
            let found = resources.resolve(&tenant, KIND, &caller, &ids, Language::Vi).await;
            found.unwrap().into_iter().map(|(id, menu)| (id, menu.title)).collect()
        };
        let some = |menus: &[(&String, &str)]| -> BTreeMap<String, String> {
            menus.iter().map(|(id, name)| ((*id).clone(), (*name).to_owned())).collect()
        };
        let (gone, upper) = (Uuid::now_v7().to_string(), a.to_uppercase());
        let asked = [a.as_str(), &b, &gone, "not-an-id", "", &upper, &a];
        let boss = member(8, north, &[(READ, Scope::Tenant)]);
        let key = boss.clone().via_api_key(Uuid::now_v7());
        let stale = autoxide_testkit::signed_in_long_ago(boss.clone(), &[READ]);
        for (caller, seen) in [
            (boss.clone(), some(&[(&a, "Menu A"), (&b, "Menu B")])),
            (member(6, north, &[(READ, Scope::Subtree)]), some(&[(&a, "Menu A")])),
            (member(7, south, &[(READ, Scope::Subtree)]), some(&[(&b, "Menu B")])),
            (key.clone().with_fence(south), some(&[(&b, "Menu B")])),
            (key.with_record_fence([READ.to_owned()]), some(&[])),
            (member(9, north, &[("menus.write", Scope::Tenant)]), some(&[])),
            (stale, some(&[])),
        ] {
            assert_eq!(names(&caller, &asked).await, seen);
        }
        let (_, single) = app.statements(names(&boss, &asked[..1])).await;
        let (_, batch) = app.statements(names(&boss, &asked)).await;
        assert_eq!((single.len(), batch.len()), (1, 1), "{batch:#?}");

        test.freeze_reads(app.database()).await.unwrap();
        delete(&app, &a).await;
        assert_eq!(names(&boss, &[&a]).await, some(&[]));
    })
    .await
    .unwrap();
}
