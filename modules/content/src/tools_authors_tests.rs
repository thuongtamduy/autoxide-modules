//! Test hồ sơ tác giả qua tool MCP (`tools_authors.rs`) và quyền theo nút tổ chức khi đổi thứ hiện ngay trên bài đã đăng
//! (chuyên mục / thẻ / tác giả của bài, hồ sơ tác giả, chuyên mục) — REST và MCP cùng luật. Chạy trên SQLite và
//! PostgreSQL như `tests.rs`.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{ALL, Tree, call as rest, entry, id, made, plant, publish};

const WRITERS: [&str; 3] = ["create_author", "update_author", "delete_author"];

/// Gọi tool, trả (có lỗi không, thân). Tool người gọi không có quyền thì core trả lỗi giao thức: coi như lỗi, thân rỗng.
async fn call(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    match client.call_tool(tool(&format!("content.{name}"), args)).await {
        Ok(answer) => {
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        }
        Err(_) => (true, Value::Null),
    }
}

/// Tool phải thành công, trả `data`.
async fn done(client: &McpClient, name: &str, args: Value) -> Value {
    let (error, answer) = call(client, name, args).await;
    assert!(!error, "{name}: {answer}");
    answer["data"].clone()
}

/// Tool phải thất bại với mã `code`.
async fn refused(client: &McpClient, name: &str, args: Value, code: &str) -> Value {
    let (error, problem) = call(client, name, args).await;
    assert!(error, "{name}: {problem}");
    assert_eq!(problem["code"], code, "{name}: {problem}");
    problem
}

