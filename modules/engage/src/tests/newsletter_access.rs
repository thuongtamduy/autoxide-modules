//! Bản tin: quyền, cách ly khách và chi nhánh, REST và MCP cùng kết quả.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::{branch_leak_check, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use super::newsletter::{ADA, ALL, API, Site, with_mailer};
use super::*;

async fn made(app: &TestApp, uri: &str, who: &str, body: Value) -> Value {
    let answer = app.post(uri).token(who).json(body).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    answer.json()["data"].clone()
}

/// Danh sách mang `marker`, một người nhập vào, một dòng chặn, một nháp. Trả ID danh sách và ID nháp.
async fn fill(app: &TestApp, who: &str, marker: &str) -> (Uuid, Uuid) {
    let list = json!({"key": marker, "name": marker, "locale": "vi", "public": false, "consent_text": marker});
    let list = made(app, &format!("{API}/lists"), who, list).await;
    let id: Uuid = list["id"].as_str().unwrap().parse().unwrap();
    let person = json!({"email": format!("{marker}@example.com"), "name": marker});
    let import = json!({"consent_source": marker, "consent_text": marker, "consented_at": "2026-01-01T00:00:00Z", "subscribers": [person]});
    let outcome = made(app, &format!("{API}/lists/{id}/import"), who, import).await;
    assert_eq!(outcome["added"], 1);
    let block = json!({"email": format!("block-{marker}@example.com"), "note": marker});
    made(app, &format!("{API}/blocked"), who, block).await;
    let draft = json!({"list_id": id, "subject": marker, "body_text": marker});
    let draft = made(app, &format!("{API}/campaigns"), who, draft).await;
    (id, draft["id"].as_str().unwrap().parse().unwrap())
}

