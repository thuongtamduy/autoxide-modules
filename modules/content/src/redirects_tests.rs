//! Test chuyển hướng làm tay (C6, phần tay): CRUD, chuẩn hoá nguồn, chặn đích nguy hiểm, vòng và chuỗi dài, quyền,
//! tra cứu, tool MCP, cách ly khách, ghi đồng thời. Chạy trên cả SQLite và PostgreSQL như `tests.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::Outbox;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::addresses::AddressBook;
use crate::redirects::{NewRedirect, Redirect, RedirectChanges, RedirectService};

const MANAGER: [&str; 2] = ["content.read", "content.manage"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;
const URI: &str = "/api/v1/content/redirects";

/// `ada` quản lý; `bob` chỉ đọc; `cam` đọc và viết bài nhưng không quản lý.
async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &MANAGER)
        .user("bob", BOB, &["content.read"])
        .user("cam", CAM, &["content.read", "content.write", "content.delete"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn create_as(app: &TestApp, token: &str, body: Value) -> (StatusCode, Value) {
    let answer = app.post(URI).token(token).json(body).send().await.unwrap();
    (answer.status_code(), answer.json())
}

async fn create(app: &TestApp, body: Value) -> (StatusCode, Value) {
    create_as(app, "ada", body).await
}

/// Tạo `from → to` (301), phải thành công; trả id.
async fn redirect(app: &TestApp, from: &str, to: &str) -> String {
    let (status, created) = create(app, json!({"from_path": from, "to_url": to})).await;
    assert_eq!(status, StatusCode::CREATED, "{from} → {to}: {created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

async fn patch(app: &TestApp, id: &str, body: Value) -> (StatusCode, Value) {
    let answer = app
        .patch(&format!("{URI}/{id}"))
        .token("ada")
        .header("if-match", "*")
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

fn code(body: &Value) -> &str {
    body["code"].as_str().unwrap_or_default()
}

/// Các trường bị báo lỗi, theo thứ tự.
fn fields(body: &Value) -> Vec<String> {
    body["errors"]
        .as_array()
        .map(|errors| errors.iter().map(|e| e["field"].as_str().unwrap().to_owned()).collect())
        .unwrap_or_default()
}

/// Tên các event trong bảng outbox của module, cũ trước.
async fn events(app: &TestApp) -> Vec<String> {
    let rows = autoxide_testkit::all_tenants(app.database())
        .read()
        .find::<OutboxRow>()
        .order_asc(OutboxRow::ID)
        .all()
        .await
        .unwrap();
    rows.into_iter().map(|row| row.name).collect()
}

/// Các cột của bảng outbox test này đọc (chỉ dùng trong test).
#[derive(autoxide_kernel::db::Record, Clone, Debug)]
#[record(table = "content_events", scope = tenant)]
struct OutboxRow {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
}

fn service() -> Arc<RedirectService> {
    Arc::new(RedirectService::new(
        Outbox::standalone("content", crate::redirects::events()),
        AddressBook::plain(None),
    ))
}

fn manager() -> Principal {
    Principal::new(Uuid::from_u128(ADA), MANAGER.map(str::to_owned))
}

#[tokio::test]
async fn tao_xem_sua_xoa_chuyen_huong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;

        // Tạo: nguồn chuẩn hoá, ngôn ngữ mặc định `vi`, mã mặc định 301, đích ngoài ASCII mã hoá.
        let (status, created) =
            create(&app, json!({"from_path": "/tin-cũ/?trang=2", "to_url": "/tin-mới"})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let data = &created["data"];
        assert_eq!(data["from_path"], "/tin-cũ");
        assert_eq!(data["to_url"], "/tin-m%E1%BB%9Bi");
        assert_eq!(data["locale"], "vi");
        assert_eq!(data["status_code"], 301);
        let id = data["id"].as_str().unwrap().to_owned();

        // Xem: có `ETag`; danh sách có nó.
        let one = app.get(&format!("{URI}/{id}")).token("bob").send().await.unwrap();
        assert_eq!(one.status_code(), StatusCode::OK);
        let etag = one.header("etag").to_owned();
        assert_eq!(etag.trim_matches('"'), data["version"].as_str().unwrap());
        let list = app.get(URI).token("bob").send().await.unwrap().json();
        assert_eq!(list["data"][0]["id"], id.as_str());
        assert!(list["pagination"].is_object(), "{list}");

        // Sửa: thiếu `If-Match` → 428; phiên bản cũ → 412; đúng phiên bản → đổi.
        let uri = format!("{URI}/{id}");
        let missing = app.patch(&uri).token("ada").json(json!({"status_code": 302})).send().await;
        assert_eq!(missing.unwrap().status_code(), StatusCode::PRECONDITION_REQUIRED);
        let changed = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"status_code": 302, "to_url": "https://example.com/bai"}))
            .send()
            .await
            .unwrap();
        assert_eq!(changed.status_code(), StatusCode::OK);
        let changed = changed.json();
        assert_eq!(changed["data"]["status_code"], 302);
        assert_eq!(changed["data"]["to_url"], "https://example.com/bai");
        let stale = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"status_code": 307}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);

        // Xoá: thiếu `If-Match` → 428; có → 204, xem lại 404.
        let missing = app.delete(&uri).token("ada").send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::PRECONDITION_REQUIRED);
        let removed = app.delete(&uri).token("ada").header("if-match", "*").send().await.unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        let gone = app.get(&uri).token("ada").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(code(&gone.json()), "content.redirect_not_found");

        assert_eq!(
            events(&app).await,
            ["content.redirect_created", "content.redirect_updated", "content.redirect_deleted"]
        );
    })
    .await
    .unwrap();
}