/// `ada` có mọi quyền; `cam` đọc, viết, đăng (không `content.manage`); `bob` chỉ đọc.
#[tokio::test]
async fn tool_vong_doi_ho_so_tac_gia() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", 1, &ALL)
            .user("cam", 2, &["content.read", "content.write", "content.publish"])
            .user("bob", 3, &["content.read"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let ada = app.mcp("ada").await.unwrap();

        let author = done(
            &ada,
            "create_author",
            json!({"name": "Nguyễn Văn An", "bio": "Đầu bếp.", "user_id": Uuid::from_u128(7)}),
        )
        .await;
        assert_eq!(author["slug"], "nguyen-van-an");
        let (author_id, v0) = (id(&author), author["version"].clone());
        // Cùng dữ liệu với REST.
        let (_, read) = rest(&app, "GET", &format!("/authors/{author_id}"), "bob", None).await;
        assert_eq!(read["data"], author);

        // Thiếu `content.manage`: tool không hiện, gọi thẳng bị chặn, không đổi gì.
        for who in ["bob", "cam"] {
            let client = app.mcp(who).await.unwrap();
            let names: Vec<String> =
                client.list_all_tools().await.unwrap().iter().map(|t| t.name.to_string()).collect();
            assert!(names.contains(&"content.list_authors".to_owned()), "{who}");
            for name in WRITERS {
                assert!(!names.contains(&format!("content.{name}")), "{who} thấy {name}");
            }
            for (name, args) in [
                ("create_author", json!({"name": "Lậu"})),
                ("update_author", json!({"id": author_id, "version": "*", "name": "Lậu"})),
                ("delete_author", json!({"id": author_id, "version": "*"})),
            ] {
                assert!(call(&client, name, args).await.0, "{who} gọi được {name}");
            }
            client.cancel().await.unwrap();
        }
        let listed = done(&ada, "list_authors", json!({})).await;
        assert_eq!(listed, json!([author]));

        // Dữ liệu sai và trùng: cùng mã với REST.
        let wrong = refused(&ada, "create_author", json!({"name": " "}), "validation_failed").await;
        assert_eq!(wrong["errors"][0]["field"], "name");
        let same = json!({"name": "Nguyễn Văn An"});
        refused(&ada, "create_author", same, "content.author_conflict").await;

        // Sửa: phiên bản cũ bị từ chối, phiên bản rỗng là lỗi đầu vào, trường bỏ trống giữ nguyên.
        let change = |version: &Value| json!({"id": author_id, "version": version, "bio": "", "clear_user": true});
        let changed = done(&ada, "update_author", change(&v0)).await;
        assert_eq!(changed["name"], "Nguyễn Văn An");
        assert_eq!((&changed["bio"], &changed["user_id"]), (&json!(""), &Value::Null));
        assert_ne!(changed["version"], v0);
        refused(&ada, "update_author", change(&v0), "precondition_failed").await;
        refused(&ada, "update_author", change(&json!("")), "validation_failed").await;
        for (name, args) in [
            ("update_author", json!({"id": author_id, "name": "x"})),
            ("delete_author", json!({"id": author_id})),
        ] {
            assert!(call(&ada, name, args).await.0, "{name} thiếu `version`");
        }
        assert_eq!(done(&ada, "get_author", json!({"id": author_id})).await, changed);
        let both = json!({"id": author_id, "version": "*", "photo_file_id": Uuid::now_v7(), "clear_photo": true});
        refused(&ada, "update_author", both, "validation_failed").await;

        // Xoá: phiên bản cũ bị từ chối; xoá thì gỡ khỏi bài, bài ở lại; xoá lại là không có.
        let post = id(&entry(&app, "ada", None, "post", "Bài", "bai").await);
        let set = json!({"id": post, "version": "*", "author_ids": [author_id]});
        done(&ada, "set_entry_authors", set).await;
        let old = json!({"id": author_id, "version": v0});
        refused(&ada, "delete_author", old, "precondition_failed").await;
        let current = json!({"id": author_id, "version": changed["version"]});
        let deleted = done(&ada, "delete_author", current.clone()).await;
        assert_eq!(deleted["deleted"], author_id.as_str());
        refused(&ada, "delete_author", current, "content.author_not_found").await;
        let left = done(&ada, "get_entry_authors", json!({"id": post})).await;
        assert_eq!(left["authors"], json!([]));
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Khách này không sửa, xoá được hồ sơ tác giả của khách kia qua tool; hai khách dùng chung một slug được.
#[tokio::test]
async fn tool_ho_so_tac_gia_cach_ly_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", 1, &ALL)
            .user_in("own", "token-own", 1, &ALL)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let (mine, theirs) = (app.mcp(owner).await.unwrap(), app.mcp(other).await.unwrap());
            let name = format!("Riêng {owner}");
            let author =
                done(&mine, "create_author", json!({"name": name, "slug": name.len().to_string()}))
                    .await;
            let author_id = id(&author);
            for (name, args) in [
                ("get_author", json!({"id": author_id})),
                ("update_author", json!({"id": author_id, "version": "*", "name": "Lấn"})),
                ("delete_author", json!({"id": author_id, "version": "*"})),
            ] {
                refused(&theirs, name, args, "content.author_not_found").await;
            }
            assert_eq!(done(&theirs, "list_authors", json!({})).await, json!([]));
            // Slug giống hệt ở khách kia: không đụng nhau, không lộ là đã có.
            let twin =
                done(&theirs, "create_author", json!({"name": "Trùng", "slug": author["slug"]}))
                    .await;
            done(&theirs, "delete_author", json!({"id": twin["id"], "version": "*"})).await;
            assert_eq!(done(&mine, "list_authors", json!({})).await, json!([author]));
            done(&mine, "delete_author", json!({"id": author_id, "version": "*"})).await;
            mine.cancel().await.unwrap();
            theirs.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}

/// Cây gốc → A, B; A → A1. `mixed` đọc và viết ở nhánh A nhưng chỉ đăng và quản lý ở A1; `south` mọi quyền ở B; `boss`
/// toàn khách.
async fn branches(test: &TestDatabase) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let (a, b, a1) = (org(), org(), org());
    let grants = [
        ("content.read", a),
        ("content.write", a),
        ("content.publish", a1),
        ("content.manage", a1),
    ]
    .map(|(name, org)| (name.to_owned(), Grant::new(org, Scope::Subtree)));
    let app = TestApp::builder(test)
        .principal("mixed", Principal::with_grants(Uuid::from_u128(1), grants))
        .member("south", 2, b, &ALL.map(|name| (name, Scope::Subtree)))
        .user("boss", 3, &ALL)
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tree = plant(&app, a, b, a1).await;
    (app, tree)
}