#[tokio::test]
async fn khach_khac_khong_thay_gi() {
    TestDatabase::run(async |test| {
        let (builder, _) = with_mailer(test);
        let app = builder
            .tenant("a")
            .tenant_dedicated("b")
            .user_in("a", "admin-a", 1, &ALL)
            .user_in("b", "admin-b", 2, &ALL)
            .build()
            .await
            .unwrap();
        let (id, draft) = fill(&app, "admin-a", "bi-mat").await;
        for id in [id, draft] {
            let leaks =
                leak_check(&app, "admin-b", "bi-mat", &[("id", id.to_string())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
        // Lệnh ghi theo email của khách kia không chạm được gì, và không cho biết gì.
        let erase = json!({"email": "bi-mat@example.com"});
        let outcome = made(&app, &format!("{API}/data/erase"), "admin-b", erase.clone()).await;
        assert_eq!(outcome["erased"], 0);
        let kept = made(&app, &format!("{API}/data/export"), "admin-a", erase).await;
        assert_eq!(kept["subscribers"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhanh_khac_khong_thay_gi() {
    TestDatabase::run(async |test| {
        let org = || OrgId::from_uuid(Uuid::now_v7());
        let (north, south) = (org(), org());
        let grants: Vec<(&str, Scope)> =
            ALL[..5].iter().map(|name| (*name, Scope::Subtree)).collect();
        let (builder, _) = with_mailer(test);
        let app = builder
            .member("north", 1, north, &grants)
            .member("south", 2, south, &grants)
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant).await.unwrap();
        OrgTree::insert(&write, tenant, north, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant, south, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let (id, draft) = fill(&app, "north", "nhanh-bac").await;
        for id in [id, draft] {
            let leaks = branch_leak_check(&app, "south", "nhanh-bac", &[("id", id.to_string())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
        // Ghi vào danh sách nhánh khác: như không có.
        let import = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z", "subscribers": [{"email": "x@example.com"}]});
        for (uri, body) in [(format!("{API}/lists/{id}/import"), import)] {
            let answer = app.post(&uri).token("south").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.text());
        }
        let delete = app.delete(&format!("{API}/lists/{id}")).token("south").header("if-match", "*");
        assert_eq!(delete.send().await.unwrap().status_code(), StatusCode::NOT_FOUND);
        // Đợt gửi của nhánh khác: không sửa, không gửi, không soạn thêm được.
        let steal = json!({"list_id": id, "subject": "x", "body_text": "x"});
        for (uri, body) in [
            (format!("{API}/campaigns"), steal),
            (format!("{API}/campaigns/{draft}/send"), json!({})),
            (format!("{API}/campaigns/{draft}/cancel"), json!({})),
        ] {
            let request = app.post(&uri).token("south").header("if-match", "*").json(body);
            let answer = request.send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{uri}: {}", answer.text());
        }
        // Xuất, xoá theo email chỉ chạm dữ liệu ở nhánh của người gọi.
        let person = json!({"email": "nhanh-bac@example.com"});
        let data = made(&app, &format!("{API}/data/export"), "south", person.clone()).await;
        assert_eq!(data["subscribers"], json!([]));
        assert_eq!(data["consents"], json!([]));
        let outcome = made(&app, &format!("{API}/data/erase"), "south", person.clone()).await;
        assert_eq!((&outcome["erased"], &outcome["notified"]), (&json!(0), &json!(false)));
        let data = made(&app, &format!("{API}/data/export"), "north", person).await;
        assert_eq!(data["subscribers"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn moi_viec_dung_quyen_cua_no() {
    TestDatabase::run(async |test| {
        let (builder, _) = with_mailer(test);
        let app = builder
            .user("boss", 1, &ALL)
            .user("reader", 2, &["engage.newsletter.read"])
            .user("editor", 3, &["engage.newsletter.manage"])
            .user("nobody", 4, &["engage.forms.read"])
            .build()
            .await
            .unwrap();
        let (id, draft) = fill(&app, "boss", "tin").await;
        let status = async |method: &str, uri: String, who: &str, body: Value| {
            let method = autoxide_testkit::http::Method::from_name(method).unwrap();
            let request = app.request(method, &uri).token(who).header("if-match", "*");
            let request = if body.is_null() { request } else { request.json(body) };
            request.send().await.unwrap().status_code()
        };
        let email = json!({"email": "tin@example.com"});
        for who in ["reader", "editor", "nobody"] {
            for (method, uri, body) in [
                ("POST", format!("{API}/data/export"), email.clone()),
                ("POST", format!("{API}/data/erase"), email.clone()),
                ("GET", format!("{API}/consents"), Value::Null),
                ("DELETE", format!("{API}/lists/{id}"), Value::Null),
                ("POST", format!("{API}/campaigns/{draft}/send"), Value::Null),
                ("POST", format!("{API}/campaigns/{draft}/test"), email.clone()),
                ("DELETE", format!("{API}/campaigns/{draft}"), Value::Null),
            ] {
                let answer = status(method, uri.clone(), who, body).await;
                assert_eq!(answer, StatusCode::FORBIDDEN, "{who} {method} {uri}");
            }
        }
        // `manage` không kèm quyền đọc dữ liệu cá nhân; `read` không sửa được.
        let subscribers = format!("{API}/subscribers");
        assert_eq!(
            status("GET", subscribers.clone(), "editor", Value::Null).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(status("GET", subscribers, "reader", Value::Null).await, StatusCode::OK);
        let blocked = format!("{API}/blocked");
        assert_eq!(
            status("POST", blocked.clone(), "reader", email.clone()).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(status("POST", blocked, "editor", email).await, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mcp_cung_ket_qua_voi_rest() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let client = site.app.mcp("boss").await.unwrap();
        let call = async |name: &str, input: Value| -> Value {
            let result = client.call_tool(tool(name, input)).await.unwrap();
            assert_ne!(result.is_error, Some(true), "{name}: {result:?}");
            result.structured_content.unwrap()
        };
        let new = json!({"key": "weekly", "name": "Tin tuần", "locale": "vi", "public": true, "consent_text": "Đồng ý."});
        let made = call("engage.create_newsletter_list", new).await["data"].clone();
        let uri = format!("{API}/lists/{}", made["id"].as_str().unwrap());
        let shown = site.app.get(&uri).token("boss").send().await.unwrap();
        assert_eq!(shown.json()["data"], made);
        let lists = call("engage.list_newsletter_lists", json!({})).await;
        assert_eq!(lists["data"][0], made);

        site.join("ada@example.com", &["weekly"]).await;
        let filter = json!({"email": "ada", "status": "subscribed", "list_id": made["id"]});
        let found = call("engage.find_newsletter_subscribers", filter).await;
        assert_eq!(found["data"][0]["email"], "ada@example.com");
        // Đợt gửi: soạn, đọc rồi gửi đúng phiên bản đã đọc; thiếu thông tin người gửi thì cùng lỗi với REST.
        let draft = json!({"list_id": made["id"], "subject": "Tin", "body_text": "Chào."});
        let draft = call("engage.create_newsletter_campaign", draft).await["data"].clone();
        let read = call("engage.get_newsletter_campaign", json!({"id": draft["id"]})).await;
        assert_eq!(read["data"]["version"], draft["version"]);
        let read_version = draft["version"].as_str().unwrap();
        for (version, code) in [
            ("1", "precondition_failed"),
            // "Bản nào cũng được" không nhận: agent phải nêu bản đã đọc.
            ("*", "precondition_failed"),
            (read_version, "engage.newsletter_sender_incomplete"),
        ] {
            let input = json!({"id": draft["id"], "version": version});
            let answer = client.call_tool(tool("engage.send_newsletter_campaign", input)).await;
            let answer = answer.unwrap();
            assert_eq!(answer.is_error, Some(true));
            assert!(format!("{answer:?}").contains(code), "{code}: {answer:?}");
        }
        let refusal = json!({"email": "ada@example.com", "channel": "phone"});
        let outcome = call("engage.record_newsletter_refusal", refusal).await["data"].clone();
        assert_eq!(outcome, json!({"unsubscribed": 1, "blocked": true}));
        let filter = format!("{API}/subscribers?status=subscribed&list_id={}", made["id"].as_str().unwrap());
        let none = site.app.get(&filter).token("boss").send().await.unwrap();
        assert_eq!(none.json()["data"], json!([]), "{}", none.text());
    })
    .await
    .unwrap();
}

/// Tìm theo email đi trong thân request; để trên địa chỉ URL thì bị từ chối, vì URL vào nhật ký của máy chủ web. Tìm trong nút của người gọi.
#[tokio::test]
async fn tim_theo_email_khong_de_email_tren_url() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.list("weekly").await;
        for email in [ADA, "adam@example.com", "bob@example.com"] {
            site.join(email, &["weekly"]).await;
            site.done(&format!("{API}/blocked"), json!({"email": email})).await;
        }
        let emails = async |path: &str, body: Value| {
            let answer = site.post(&format!("{API}/{path}"), Some("boss"), body).await;
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            let mut found: Vec<String> = (answer.json()["data"].as_array().unwrap().iter())
                .map(|row| row["email"].as_str().unwrap().to_owned())
                .collect();
            found.sort();
            found
        };
        let (part, whole) = (json!({"email": "ada"}), json!({"email": " ADA@example.com"}));
        assert_eq!(emails("subscribers/search", part.clone()).await, [ADA, "adam@example.com"]);
        assert_eq!(emails("subscribers/search?limit=1&order=asc", part).await, [ADA]);
        let gone = json!({"email": "ada", "status": "pending"});
        assert_eq!(emails("subscribers/search", gone).await, Vec::<String>::new());
        assert_eq!(emails("blocked/search", whole).await, [ADA]);
        for path in ["subscribers", "blocked"] {
            let search = format!("{API}/{path}/search");
            assert_eq!(
                site.post(&search, None, json!({"email": ADA})).await.status_code(),
                StatusCode::UNAUTHORIZED
            );
            let uri = format!("{API}/{path}?email={ADA}");
            let answer = site.app.get(&uri).token("boss").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::BAD_REQUEST, "{}", answer.text());
        }
        let wrong = site
            .post(&format!("{API}/blocked/search"), Some("boss"), json!({"email": "ada"}))
            .await;
        assert_eq!(wrong.json()["errors"][0]["field"], "email");
    })
    .await
    .unwrap();
}