/// 410 không có đích; đổi sang 410 bỏ đích; đổi từ 410 sang mã khác phải gửi đích.
#[tokio::test]
async fn ma_410_va_doi_ma() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, gone) = create(&app, json!({"from_path": "/da-go", "status_code": 410})).await;
        assert_eq!(status, StatusCode::CREATED, "{gone}");
        assert_eq!(gone["data"]["to_url"], Value::Null);
        let id = gone["data"]["id"].as_str().unwrap().to_owned();

        let (status, body) = patch(&app, &id, json!({"status_code": 301})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(fields(&body), ["to_url"]);
        let (status, body) = patch(&app, &id, json!({"to_url": "/moi"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, body) = patch(&app, &id, json!({"status_code": 308, "to_url": "/moi"})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["to_url"], "/moi");

        // PATCH không đổi gì: giữ phiên bản, không phát event.
        let (status, same) = patch(&app, &id, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{same}");
        assert_eq!(same["data"]["version"], body["data"]["version"]);
        let (status, same) = patch(&app, &id, json!({"to_url": "/moi", "status_code": 308})).await;
        assert_eq!(status, StatusCode::OK, "{same}");
        assert_eq!(same["data"]["version"], body["data"]["version"]);
        assert_eq!(events(&app).await.len(), 2);

        let (status, body) = patch(&app, &id, json!({"status_code": 410})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["to_url"], Value::Null);
        assert_eq!(body["data"]["status_code"], 410);

        let (status, body) =
            create(&app, json!({"from_path": "/x", "to_url": "/y", "status_code": 410})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(fields(&body), ["to_url"]);
        let (status, body) = create(&app, json!({"from_path": "/x"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(fields(&body), ["to_url"]);
    })
    .await
    .unwrap();
}

/// Lỗi gom một lần; đích nguy hiểm (open redirect, chèn link, chèn header) bị từ chối qua REST, không ghi gì.
#[tokio::test]
async fn du_lieu_sai_va_dich_nguy_hiem_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, body) = create(
            &app,
            json!({"from_path": "cu", "to_url": "javascript:alert(1)", "status_code": 303, "locale": "Tiếng Việt"}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(fields(&body), ["locale", "from_path", "status_code", "to_url"]);

        for target in [
            "javascript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
            "vbscript:msgbox(1)",
            "//evil.example",
            "///evil.example",
            "/\\evil.example",
            "\\\\evil.example",
            "/\t/evil.example",
            "/a\r\nSet-Cookie: phien=1",
            "/a\nLocation: https://evil.example",
            "https://site.example@evil.example/",
            "https:evil.example",
            "evil.example",
            "/a\u{202E}b",
            "/&#47;evil.example",
            "/&sol;evil.example",
            "",
        ] {
            let (status, body) = create(&app, json!({"from_path": "/nguon", "to_url": target})).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{target:?}: {body}");
            assert_eq!(fields(&body), ["to_url"], "{target:?}");
        }
        for source in ["", "khong-gach", "/a\\b", "/a\r\nb", "/a/../b", "/a%zz"] {
            let (status, body) = create(&app, json!({"from_path": source, "to_url": "/b"})).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{source:?}: {body}");
            assert_eq!(fields(&body), ["from_path"], "{source:?}");
        }
        let long = format!("/{}", "a".repeat(1100));
        let (status, body) = create(&app, json!({"from_path": long, "to_url": "/b"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, body) = create(&app, json!({"from_path": "/a", "to_url": long})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

        // Ngôn ngữ đúng dạng nhưng chưa bật: 400 như khi tạo bài.
        let (status, body) =
            create(&app, json!({"from_path": "/a", "to_url": "/b", "locale": "fr"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(code(&body), "content.locale_not_allowed");

        let list = app.get(URI).token("ada").send().await.unwrap().json();
        assert_eq!(list["data"], json!([]));
        assert_eq!(events(&app).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Cùng địa chỉ viết khác (`/` cuối, query, `%XX`) là trùng; ngôn ngữ khác thì không.
#[tokio::test]
async fn nguon_chuan_hoa_khong_trung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        redirect(&app, "/tin-tức", "/moi").await;
        for same in ["/tin-tức/", "/tin-t%E1%BB%A9c?trang=1", "//tin-tức//#dau"] {
            let (status, body) = create(&app, json!({"from_path": same, "to_url": "/khac"})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{same}: {body}");
            assert_eq!(code(&body), "content.redirect_exists");
        }
        let (status, body) =
            create(&app, json!({"from_path": "/tin-tức", "to_url": "/new", "locale": "en"})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");

        // Đổi nguồn của chuyển hướng khác sang nguồn đã có: 409.
        let other = redirect(&app, "/khac", "/moi").await;
        let (status, body) = patch(&app, &other, json!({"from_path": "/tin-tức/"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(code(&body), "content.redirect_exists");

        // Lọc theo ngôn ngữ.
        let en = app.get(&format!("{URI}?locale=en")).token("ada").send().await.unwrap().json();
        let en = en["data"].as_array().unwrap();
        assert_eq!(en.len(), 1);
        assert_eq!(en[0]["to_url"], "/new");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chan_vong_lap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Tự trỏ về mình (kể cả viết khác).
        for to in ["/a", "/a/", "/a?x=1", "/%61"] {
            let (status, body) = create(&app, json!({"from_path": "/a", "to_url": to})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{to}: {body}");
            assert_eq!(code(&body), "content.redirect_loop");
        }
        // Vòng qua nhiều bước.
        redirect(&app, "/a", "/b").await;
        redirect(&app, "/b", "/c?nguon=b").await;
        let (status, body) = create(&app, json!({"from_path": "/c", "to_url": "/a"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(code(&body), "content.redirect_loop");
        // Vòng do sửa: `/c → /d` rồi đổi đích sang `/a`.
        let c = redirect(&app, "/c", "/d").await;
        let (status, body) = patch(&app, &c, json!({"to_url": "/a/"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(code(&body), "content.redirect_loop");
        // Vòng do đổi nguồn: `/x → /a` đổi nguồn thành `/c`... (đích `/a` → `/b` → `/c`).
        let x = redirect(&app, "/x", "/a").await;
        let (status, body) = patch(&app, &x, json!({"from_path": "/d"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(code(&body), "content.redirect_loop");
        // Ngôn ngữ khác là site khác: không vòng.
        let (status, body) =
            create(&app, json!({"from_path": "/c", "to_url": "/a", "locale": "en"})).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        // Đích ngoài site hay 410 không bao giờ vòng.
        let (status, _) =
            create(&app, json!({"from_path": "/d", "to_url": "https://example.com/a"})).await;
        assert_eq!(status, StatusCode::CREATED);
    })
    .await
    .unwrap();
}

/// Tối đa 5 chuyển hướng liên tiếp, xét cả phía trước lẫn phía sau chuyển hướng đang ghi.
#[tokio::test]
async fn chan_chuoi_qua_dai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // `/1 → /2 → /3 → /4 → /5 → /6`: 5 chuyển hướng, vừa đủ.
        for step in 1..=5 {
            redirect(&app, &format!("/{step}"), &format!("/{}", step + 1)).await;
        }
        // Nối thêm ở cuối, ở đầu, hay 410 ở cuối: 6.
        for (from, body) in [
            ("/6", json!({"from_path": "/6", "to_url": "/7"})),
            ("/0", json!({"from_path": "/0", "to_url": "/1"})),
            ("/6 (410)", json!({"from_path": "/6", "status_code": 410})),
            ("/6 (ngoài)", json!({"from_path": "/6", "to_url": "https://example.com/"})),
        ] {
            let (status, answer) = create(&app, body).await;
            assert_eq!(status, StatusCode::CONFLICT, "{from}: {answer}");
            assert_eq!(code(&answer), "content.redirect_chain_too_long", "{from}");
        }
        // Nhánh ngắn vào giữa chuỗi: `/z → /3` cho chuỗi `/z /3 /4 /5` = 4, được.
        redirect(&app, "/z", "/3").await;
        // Ghép hai chuỗi bằng cách sửa: `/p → /q` (1) rồi đổi đích thành `/1` → 6.
        let p = redirect(&app, "/p", "/q").await;
        let (status, body) = patch(&app, &p, json!({"to_url": "/1"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(code(&body), "content.redirect_chain_too_long");
        // Sửa chính một mắt xích (bản cũ không tính hai lần): `/5 → /6` đổi thành `/5 → /moi`, vẫn 5.
        let list = app.get(&format!("{URI}?limit=100")).token("ada").send().await.unwrap().json();
        let five = list["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["from_path"] == "/5")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, body) = patch(&app, &five, json!({"to_url": "/moi"})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    })
    .await
    .unwrap();
}

/// Đọc cần `content.read`, ghi cần `content.manage`.
#[tokio::test]
async fn quyen_doc_va_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = redirect(&app, "/a", "/b").await;
        let uri = format!("{URI}/{id}");
        for token in ["bob", "cam"] {
            let (status, _) =
                create_as(&app, token, json!({"from_path": "/c", "to_url": "/d"})).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{token}");
            let patched = app
                .patch(&uri)
                .token(token)
                .header("if-match", "*")
                .json(json!({"to_url": "/e"}))
                .send()
                .await
                .unwrap();
            assert_eq!(patched.status_code(), StatusCode::FORBIDDEN, "{token}");
            let removed =
                app.delete(&uri).token(token).header("if-match", "*").send().await.unwrap();
            assert_eq!(removed.status_code(), StatusCode::FORBIDDEN, "{token}");
            let read = app.get(&uri).token(token).send().await.unwrap();
            assert_eq!(read.status_code(), StatusCode::OK, "{token}");
        }
        let anonymous = app.get(URI).send().await.unwrap();
        assert_eq!(anonymous.status_code(), StatusCode::UNAUTHORIZED);
    })
    .await
    .unwrap();
}

/// Tra "nguồn → đích" (cho endpoint công khai sau này) và tool MCP đọc.
#[tokio::test]
async fn tra_cuu_va_tool_mcp() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = redirect(&app, "/tin-tức", "https://example.com/bài").await;
        let tenant: TenantContext = app.default_tenant();
        let service = service();
        for path in ["/tin-tức", "/tin-t%E1%BB%A9c/?utm=1", "//tin-tức#a"] {
            let found = service.lookup(&tenant, crate::redirects::SITE, "vi", path).await.unwrap();
            assert_eq!(found.map(|row| row.id.to_string()), Some(id.clone()), "{path}");
        }
        for path in ["/tin-tuc", "tin-tức", "/tin-tức/../x", "/a\nb", ""] {
            assert_eq!(
                service.lookup(&tenant, crate::redirects::SITE, "vi", path).await.unwrap(),
                None,
                "{path:?}"
            );
        }
        assert_eq!(
            service.lookup(&tenant, crate::redirects::SITE, "en", "/tin-tức").await.unwrap(),
            None
        );

        let bob = app.mcp("bob").await.unwrap();
        let listed = bob.call_tool(tool("content.list_redirects", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"][0]["id"], id.as_str(), "{listed}");
        assert_eq!(listed["data"][0]["to_url"], "https://example.com/b%C3%A0i");
        let one = bob.call_tool(tool("content.get_redirect", json!({"id": id}))).await.unwrap();
        assert_eq!(one.structured_content.unwrap()["data"]["from_path"], "/tin-tức");
        let found = bob
            .call_tool(tool("content.find_redirect", json!({"path": "/tin-t%E1%BB%A9c/"})))
            .await
            .unwrap();
        assert_eq!(found.structured_content.unwrap()["data"]["redirect"]["id"], id.as_str());
        let none = bob
            .call_tool(tool("content.find_redirect", json!({"path": "/khong-co", "locale": "en"})))
            .await
            .unwrap();
        assert_eq!(none.structured_content.unwrap()["data"]["redirect"], Value::Null);
        bob.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Hai khách (một ở database chung, một ở database riêng), cùng id người dùng: không thấy, không sửa / xoá được
/// chuyển hướng của nhau; cùng nguồn ở hai khách vẫn được; chuỗi / vòng không tính chuyển hướng của khách kia.
#[tokio::test]
async fn khach_khong_thay_chuyen_huong_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &MANAGER)
            .user_in("own", "token-own", ADA, &MANAGER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let marker = format!("leak-{owner}");
            let (status, created) = create_as(
                &app,
                owner,
                json!({"from_path": format!("/{marker}"), "to_url": format!("/{marker}-moi")}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            // Cùng nguồn chung ở cả hai khách: lần đầu mỗi khách 201.
            let (status, _) =
                create_as(&app, owner, json!({"from_path": "/chung", "to_url": "/b"})).await;
            assert_eq!(status, StatusCode::CREATED);

            let leaks = leak_check(&app, other, &marker, &[("id", id.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let uri = format!("{URI}/{id}");
            let removed =
                app.delete(&uri).token(other).header("if-match", "*").send().await.unwrap();
            assert_eq!(removed.status_code(), StatusCode::NOT_FOUND);
            let patched = app
                .patch(&uri)
                .token(other)
                .header("if-match", "*")
                .json(json!({"to_url": "/chiem"}))
                .send()
                .await
                .unwrap();
            assert_eq!(patched.status_code(), StatusCode::NOT_FOUND);
            let mine = app.get(&uri).token(owner).send().await.unwrap();
            assert_eq!(mine.json()["data"]["to_url"], format!("/{marker}-moi"));
        }
        // Vòng chỉ xét trong một khách: `/chung → /b` có ở cả hai khách nên `/b → /chung` là vòng ở khách này.
        let (status, body) =
            create_as(&app, "token-shared", json!({"from_path": "/b", "to_url": "/chung"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(code(&body), "content.redirect_loop");
    })
    .await
    .unwrap();
}

/// Mười request cùng tạo một nguồn (viết khác nhau): chỉ một qua.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_nguon_cung_luc_chi_mot() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let attempts: Vec<_> = (0..10)
            .map(|index| {
                let app = app.clone();
                tokio::spawn(async move {
                    let from = if index % 2 == 0 { "/cung-luc" } else { "/cung-luc/?i=1" };
                    let body = json!({"from_path": from, "to_url": format!("/dich-{index}")});
                    create(&app, body).await.0
                })
            })
            .collect();
        let mut created = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                StatusCode::CREATED => created += 1,
                status => assert_eq!(status, StatusCode::CONFLICT),
            }
        }
        assert_eq!(created, 1);
    })
    .await
    .unwrap();
}

/// Hai chuyển hướng trỏ vào nhau ghi cùng lúc: không bao giờ cả hai qua (khoá của khách làm chúng chạy lần lượt).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_chuyen_huong_tro_vao_nhau_cung_luc_khong_thanh_vong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let service = service();
        for round in 0..6 {
            let (a, b) = (format!("/v{round}-a"), format!("/v{round}-b"));
            let attempts: Vec<_> = [(a.clone(), b.clone()), (b, a)]
                .into_iter()
                .map(|(from, to)| {
                    let (service, tenant) = (service.clone(), tenant.clone());
                    tokio::spawn(async move {
                        let input = NewRedirect {
                            org_id: None,
                            locale: None,
                            from_path: from,
                            to_url: Some(to),
                            status_code: 301,
                        };
                        service.create(&tenant, &manager(), input).await
                    })
                })
                .collect();
            let mut created = 0;
            for attempt in attempts {
                match attempt.await.unwrap() {
                    Ok(_) => created += 1,
                    Err(error) => assert_eq!(error.code(), "content.redirect_loop"),
                }
            }
            assert_eq!(created, 1, "vòng {round}");
        }
        let rows: Vec<Redirect> = tenant.db().read().find::<Redirect>().all().await.unwrap();
        assert_eq!(rows.len(), 6);
    })
    .await
    .unwrap();
}

/// Sửa cùng phiên bản đồng thời: đúng một người thắng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sua_dong_thoi_cung_phien_ban_chi_mot_nguoi_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let service = service();
        let input = NewRedirect {
            org_id: None,
            locale: None,
            from_path: "/chung".into(),
            to_url: Some("/dich".into()),
            status_code: 301,
        };
        let redirect = service.create(&tenant, &manager(), input).await.unwrap();
        let attempts: Vec<_> = (0..8)
            .map(|index| {
                let (service, tenant) = (service.clone(), tenant.clone());
                let changes = RedirectChanges {
                    to_url: Some(format!("/dich-{index}")),
                    ..Default::default()
                };
                tokio::spawn(async move {
                    service
                        .update(
                            &tenant,
                            &manager(),
                            redirect.id,
                            changes,
                            Some(redirect.updated_at),
                        )
                        .await
                })
            })
            .collect();
        let mut won = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(_) => won += 1,
                Err(error) => assert_eq!(error.code(), "precondition_failed"),
            }
        }
        assert_eq!(won, 1);
    })
    .await
    .unwrap();
}
