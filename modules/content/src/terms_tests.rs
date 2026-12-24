//! Test chuyên mục và thẻ, trên database `TEST_DATABASE_URL` chọn (SQLite hay PostgreSQL), qua REST và MCP thật.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::Outbox;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::addresses::AddressBook;
use crate::terms::{EntryTerm, NewTerm, TermKind, TermService, TextInput};

const MANAGER: [&str; 4] = ["content.read", "content.write", "content.delete", "content.manage"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền; `bob` chỉ đọc; `cam` đọc và viết bài nhưng không quản lý term.
async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .setting("APP_CONTENT_LOCALES", "vi,en,fr")
        .user("ada", ADA, &MANAGER)
        .user("bob", BOB, &["content.read"])
        .user("cam", CAM, &["content.read", "content.write"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn make_term(app: &TestApp, token: &str, body: Value) -> (StatusCode, Value) {
    let answer = app
        .post("/api/v1/content/terms")
        .token(token)
        .header("accept-language", "vi")
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// Tạo chuyên mục (một ngôn ngữ `vi`), trả id.
async fn category(app: &TestApp, name: &str, parent: Option<&str>) -> String {
    let body = json!({"kind": "category", "parent_id": parent,
        "translations": [{"locale": "vi", "name": name}]});
    let (status, created) = make_term(app, "ada", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

async fn make_entry(app: &TestApp, title: &str) -> String {
    let answer = app
        .post("/api/v1/content/entries")
        .token("ada")
        .json(json!({"kind": "post", "locale": "vi", "title": title}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

async fn move_to(app: &TestApp, id: &str, parent: Option<&str>) -> (StatusCode, Value) {
    let answer = app
        .post(&format!("/api/v1/content/terms/{id}/move"))
        .token("ada")
        .header("if-match", "*")
        .header("accept-language", "vi")
        .json(json!({"parent_id": parent}))
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

async fn set_terms(app: &TestApp, entry: &str, ids: &[&str]) -> (StatusCode, Value) {
    let answer = app
        .put(&format!("/api/v1/content/entries/{entry}/terms"))
        .token("ada")
        .header("if-match", "*")
        .header("accept-language", "vi")
        .json(json!({"term_ids": ids}))
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

fn ids_of(terms: &Value) -> Vec<String> {
    terms["data"]["terms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|term| term["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn tao_xem_sua_xoa_term_theo_ngon_ngu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, created) = make_term(
            &app,
            "ada",
            json!({"kind": "category", "translations": [
                {"locale": "vi", "name": "Du lịch", "description": "Chuyện đi đây đó"},
                {"locale": "en", "name": "Travel", "slug": "trips"}]}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let term = &created["data"];
        assert_eq!(term["kind"], "category");
        assert_eq!(term["parent_id"], Value::Null);
        // Sắp theo ngôn ngữ; slug làm từ tên khi không gửi.
        assert_eq!(term["translations"][0]["locale"], "en");
        assert_eq!(term["translations"][0]["slug"], "trips");
        assert_eq!(term["translations"][1]["slug"], "du-lich");
        let id = term["id"].as_str().unwrap();
        let uri = format!("/api/v1/content/terms/{id}");

        let read = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(read.status_code(), StatusCode::OK);
        let etag = read.header("etag").to_owned();
        assert_eq!(etag, format!("\"{}\"", read.json()["data"]["version"].as_str().unwrap()));

        // Sửa thiếu `If-Match`: 428. Đúng phiên bản: thêm ngôn ngữ, đổi tên (slug giữ), bỏ ngôn ngữ.
        let change = json!({"translations": [
            {"locale": "vi", "name": "Du lịch & khám phá"},
            {"locale": "fr", "name": "Voyage"}], "remove_locales": ["en"]});
        let missing = app.patch(&uri).token("ada").json(change.clone()).send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::PRECONDITION_REQUIRED);
        let edited = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(change)
            .send()
            .await
            .unwrap();
        assert_eq!(edited.status_code(), StatusCode::OK, "{}", edited.json());
        let texts = edited.json()["data"]["translations"].clone();
        assert_eq!(texts.as_array().unwrap().len(), 2, "{texts}");
        assert_eq!(texts[0]["locale"], "fr");
        assert_eq!(texts[0]["slug"], "voyage");
        assert_eq!(texts[1]["name"], "Du lịch & khám phá");
        assert_eq!(texts[1]["slug"], "du-lich");
        assert_eq!(texts[1]["description"], "Chuyện đi đây đó");

        // Phiên bản cũ: 412. Không để term trống ngôn ngữ: 422.
        let stale = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"remove_locales": ["fr"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);
        let empty = app
            .patch(&uri)
            .token("ada")
            .header("if-match", "*")
            .json(json!({"remove_locales": ["fr", "vi"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(empty.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

        // Xoá không cần `If-Match`; sau đó 404.
        let deleted = app.delete(&uri).token("ada").send().await.unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        let gone = app.get(&uri).token("ada").header("accept-language", "vi").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(gone.json()["code"], "content.term_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kiem_quyen_va_du_lieu_sai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Mới"}]});
        // Tạo cần `content.manage`: `bob` (chỉ đọc) và `cam` (đọc + viết) đều bị từ chối.
        for token in ["bob", "cam"] {
            let (status, problem) = make_term(&app, token, body.clone()).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        }
        let (status, created) = make_term(&app, "ada", body).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let uri = format!("/api/v1/content/terms/{}", created["data"]["id"].as_str().unwrap());
        let refused = app.delete(&uri).token("cam").send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        let anonymous = app.get("/api/v1/content/terms").send().await.unwrap();
        assert_eq!(anonymous.status_code(), StatusCode::UNAUTHORIZED);

        // Mọi lỗi của dữ liệu vào báo một lần; thẻ không có cha; chuyên mục cha không có.
        let (status, problem) = make_term(
            &app,
            "ada",
            json!({"kind": "tag", "parent_id": Uuid::now_v7(), "translations": [
                {"locale": "Tiếng Việt", "name": " ", "slug": "Sai Slug"}]}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap())
            .collect();
        assert_eq!(
            fields,
            ["translations.locale", "translations.name", "translations.slug", "parent_id"],
            "{problem}"
        );
        let (status, _) = make_term(&app, "ada", json!({"kind": "tag", "translations": []})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, problem) = make_term(
            &app,
            "ada",
            json!({"kind": "category", "parent_id": Uuid::now_v7(),
                "translations": [{"locale": "vi", "name": "Mồ côi"}]}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"][0]["field"], "parent_id");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_sach_phan_trang_va_loc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = category(&app, "Gốc", None).await;
        let child = category(&app, "Con", Some(&root)).await;
        let (status, tag) = make_term(
            &app,
            "ada",
            json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Hot"}]}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{tag}");

        // Mới nhất trước, hai term một trang, theo `next_cursor` tới hết.
        let mut names = Vec::new();
        let mut uri = "/api/v1/content/terms?limit=2".to_owned();
        loop {
            let page = app.get(&uri).token("bob").send().await.unwrap();
            assert_eq!(page.status_code(), StatusCode::OK, "{}", page.json());
            let page = page.json();
            for term in page["data"].as_array().unwrap() {
                names.push(term["translations"][0]["name"].as_str().unwrap().to_owned());
            }
            match page["pagination"]["next_cursor"].as_str() {
                Some(cursor) => uri = format!("/api/v1/content/terms?limit=2&cursor={cursor}"),
                None => break,
            }
        }
        assert_eq!(names, ["Hot", "Con", "Gốc"]);

        let tags = app.get("/api/v1/content/terms?kind=tag").token("bob").send().await.unwrap();
        assert_eq!(tags.json()["data"].as_array().unwrap().len(), 1);
        let uri = format!("/api/v1/content/terms?parent_id={root}");
        let children = app.get(&uri).token("bob").send().await.unwrap();
        let children = children.json();
        assert_eq!(children["data"].as_array().unwrap().len(), 1);
        assert_eq!(children["data"][0]["id"], child);
        // Chuyên mục gốc: không gồm chuyên mục con lẫn thẻ (thẻ cũng không có cha). `root=false` như không gửi.
        let second = category(&app, "Gốc hai", None).await;
        let ids = |page: &Value| -> Vec<String> {
            let rows = page["data"].as_array().unwrap();
            rows.iter().map(|term| term["id"].as_str().unwrap().to_owned()).collect()
        };
        for uri in ["terms?root=true", "terms?root=true&kind=category"] {
            let roots = app.get(&format!("/api/v1/content/{uri}")).token("bob").send().await;
            assert_eq!(ids(&roots.unwrap().json()), [second.clone(), root.clone()], "{uri}");
        }
        let page = app.get("/api/v1/content/terms?root=true&limit=1").token("bob").send().await;
        let page = page.unwrap().json();
        assert_eq!(ids(&page), [second.as_str()]);
        let cursor = page["pagination"]["next_cursor"].as_str().unwrap();
        let uri = format!("/api/v1/content/terms?root=true&limit=1&cursor={cursor}");
        let page = app.get(&uri).token("bob").send().await.unwrap().json();
        assert_eq!(ids(&page), [root.as_str()]);
        assert!(page["pagination"]["next_cursor"].is_null(), "{page}");
        let all = app.get("/api/v1/content/terms?root=false").token("bob").send().await.unwrap();
        assert_eq!(ids(&all.json()).len(), 4);
        // Bộ lọc tự mâu thuẫn: 422, không phải danh sách rỗng.
        for uri in [format!("terms?root=true&parent_id={root}"), "terms?root=true&kind=tag".into()]
        {
            let answer =
                app.get(&format!("/api/v1/content/{uri}")).token("bob").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
            assert_eq!(answer.json()["errors"][0]["field"], "root", "{uri}");
        }
        // Tool MCP: cùng bộ lọc, cùng lỗi.
        let bob = app.mcp("bob").await.unwrap();
        let listed =
            bob.call_tool(tool("content.list_terms", json!({"root": true}))).await.unwrap();
        assert_eq!(ids(&listed.structured_content.unwrap()), [second, root.clone()]);
        for args in [json!({"root": true, "parent_id": root}), json!({"root": true, "kind": "tag"})]
        {
            let refused = bob.call_tool(tool("content.list_terms", args)).await.unwrap();
            assert_eq!(refused.is_error, Some(true));
            assert_eq!(refused.structured_content.unwrap()["errors"][0]["field"], "root");
        }
        bob.cancel().await.unwrap();
        let wrong = app.get("/api/v1/content/terms?kind=video").token("bob").send().await.unwrap();
        assert!(wrong.status_code().is_client_error(), "{}", wrong.status_code());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cay_chuyen_muc_chan_vong_va_do_sau() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Chuỗi 5 cấp: được; cấp thứ 6: 409.
        let mut chain = vec![category(&app, "Cấp 1", None).await];
        for level in 2..=5 {
            let parent = chain.last().unwrap().clone();
            chain.push(category(&app, &format!("Cấp {level}"), Some(&parent)).await);
        }
        let body = json!({"kind": "category", "parent_id": chain[4],
            "translations": [{"locale": "vi", "name": "Cấp 6"}]});
        let (status, problem) = make_term(&app, "ada", body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.term_too_deep");

        // Vòng: đặt cấp 1 dưới cấp 5, hay dưới chính nó.
        let (status, problem) = move_to(&app, &chain[0], Some(&chain[4])).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.term_cycle");
        let (status, problem) = move_to(&app, &chain[2], Some(&chain[2])).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("content.term_cycle"))
        );

        // Đổi nhánh quá sâu: chuyển nhánh 2 cấp (cấp 4-5) dưới cấp 3 → 3 + 2 = 5 cấp được; chuyển cả nhánh từ cấp 2
        // (4 cấp) dưới cấp 3 của một chuỗi khác thì vượt.
        let other = category(&app, "Khác 1", None).await;
        let other2 = category(&app, "Khác 2", Some(&other)).await;
        let (status, problem) = move_to(&app, &chain[1], Some(&other2)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.term_too_deep");
        let (status, moved) = move_to(&app, &chain[3], Some(&other2)).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(moved["data"]["parent_id"], other2);
        // Lên gốc.
        let (status, moved) = move_to(&app, &chain[3], None).await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(moved["data"]["parent_id"], Value::Null);

        // Cha là thẻ, hay chuyển thẻ: 422.
        let (_, tag) = make_term(
            &app,
            "ada",
            json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Thẻ"}]}),
        )
        .await;
        let tag = tag["data"]["id"].as_str().unwrap().to_owned();
        let (status, _) = move_to(&app, &other, Some(&tag)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = move_to(&app, &tag, Some(&other)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Còn chuyên mục con: không xoá được.
        let refused = app
            .delete(&format!("/api/v1/content/terms/{other}"))
            .token("ada")
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::CONFLICT);
        assert_eq!(refused.json()["code"], "content.term_has_children");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gan_term_vao_bai_giu_thu_tu_va_xoa_term_go_lien_ket() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let main = category(&app, "Chính", None).await;
        let second = category(&app, "Phụ", None).await;
        let (_, tag) = make_term(
            &app,
            "ada",
            json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Thẻ"}]}),
        )
        .await;
        let tag = tag["data"]["id"].as_str().unwrap().to_owned();
        let entry = make_entry(&app, "Bài có term").await;
        let uri = format!("/api/v1/content/entries/{entry}/terms");

        // `cam` (có `content.write`, không có `content.manage`) gắn được; `bob` thì không.
        let by_cam = app
            .put(&uri)
            .token("cam")
            .header("if-match", "*")
            .json(json!({"term_ids": [second, main, tag]}))
            .send()
            .await
            .unwrap();
        assert_eq!(by_cam.status_code(), StatusCode::OK, "{}", by_cam.json());
        assert_eq!(ids_of(&by_cam.json()), [second.clone(), main.clone(), tag.clone()]);
        let by_bob = app.put(&uri).token("bob").json(json!({"term_ids": []})).send().await.unwrap();
        assert_eq!(by_bob.status_code(), StatusCode::FORBIDDEN);

        // Đặt lại: thay hẳn, thứ tự mới.
        let (status, set) = set_terms(&app, &entry, &[main.as_str(), tag.as_str()]).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let read = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(ids_of(&read.json()), [main.clone(), tag.clone()]);

        // Term không có / trùng / mục không có: lỗi rõ.
        let (status, problem) =
            set_terms(&app, &entry, &[Uuid::now_v7().to_string().as_str()]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "term_ids");
        let (status, _) = set_terms(&app, &entry, &[main.as_str(), main.as_str()]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, problem) = set_terms(&app, &Uuid::now_v7().to_string(), &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(problem["code"], "content.entry_not_found");
        // Lỗi không làm mất danh sách cũ.
        let read = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(ids_of(&read.json()), [main.clone(), tag.clone()]);

        // Xoá thẻ đang gắn: gỡ khỏi bài, bài còn nguyên.
        let deleted =
            app.delete(&format!("/api/v1/content/terms/{tag}")).token("ada").send().await.unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        let read = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(ids_of(&read.json()), std::slice::from_ref(&main));

        // Xoá bài: dòng nối cũng đi.
        let removed = app
            .delete(&format!("/api/v1/content/entries/{entry}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        let left = autoxide_testkit::all_tenants(app.database())
            .read()
            .find::<EntryTerm>()
            .count()
            .await
            .unwrap();
        assert_eq!(left, 0);
    })
    .await
    .unwrap();
}

/// Mười request cùng tạo một slug: unique index chỉ cho một term qua, chín còn lại 409.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_slug_cung_luc_chi_mot_term() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let attempts: Vec<_> = (0..10)
            .map(|_| {
                let app = app.clone();
                tokio::spawn(async move {
                    let body = json!({"kind": "tag", "translations": [
                        {"locale": "vi", "name": "Cùng lúc"}]});
                    make_term(&app, "ada", body).await
                })
            })
            .collect();
        let mut created = 0;
        for attempt in attempts {
            let (status, problem) = attempt.await.unwrap();
            match status {
                StatusCode::CREATED => created += 1,
                status => {
                    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
                    assert_eq!(problem["code"], "content.term_slug_taken");
                }
            }
        }
        assert_eq!(created, 1);
        let all = app.get("/api/v1/content/terms").token("bob").send().await.unwrap();
        assert_eq!(all.json()["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

/// Hai chuyên mục chuyển vào nhau cùng lúc: nhiều nhất một lần qua, cây không bao giờ có vòng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chuyen_vao_nhau_cung_luc_khong_tao_vong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let principal = Principal::new(Uuid::from_u128(ADA), MANAGER.map(str::to_owned));
        let service = Arc::new(TermService::new(
            Outbox::standalone("content", crate::terms::events()),
            AddressBook::plain(None),
        ));
        let mut ids = Vec::new();
        for name in ["A", "B"] {
            let new = NewTerm {
                org_id: None,
                kind: TermKind::Category,
                parent_id: None,
                texts: vec![TextInput {
                    locale: "vi".to_owned(),
                    name: name.to_owned(),
                    slug: None,
                    description: None,
                    ai_label: None,
                }],
            };
            ids.push(service.create(&tenant, &principal, new).await.unwrap().term.id);
        }
        let attempts: Vec<_> = [(ids[0], ids[1]), (ids[1], ids[0])]
            .into_iter()
            .map(|(id, parent)| {
                let (service, tenant, principal) =
                    (service.clone(), tenant.clone(), principal.clone());
                tokio::spawn(async move {
                    service.move_term(&tenant, &principal, id, Some(parent), None).await
                })
            })
            .collect();
        let mut won = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(_) => won += 1,
                Err(error) => assert_eq!(error.code(), "content.term_cycle"),
            }
        }
        assert_eq!(won, 1);
        let a = service
            .get(&tenant, &Principal::with_all_permissions(Uuid::nil()), ids[0])
            .await
            .unwrap()
            .term
            .parent_id;
        let b = service
            .get(&tenant, &Principal::with_all_permissions(Uuid::nil()), ids[1])
            .await
            .unwrap()
            .term
            .parent_id;
        assert!(a.is_none() || b.is_none(), "vòng: {a:?} {b:?}");
    })
    .await
    .unwrap();
}

/// REST và MCP dùng chung service: tạo qua REST, đọc qua tool, cùng dạng.
#[tokio::test]
async fn tool_mcp_doc_cung_du_lieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let id = category(&app, "MCP", None).await;
        let bob = app.mcp("bob").await.unwrap();
        let listed = bob.call_tool(tool("content.list_terms", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"][0]["id"], id);
        assert!(listed["pagination"].is_object(), "{listed}");
        let one = bob.call_tool(tool("content.get_term", json!({"id": id}))).await.unwrap();
        let one = one.structured_content.unwrap();
        assert_eq!(one["data"]["translations"][0]["name"], "MCP", "{one}");
        bob.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Hai khách (một ở database chung, một ở database riêng), cùng id người dùng: không khách nào thấy term của khách
/// kia, và slug trùng giữa hai khách không đụng nhau.
#[tokio::test]
async fn khach_khong_thay_term_cua_nhau() {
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
            let marker = format!("LEAK-{owner}");
            let (status, created) = make_term(
                &app,
                owner,
                json!({"kind": "category", "translations": [{"locale": "vi", "name": marker, "slug": "chung"}]}),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();

            let leaks = leak_check(&app, other, &marker, &[("id", id.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let uri = format!("/api/v1/content/terms/{id}");
            let removed = app.delete(&uri).token(other).send().await.unwrap();
            assert_eq!(removed.status_code(), StatusCode::NOT_FOUND);
            // Khách kia không gắn được term này vào bài của mình, không chuyển nó, không thấy nó trong danh sách.
            let moved = app
                .post(&format!("{uri}/move"))
                .token(other)
                .header("if-match", "*")
                .json(json!({"parent_id": null}))
                .send()
                .await
                .unwrap();
            assert_eq!(moved.status_code(), StatusCode::NOT_FOUND);
            let entry = app
                .post("/api/v1/content/entries")
                .token(other)
                .json(json!({"kind": "post", "locale": "vi", "title": "Của khách kia"}))
                .send()
                .await
                .unwrap();
            let entry_id = entry.json()["data"]["id"].as_str().unwrap().to_owned();
            let attached = app
                .put(&format!("/api/v1/content/entries/{entry_id}/terms"))
                .token(other)
                .header("if-match", "*")
                .json(json!({"term_ids": [id]}))
                .send()
                .await
                .unwrap();
            assert_eq!(attached.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
            let mine = app.get(&uri).token(owner).send().await.unwrap();
            assert_eq!(mine.json()["data"]["translations"][0]["name"], marker);
        }
    })
    .await
    .unwrap();
}

/// Xoá term cùng lúc với gắn term vào bài: kết quả nào cũng hợp lệ (gắn xong rồi xoá, hay xoá xong thì gắn báo 422),
/// nhưng không bao giờ còn dòng nối trỏ tới term đã xoá.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_term_cung_luc_gan_term_khong_con_dong_mo_coi() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        for round in 0..5 {
            let term = category(&app, &format!("Vòng {round}"), None).await;
            let entry = make_entry(&app, &format!("Bài {round}")).await;
            let attach = {
                let (app, entry, term) = (app.clone(), entry.clone(), term.clone());
                tokio::spawn(async move { set_terms(&app, &entry, &[term.as_str()]).await.0 })
            };
            let remove = {
                let (app, term) = (app.clone(), term.clone());
                tokio::spawn(async move {
                    app.delete(&format!("/api/v1/content/terms/{term}"))
                        .token("ada")
                        .send()
                        .await
                        .unwrap()
                        .status_code()
                })
            };
            let attached = attach.await.unwrap();
            assert!(
                attached == StatusCode::OK || attached == StatusCode::UNPROCESSABLE_ENTITY,
                "{attached}"
            );
            assert_eq!(remove.await.unwrap(), StatusCode::NO_CONTENT);
            let term_id = Uuid::parse_str(&term).unwrap();
            let orphans = autoxide_testkit::all_tenants(app.database())
                .read()
                .find::<EntryTerm>()
                .filter(EntryTerm::TERM_ID.eq(term_id))
                .count()
                .await
                .unwrap();
            assert_eq!(orphans, 0, "vòng {round}");
        }
    })
    .await
    .unwrap();
}

/// Sửa term trùng slug của term khác: 409; hai người sửa cùng phiên bản: đúng một người thắng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sua_term_trung_slug_va_sua_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let first = category(&app, "Một", None).await;
        let second = category(&app, "Hai", None).await;
        let uri = format!("/api/v1/content/terms/{second}");
        let clash = app
            .patch(&uri)
            .token("ada")
            .header("if-match", "*")
            .header("accept-language", "vi")
            .json(json!({"translations": [{"locale": "vi", "name": "Hai", "slug": "mot"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(clash.status_code(), StatusCode::CONFLICT, "{}", clash.json());
        assert_eq!(clash.json()["code"], "content.term_slug_taken");
        // Term không đổi sau lần sửa lỗi.
        let kept = app.get(&uri).token("ada").send().await.unwrap();
        assert_eq!(kept.json()["data"]["translations"][0]["slug"], "hai");
        let etag = kept.header("etag").to_owned();

        // Cùng `If-Match`: sửa tên (PATCH) và chuyển cha (move) tranh nhau; đúng một bên thắng.
        let patch = {
            let (app, uri, etag) = (app.clone(), uri.clone(), etag.clone());
            tokio::spawn(async move {
                app.patch(&uri)
                    .token("ada")
                    .header("if-match", &etag)
                    .json(json!({"translations": [{"locale": "vi", "name": "Hai mới"}]}))
                    .send()
                    .await
                    .unwrap()
                    .status_code()
            })
        };
        let moved = {
            let (app, first, second, etag) =
                (app.clone(), first.clone(), second.clone(), etag.clone());
            tokio::spawn(async move {
                app.post(&format!("/api/v1/content/terms/{second}/move"))
                    .token("ada")
                    .header("if-match", &etag)
                    .json(json!({"parent_id": first}))
                    .send()
                    .await
                    .unwrap()
                    .status_code()
            })
        };
        let results = [patch.await.unwrap(), moved.await.unwrap()];
        let won = results.iter().filter(|status| **status == StatusCode::OK).count();
        assert_eq!(won, 1, "{results:?}");
        assert!(results.contains(&StatusCode::PRECONDITION_FAILED), "{results:?}");
    })
    .await
    .unwrap();
}