/// Chuyên mục / thẻ / tác giả của bài ĐANG ĐĂNG đổi là hiện ngay, nên cần `content.publish` ở nút của bài — có ở nút
/// khác thì không tính. Đọc được bài mà thiếu quyền: 403; bài ngoài phạm vi đọc: 404.
#[tokio::test]
async fn doi_term_tac_gia_bai_da_dang_can_quyen_dang_dung_nut() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let tag = json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Chung", "slug": "chung"}]});
        let tag = id(&made(&app, "/terms", "boss", tag).await);
        let author = id(&made(&app, "/authors", "boss", json!({"name": "Chung"})).await);
        let at_a = id(&entry(&app, "boss", Some(tree.a), "post", "Ở A", "o-a").await);
        let at_a1 = id(&entry(&app, "boss", Some(tree.a1), "post", "Ở A1", "o-a1").await);
        let mixed = app.mcp("mixed").await.unwrap();
        let south = app.mcp("south").await.unwrap();
        let lists = [("terms", "term_ids", &tag), ("authors", "author_ids", &author)];

        // Bài nháp ở A: `content.write` là đủ.
        for (path, field, value) in lists {
            let uri = format!("/entries/{at_a}/{path}");
            let (status, answer) =
                rest(&app, "PUT", &uri, "mixed", Some(json!({ field: [value] }))).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        publish(&app, "boss", &at_a).await;
        publish(&app, "boss", &at_a1).await;
        let (_, before) = rest(&app, "GET", &format!("/entries/{at_a}"), "boss", None).await;
        for (path, field, value) in lists {
            let tool = format!("set_entry_{path}");
            // Bài đang đăng ở A: `mixed` chỉ đăng được ở A1.
            let uri = format!("/entries/{at_a}/{path}");
            let (status, problem) =
                rest(&app, "PUT", &uri, "mixed", Some(json!({ field: [] }))).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {problem}");
            assert_eq!(problem["code"], "org_out_of_scope", "{path}");
            let args = json!({"id": at_a, "version": "*", field: []});
            refused(&mixed, &tool, args.clone(), "org_out_of_scope").await;
            // Nhánh B không đọc được bài: như không có.
            let (status, problem) =
                rest(&app, "PUT", &uri, "south", Some(json!({ field: [] }))).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {problem}");
            refused(&south, &tool, args, "content.entry_not_found").await;
            // Bài đang đăng ở A1: có quyền đăng ở đó thì được, cả hai đường.
            let uri = format!("/entries/{at_a1}/{path}");
            let (status, answer) =
                rest(&app, "PUT", &uri, "mixed", Some(json!({ field: [value] }))).await;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
            done(&mixed, &tool, json!({"id": at_a1, "version": "*", field: []})).await;
        }
        // Bị từ chối thì không đổi gì.
        let (_, after) = rest(&app, "GET", &format!("/entries/{at_a}"), "boss", None).await;
        assert_eq!(after["data"]["version"], before["data"]["version"]);
        mixed.cancel().await.unwrap();
        south.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Hồ sơ tác giả và chuyên mục hiện trên mọi bài đã đăng: sửa / xoá cần `content.manage` ở đúng nút của chúng. Đọc
/// được mà thiếu quyền: 403; ngoài phạm vi đọc: 404. Danh sách chuyên mục gốc cũng theo phạm vi.
#[tokio::test]
async fn ho_so_tac_gia_va_chuyen_muc_can_quyen_quan_ly_dung_nut() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let mixed = app.mcp("mixed").await.unwrap();
        let south = app.mcp("south").await.unwrap();
        // Không nêu nút: vào nút duy nhất `mixed` quản lý; nêu nút ngoài phạm vi thì bị từ chối.
        let own = done(&mixed, "create_author", json!({"name": "Ở A1"})).await;
        assert_eq!(own["org_id"], json!(tree.a1.as_uuid()));
        let outside = json!({"name": "Lạc", "org_id": tree.a.as_uuid()});
        refused(&mixed, "create_author", outside, "org_out_of_scope").await;
        let new = json!({"name": "Ở A", "org_id": tree.a.as_uuid()});
        let author = id(&made(&app, "/authors", "boss", new).await);
        let category = json!({
            "kind": "category",
            "org_id": tree.a.as_uuid(),
            "translations": [{"locale": "vi", "name": "Ở A", "slug": "o-a"}],
        });
        let category = id(&made(&app, "/terms", "boss", category).await);

        let (rename_author, rename_term) =
            (json!({"name": "x"}), json!({"translations": [{"locale": "vi", "name": "x"}]}));
        for (method, uri, body) in [
            ("PATCH", format!("/authors/{author}"), Some(rename_author)),
            ("DELETE", format!("/authors/{author}"), None),
            ("PATCH", format!("/terms/{category}"), Some(rename_term)),
            ("DELETE", format!("/terms/{category}"), None),
        ] {
            let (status, problem) = rest(&app, method, &uri, "mixed", body.clone()).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {problem}");
            assert_eq!(problem["code"], "org_out_of_scope", "{method} {uri}");
            let (status, problem) = rest(&app, method, &uri, "south", body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {problem}");
            let missing = if uri.starts_with("/authors") { "author" } else { "term" };
            let code = format!("content.{missing}_not_found");
            assert_eq!(problem["code"], code.as_str(), "{method} {uri}");
        }
        for (name, args) in [
            ("update_author", json!({"id": author, "version": "*", "name": "x"})),
            ("delete_author", json!({"id": author, "version": "*"})),
        ] {
            refused(&mixed, name, args.clone(), "org_out_of_scope").await;
            refused(&south, name, args, "content.author_not_found").await;
        }
        let (_, still) = rest(&app, "GET", &format!("/authors/{author}"), "mixed", None).await;
        assert_eq!(still["data"]["name"], "Ở A");

        let (_, roots) = rest(&app, "GET", "/terms?root=true", "mixed", None).await;
        assert_eq!(roots["data"][0]["id"], category.as_str());
        let (_, roots) = rest(&app, "GET", "/terms?root=true", "south", None).await;
        assert_eq!(roots["data"], json!([]));
        assert_eq!(done(&south, "list_terms", json!({"root": true})).await, json!([]));

        // Chuyên mục ở nhánh B dưới cha của nút gốc (người của B không xem được cha): không phải chuyên mục gốc, nhưng
        // vẫn có trong danh sách chuyên mục.
        let named = |slug: &str| json!([{"locale": "vi", "name": slug, "slug": slug}]);
        let top = json!({"kind": "category", "translations": named("goc")});
        let top = id(&made(&app, "/terms", "boss", top).await);
        let child = json!({"kind": "category", "parent_id": top, "translations": named("con-b")});
        let child = id(&made(&app, "/terms", "south", child).await);
        assert_eq!(done(&south, "list_terms", json!({"root": true})).await, json!([]));
        let (_, all) = rest(&app, "GET", "/terms?kind=category", "south", None).await;
        assert_eq!(all["data"].as_array().unwrap().len(), 1, "{all}");
        assert_eq!(
            (&all["data"][0]["id"], &all["data"][0]["parent_id"]),
            (&json!(child), &json!(top))
        );

        // Ở A1 thì `mixed` quản lý được.
        let own = json!({"id": own["id"], "version": own["version"]});
        done(&mixed, "delete_author", own).await;
        mixed.cancel().await.unwrap();
        south.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Người có `content.write` mà không có `content.read`: đặt chuyên mục / tác giả trả đúng kết quả đã ghi — không ghi
/// xong rồi mới báo lỗi vì đọc lại. Danh sách trả về đúng thứ tự, đủ bản dịch, như khi đọc.
#[tokio::test]
async fn dat_danh_sach_khong_can_quyen_doc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("ada", 1, &ALL)
            .user("writer", 2, &["content.write"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mut tags = Vec::new();
        for slug in ["mot", "hai"] {
            let texts = json!([
                {"locale": "vi", "name": slug, "slug": slug},
                {"locale": "en", "name": slug, "slug": slug},
            ]);
            let tag = json!({"kind": "tag", "translations": texts});
            tags.insert(0, id(&made(&app, "/terms", "ada", tag).await));
        }
        let author = id(&made(&app, "/authors", "ada", json!({"name": "An"})).await);
        let post = id(&entry(&app, "ada", None, "post", "Bài", "bai").await);
        for (path, body) in
            [("terms", json!({"term_ids": tags})), ("authors", json!({"author_ids": [author]}))]
        {
            let uri = format!("/entries/{post}/{path}");
            let (status, set) = rest(&app, "PUT", &uri, "writer", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{path}: {set}");
            let (_, read) = rest(&app, "GET", &uri, "ada", None).await;
            assert_eq!(set["data"], read["data"], "{path}");
            assert_eq!(rest(&app, "GET", &uri, "writer", None).await.0, StatusCode::FORBIDDEN);
        }
    })
    .await
    .unwrap();
}

/// Tác giả của nút trên gắn được vào bài khi biết id (hiện trên website như mọi tác giả), nhưng tài khoản đứng sau hồ sơ
/// chỉ hiện với người đọc được hồ sơ — ở lệnh đặt lẫn lệnh đọc, qua REST lẫn tool.
#[tokio::test]
async fn tai_khoan_cua_tac_gia_nut_tren_khong_lo() {
    TestDatabase::run(async |test| {
        let (app, tree) = branches(test).await;
        let profile = |name: &str, account: u128, org: OrgId| {
            json!({"name": name, "user_id": Uuid::from_u128(account), "org_id": org.as_uuid()})
        };
        let above =
            id(&made(&app, "/authors", "boss", profile("Trên", 0xa1, tree.root)).await);
        let near = id(&made(&app, "/authors", "boss", profile("Gần", 0xa2, tree.a)).await);
        let post = id(&entry(&app, "mixed", Some(tree.a1), "post", "Bài", "bai").await);
        // `mixed` không mở được hồ sơ của nút gốc.
        let hidden = rest(&app, "GET", &format!("/authors/{above}"), "mixed", None).await;
        assert_eq!(hidden.0, StatusCode::NOT_FOUND);

        let check = |place: &str, authors: &Value, sees_above: bool| {
            let expected = if sees_above { json!(Uuid::from_u128(0xa1)) } else { Value::Null };
            assert_eq!(authors[0]["name"], "Trên", "{place}: {authors}");
            assert!(authors[0].get("user_id").is_some(), "{place}: trường vẫn có, giá trị `null`");
            assert_eq!(authors[0]["user_id"], expected, "{place}: {authors}");
            assert_eq!(authors[1]["user_id"], json!(Uuid::from_u128(0xa2)), "{place}: {authors}");
        };
        let uri = format!("/entries/{post}/authors");
        let both = json!({"author_ids": [above, near]});
        let (status, set) = rest(&app, "PUT", &uri, "mixed", Some(both.clone())).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        check("REST đặt", &set["data"], false);
        let (_, read) = rest(&app, "GET", &uri, "mixed", None).await;
        check("REST đọc", &read["data"], false);
        let mixed = app.mcp("mixed").await.unwrap();
        let args = json!({"id": post, "version": "*", "author_ids": [above, near]});
        let set = done(&mixed, "set_entry_authors", args).await;
        check("tool đặt", &set["authors"], false);
        let read = done(&mixed, "get_entry_authors", json!({"id": post})).await;
        check("tool đọc", &read["authors"], false);
        mixed.cancel().await.unwrap();

        // Người đọc được mọi nút vẫn thấy đủ.
        let (_, read) = rest(&app, "GET", &uri, "boss", None).await;
        check("toàn khách", &read["data"], true);
    })
    .await
    .unwrap();
}
