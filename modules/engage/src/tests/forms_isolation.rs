//! Test cách ly: khách này không thấy, không chạm được form và bài gửi của khách kia; trong một khách, người của nhánh này
//! không thấy của nhánh kia.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::{branch_leak_check, cursor_leak_check, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::forms::*;
use super::*;

const SECRET: &str = "BI-MAT-CUA-A";

/// Mọi lệnh ghi và đọc-qua-POST nhắm vào form / bài của người khác: không lệnh nào thành công, không lệnh nào lộ nội dung.
async fn untouchable(app: &TestApp, who: &str, form: &str, submission: &str) {
    let form_path = format!("/forms/{form}");
    let submission_path = format!("/form-submissions/{submission}");
    for (method, path, body) in [
        ("GET", form_path.clone(), None),
        ("PATCH", form_path.clone(), Some(json!({"name": "Chiếm"}))),
        ("DELETE", form_path.clone(), None),
        ("GET", format!("{form_path}/submissions"), None),
        ("GET", format!("{form_path}/submissions/export"), None),
        ("GET", submission_path.clone(), None),
        ("PATCH", submission_path.clone(), Some(json!({"status": "spam"}))),
        ("DELETE", submission_path.clone(), None),
    ] {
        let answer = call(app, who, method, &path, body).await;
        assert_eq!(
            answer.status_code(),
            StatusCode::NOT_FOUND,
            "{method} {path}: {}",
            answer.text()
        );
    }
    let email = json!({"email": "ada@example.com"});
    let found =
        call(app, who, "POST", "/form-submissions/by-email/search", Some(email.clone())).await;
    assert_eq!(found.json()["data"], json!([]));
    let erased = call(app, who, "POST", "/form-submissions/by-email/delete", Some(email)).await;
    assert_eq!(erased.json()["data"]["deleted"], 0);

    // Tool MCP đọc không khai `read_only` (dữ liệu cá nhân) nên `leak_check` không gọi: gọi từng cái ở đây.
    let client = app.mcp(who).await.unwrap();
    for (name, args) in [
        ("engage.get_form", json!({"id": form})),
        ("engage.list_form_submissions", json!({"form_id": form})),
        ("engage.get_form_submission", json!({"id": submission})),
        ("engage.update_form", json!({"id": form, "version": "*", "name": "Chiếm"})),
        (
            "engage.set_form_submission_status",
            json!({"id": submission, "version": "*", "status": "spam"}),
        ),
        ("engage.delete_form_submission", json!({"id": submission, "version": "*"})),
        ("engage.delete_form", json!({"id": form, "version": "*"})),
    ] {
        let answer = client.call_tool(tool(name, args)).await.unwrap();
        assert_eq!(answer.is_error, Some(true), "{name}");
        assert!(!serde_json::to_string(&answer).unwrap().contains(SECRET), "{name}");
    }
    let list = client.call_tool(tool("engage.list_forms", json!({}))).await.unwrap();
    assert!(!serde_json::to_string(&list).unwrap().contains(SECRET));
    client.cancel().await.unwrap();
}

fn id_of(answer: autoxide_testkit::TestResponse) -> String {
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    id(&answer.json()["data"])
}

#[tokio::test]
async fn khach_nay_khong_thay_cua_khach_kia() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .tenant("a")
            .tenant_dedicated("b")
            .user_in("a", "admin-a", 1, &ALL)
            .user_in("b", "admin-b", 2, &ALL)
            .build()
            .await
            .unwrap();
        let mut body = contact("chung");
        body["name"] = json!(SECRET);
        let form = id_of(call(&app, "admin-a", "POST", "/forms", Some(body)).await);
        for name in ["Một", "Hai"] {
            let mut sent = filled(name, "ada@example.com");
            sent["answers"]["message"] = json!(SECRET);
            let answer = app
                .post("/api/v1/engage/public/forms/chung/submissions")
                .token("admin-a")
                .json(sent)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        }
        let list = format!("/forms/{form}/submissions");
        let sent = call(&app, "admin-a", "GET", &list, None).await.json();
        let submission = id(&sent["data"][0]);

        // Hai khách cùng dùng được một khoá form; form công khai của khách nào khách nấy thấy.
        let ids = [("id", form.clone()), ("id", submission.clone()), ("key", "chung".to_owned())];
        let leaks = leak_check(&app, "admin-b", SECRET, &ids[..2]).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        id_of(call(&app, "admin-b", "POST", "/forms", Some(contact("chung"))).await);
        let leaks = leak_check(&app, "admin-b", SECRET, &ids[..2]).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        let (leaks, tried) =
            cursor_leak_check(&app, "admin-a", "admin-b", SECRET, &ids[..2]).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        assert!(tried > 0);
        untouchable(&app, "admin-b", &form, &submission).await;
        // Khách A còn nguyên.
        let after = call(&app, "admin-a", "GET", &list, None).await.json();
        assert_eq!(after["data"], sent["data"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhanh_nay_khong_thay_cua_nhanh_kia() {
    TestDatabase::run(async |test| {
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (north, south) = (org(), org());
        let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = builder(test)
            .member("north", 1, north, &grants)
            .member("south", 2, south, &grants)
            .user("ada", 3, &ALL)
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant).await.unwrap();
        OrgTree::insert(&write, tenant, north, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant, south, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let mut body = contact("bac");
        body["name"] = json!(SECRET);
        // Không nêu nút: nút duy nhất người tạo quản lý.
        let made = call(&app, "north", "POST", "/forms", Some(body)).await;
        assert_eq!(made.json()["data"]["org_id"], json!(north.as_uuid()));
        let form = id_of(made);
        let mut sent = filled("Ada", "ada@example.com");
        sent["answers"]["message"] = json!(SECRET);
        assert_eq!(send(&app, "bac", sent).await.status_code(), StatusCode::OK);
        let submission = id(&inbox(&app, &form, "").await[0]);

        let ids = [("id", form.clone()), ("id", submission.clone())];
        let leaks = branch_leak_check(&app, "south", SECRET, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        untouchable(&app, "south", &form, &submission).await;
        // Không tạo được form ở nút không quản lý.
        let mut body = contact("nam");
        body["org_id"] = json!(north.as_uuid());
        let refused = call(&app, "south", "POST", "/forms", Some(body)).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.json());
        // Người của nhánh và người cả khách thấy đủ.
        for who in ["north", "ada"] {
            let list = call(&app, who, "GET", "/forms", None).await.json();
            assert_eq!(list["data"].as_array().unwrap().len(), 1, "{who}");
        }
        let list: Value = call(&app, "south", "GET", "/forms", None).await.json();
        assert_eq!(list["data"], json!([]));
    })
    .await
    .unwrap();
}
