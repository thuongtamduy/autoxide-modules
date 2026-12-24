//! Test bản dịch: tạo (chép nội dung, ngôn ngữ cho phép, slug theo luật tạo mục), trùng ngôn ngữ trong nhóm (cả đồng
//! thời), trang con nằm dưới bản dịch của trang cha, gỡ khỏi nhóm / xoá một bản mà nhóm còn lại không vỡ, quyền, tool
//! MCP, `content::api`, cách ly khách. Chạy trên SQLite và PostgreSQL như mọi test của module.

use std::sync::Arc;

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Content;
use crate::tests::{create, events};

const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// Ba ngôn ngữ cho phép (`vi`, `en`, `ja`). `ada` có mọi quyền; `cam` đọc, viết, xoá nhưng không đăng; `bob` chỉ đọc.
async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .setting("APP_CONTENT_LOCALES", "vi,en,ja")
        .user("ada", ADA, &PUBLISHER)
        .user("bob", BOB, &["content.read"])
        .user("cam", CAM, &["content.read", "content.write", "content.delete"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Một mục tiếng Việt của `ada`; trả dữ liệu của nó.
async fn entry(app: &TestApp, body: Value) -> Value {
    let (status, created) = create(app, "ada", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"].clone()
}

fn id_of(data: &Value) -> String {
    data["id"].as_str().unwrap().to_owned()
}

fn etag_of(data: &Value) -> String {
    format!("\"{}\"", data["version"].as_str().unwrap())
}

/// `POST /entries/{id}/translations`.
async fn translate(app: &TestApp, token: &str, id: &str, body: Value) -> (StatusCode, Value) {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/translations"))
        .token(token)
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// Ngôn ngữ các bản trong nhóm của `id`, sắp xếp (đi hết các trang, mỗi trang 1 mục để thử keyset).
async fn group_locales(app: &TestApp, id: &str) -> Vec<String> {
    let mut locales = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut uri = format!("/api/v1/content/entries/{id}/translations?limit=1");
        if let Some(cursor) = &cursor {
            uri.push_str(&format!("&cursor={cursor}"));
        }
        let answer = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        let page = answer.json();
        for item in page["data"].as_array().unwrap() {
            locales.push(item["locale"].as_str().unwrap().to_owned());
        }
        match page["pagination"]["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    locales.sort();
    locales
}

async fn get(app: &TestApp, id: &str) -> Value {
    let answer =
        app.get(&format!("/api/v1/content/entries/{id}")).token("ada").send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK);
    answer.json()["data"].clone()
}

/// `POST /entries/{id}/<action>` với `If-Match`.
async fn act(
    app: &TestApp,
    token: &str,
    id: &str,
    action: &str,
    if_match: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = app.post(&format!("/api/v1/content/entries/{id}/{action}")).token(token);
    if let Some(version) = if_match {
        request = request.header("if-match", version);
    }
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.json())
}

#[tokio::test]
async fn tao_ban_dich_chep_noi_dung_cung_nhom() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "Xin chào Đà Lạt"}]}]});
        let source = entry(
            &app,
            json!({"kind": "post", "locale": "vi", "title": "Đà Lạt", "excerpt": "Tóm tắt", "body": body}),
        )
        .await;
        let source_id = id_of(&source);
        let group = source["translation_group_id"].as_str().unwrap().to_owned();

        // Không gửi gì ngoài ngôn ngữ: chép tiêu đề, tóm tắt, thân bài; slug làm từ tiêu đề; nháp; cùng nhóm.
        let (status, made) = translate(&app, "cam", &source_id, json!({"locale": "en"})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let made = &made["data"];
        assert_eq!(made["locale"], "en");
        assert_eq!(made["title"], "Đà Lạt");
        assert_eq!(made["slug"], "da-lat");
        assert_eq!(made["excerpt"], "Tóm tắt");
        assert_eq!(made["body"], body);
        assert_eq!(made["word_count"], source["word_count"]);
        assert_eq!(made["status"], "draft");
        assert_eq!(made["translation_group_id"], group);
        assert_ne!(made["id"], source["id"]);
        assert_eq!(made["created_by"], Uuid::from_u128(CAM).to_string());
        // Như mọi mục mới: một bản lưu `created` (lịch sử của bản dịch là của riêng nó).
        let saved = app
            .get(&format!("/api/v1/content/entries/{}/revisions", made["id"].as_str().unwrap()))
            .token("bob")
            .send()
            .await
            .unwrap();
        assert_eq!(saved.status_code(), StatusCode::OK, "{}", saved.json());
        let saved = saved.json();
        assert_eq!(saved["data"].as_array().unwrap().len(), 1, "{saved}");
        assert_eq!(saved["data"][0]["reason"], "created", "{saved}");

        // Gửi bản đã dịch: thay trường đó; slug tự sinh trùng thì thêm hậu tố như khi tạo mục.
        entry(&app, json!({"kind": "post", "locale": "ja", "title": "Kyoto", "slug": "kyoto"})).await;
        let (status, ja) = translate(
            &app,
            "ada",
            &source_id,
            json!({"locale": "ja", "title": "Kyoto", "excerpt": "", "body": null}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{ja}");
        assert_eq!(ja["data"]["slug"], "kyoto-2");
        assert_eq!(ja["data"]["excerpt"], "");
        // `body: null` như bỏ trống: chép thân bài gốc.
        assert_eq!(ja["data"]["body"], body);
        assert_eq!(group_locales(&app, &source_id).await, ["en", "ja", "vi"]);
        // Từ bất kỳ bản nào cũng thấy cả nhóm.
        assert_eq!(group_locales(&app, &id_of(&ja["data"])).await, ["en", "ja", "vi"]);
        assert_eq!(get(&app, &id_of(&ja["data"])).await["translation_group_id"], group);
        assert_eq!(
            events(&app).await.iter().filter(|name| *name == "content.entry_created").count(),
            4
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ngon_ngu_trung_khong_cho_phep_va_loi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let source = entry(&app, json!({"kind": "post", "locale": "vi", "title": "Tin"})).await;
        let id = id_of(&source);
        let (status, _) = translate(&app, "ada", &id, json!({"locale": "en"})).await;
        assert_eq!(status, StatusCode::CREATED);

        // Nhóm đã có `en`, và `vi` là chính mục gốc: 409.
        for locale in ["en", "vi"] {
            let (status, problem) = translate(&app, "ada", &id, json!({"locale": locale})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{problem}");
            assert_eq!(problem["code"], "content.translation_exists", "{problem}");
        }
        // Ngôn ngữ chưa bật: 400; sai dạng: 422.
        let (status, problem) = translate(&app, "ada", &id, json!({"locale": "fr"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
        assert_eq!(problem["code"], "content.locale_not_allowed");
        let (status, problem) = translate(&app, "ada", &id, json!({"locale": "EN"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "locale", "{problem}");
        // Thiếu `locale`: lỗi đầu vào.
        let (status, _) = translate(&app, "ada", &id, json!({"title": "X"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // Slug tự đặt trùng: 409 `content.slug_taken`.
        entry(&app, json!({"kind": "post", "locale": "ja", "title": "A", "slug": "trung"})).await;
        let (status, problem) =
            translate(&app, "ada", &id, json!({"locale": "ja", "slug": "trung"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.slug_taken");
        // Mục không có: 404 (tạo và liệt kê).
        let missing = Uuid::now_v7().to_string();
        let (status, problem) = translate(&app, "ada", &missing, json!({"locale": "ja"})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{problem}");
        assert_eq!(problem["code"], "content.entry_not_found");
        let answer = app
            .get(&format!("/api/v1/content/entries/{missing}/translations"))
            .token("bob")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        // Chỉ đọc: không tạo được bản dịch, nhưng liệt kê được.
        let (status, _) = translate(&app, "bob", &id, json!({"locale": "ja"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(group_locales(&app, &id).await, ["en", "vi"]);
    })
    .await
    .unwrap();
}

/// Mười request cùng dịch một mục sang `en`: unique index của nhóm chỉ cho một qua, còn lại 409
/// `content.translation_exists` (không phải `slug_taken`, dù cả mười cùng slug tự sinh).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dich_cung_luc_cung_ngon_ngu_chi_mot_ban() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let source =
            entry(&app, json!({"kind": "post", "locale": "vi", "title": "Cùng lúc"})).await;
        let id = id_of(&source);
        let attempts: Vec<_> = (0..10)
            .map(|_| {
                let (app, id) = (app.clone(), id.clone());
                tokio::spawn(
                    async move { translate(&app, "ada", &id, json!({"locale": "en"})).await },
                )
            })
            .collect();
        let mut created = 0;
        for attempt in attempts {
            let (status, answer) = attempt.await.unwrap();
            match status {
                StatusCode::CREATED => created += 1,
                _ => {
                    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
                    assert_eq!(answer["code"], "content.translation_exists", "{answer}");
                }
            }
        }
        assert_eq!(created, 1);
        assert_eq!(group_locales(&app, &id).await, ["en", "vi"]);
        assert_eq!(events(&app).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Hai bản của cùng một nhóm (`vi` và `en`) cùng lúc dịch sang `ja`: chúng khoá hai dòng khác nhau nên đều qua bước
/// đọc, unique index của nhóm quyết — đúng một bản `ja`, bên thua nhận 409 `content.translation_exists` (không phải
/// `slug_taken`, không phải 500).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_ban_cung_nhom_cung_dich_mot_ngon_ngu() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        for round in 0..5 {
            let source = entry(
                &app,
                json!({"kind": "post", "locale": "vi", "title": format!("Song song {round}")}),
            )
            .await;
            let vi = id_of(&source);
            let (status, en) = translate(&app, "ada", &vi, json!({"locale": "en"})).await;
            assert_eq!(status, StatusCode::CREATED, "{en}");
            let en = id_of(&en["data"]);
            let attempts: Vec<_> = [vi.clone(), en, vi.clone(), id_of(&source)]
                .into_iter()
                .map(|from| {
                    let app = app.clone();
                    tokio::spawn(async move {
                        translate(&app, "ada", &from, json!({"locale": "ja"})).await
                    })
                })
                .collect();
            let mut created = 0;
            for attempt in attempts {
                let (status, answer) = attempt.await.unwrap();
                match status {
                    StatusCode::CREATED => created += 1,
                    _ => {
                        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
                        assert_eq!(answer["code"], "content.translation_exists", "{answer}");
                    }
                }
            }
            assert_eq!(created, 1);
            assert_eq!(group_locales(&app, &vi).await, ["en", "ja", "vi"]);
        }
    })
    .await
    .unwrap();
}

/// Cùng lúc dịch mục gốc sang `en` và gỡ mục gốc khỏi nhóm: bản dịch luôn vào đúng nhóm hiện tại của mục gốc (dòng gốc
/// bị khoá), nên sau cùng mục gốc và bản `en` luôn cùng nhóm hoặc bản `en` ở nhóm cũ cùng `ja` — không bao giờ hai bản
/// cùng ngôn ngữ trong một nhóm.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dich_va_go_cung_luc_khong_vo_nhom() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        for round in 0..5 {
            let source = entry(
                &app,
                json!({"kind": "post", "locale": "vi", "title": format!("Vòng {round}")}),
            )
            .await;
            let id = id_of(&source);
            let (status, _) = translate(&app, "ada", &id, json!({"locale": "ja"})).await;
            assert_eq!(status, StatusCode::CREATED);
            let (first, second) = {
                let (app_a, id_a) = (app.clone(), id.clone());
                let (app_b, id_b) = (app.clone(), id.clone());
                (
                    tokio::spawn(async move {
                        translate(&app_a, "ada", &id_a, json!({"locale": "en"})).await
                    }),
                    tokio::spawn(async move {
                        act(&app_b, "ada", &id_b, "translations/detach", Some("*")).await
                    }),
                )
            };
            let (status, made) = first.await.unwrap();
            assert_eq!(status, StatusCode::CREATED, "{made}");
            let (status, detached) = second.await.unwrap();
            assert_eq!(status, StatusCode::OK, "{detached}");
            let source_group = get(&app, &id).await["translation_group_id"].clone();
            let en_group = get(&app, &id_of(&made["data"])).await["translation_group_id"].clone();
            // Hoặc dịch trước (bản `en` ở nhóm cũ với `ja`, mục gốc ra riêng), hoặc gỡ trước (bản `en` theo mục gốc).
            let mut locales = group_locales(&app, &id).await;
            if source_group == en_group {
                assert_eq!(locales, ["en", "vi"]);
            } else {
                assert_eq!(locales, ["vi"]);
                locales = group_locales(&app, &id_of(&made["data"])).await;
                assert_eq!(locales, ["en", "ja"]);
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_con_nam_duoi_ban_dich_cua_cha() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = entry(
            &app,
            json!({"kind": "page", "locale": "vi", "title": "Giới thiệu", "slug": "gioi-thieu"}),
        )
        .await;
        let child = entry(
            &app,
            json!({"kind": "page", "locale": "vi", "title": "Đội ngũ", "slug": "doi-ngu", "parent_id": root["id"]}),
        )
        .await;
        let child_id = id_of(&child);

        // Cha chưa có bản `en`: dịch cha trước.
        let (status, problem) = translate(&app, "ada", &child_id, json!({"locale": "en"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.parent_not_translated", "{problem}");

        let (status, root_en) =
            translate(&app, "ada", &id_of(&root), json!({"locale": "en", "slug": "about"})).await;
        assert_eq!(status, StatusCode::CREATED, "{root_en}");
        let root_en = root_en["data"].clone();
        assert_eq!(root_en["parent_id"], Value::Null);
        assert_eq!(root_en["path"], "/about");
        let (status, child_en) = translate(
            &app,
            "ada",
            &child_id,
            json!({"locale": "en", "title": "Our team", "slug": "team"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{child_en}");
        let child_en = child_en["data"].clone();
        assert_eq!(child_en["parent_id"], root_en["id"]);
        assert_eq!(child_en["path"], "/about/team");

        // Đăng theo luật cây trang: bản dịch của cha chưa đăng thì chưa đăng được bản dịch của con.
        let child_en_id = id_of(&child_en);
        let (status, problem) = act(&app, "ada", &child_en_id, "publish", Some("*")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.parent_not_published");
        let (status, _) = act(&app, "ada", &id_of(&root_en), "publish", Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, published) = act(&app, "ada", &child_en_id, "publish", Some("*")).await;
        assert_eq!(status, StatusCode::OK, "{published}");

        // Module khác thấy nhóm của bản đã đăng (nút đổi ngôn ngữ); bản `vi` chưa đăng thì không thấy.
        let content = app.api::<dyn Content>().unwrap();
        let tenant = app.default_tenant();
        let ids = [Uuid::parse_str(&child_en_id).unwrap(), Uuid::parse_str(&child_id).unwrap()];
        let seen = content.published_entries(&tenant, &ids).await.unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].path, "/about/team");
        assert_eq!(seen[0].translation_group_id.to_string(), child["translation_group_id"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn go_khoi_nhom_va_xoa_mot_ban_nhom_con_lai_khong_vo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let source = entry(&app, json!({"kind": "post", "locale": "vi", "title": "Gốc"})).await;
        let id = id_of(&source);
        let (_, en) = translate(&app, "ada", &id, json!({"locale": "en"})).await;
        let (_, ja) = translate(&app, "ada", &id, json!({"locale": "ja"})).await;
        let (en, ja) = (en["data"].clone(), ja["data"].clone());

        // Gỡ: thiếu `If-Match` 428, phiên bản cũ 412.
        let (status, _) = act(&app, "ada", &id_of(&en), "translations/detach", None).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let stale = "\"1\"";
        let (status, _) = act(&app, "ada", &id_of(&en), "translations/detach", Some(stale)).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, detached) =
            act(&app, "cam", &id_of(&en), "translations/detach", Some(&etag_of(&en))).await;
        assert_eq!(status, StatusCode::OK, "{detached}");
        let detached = &detached["data"];
        assert_ne!(detached["translation_group_id"], source["translation_group_id"]);
        assert_ne!(detached["version"], en["version"]);
        assert_eq!(group_locales(&app, &id_of(&en)).await, ["en"]);
        assert_eq!(group_locales(&app, &id).await, ["ja", "vi"]);
        assert!(events(&app).await.iter().any(|name| name == "content.translation_detached"));
        // Đứng một mình rồi: trả nguyên, không đổi phiên bản.
        let (status, again) = act(&app, "ada", &id_of(&en), "translations/detach", Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again["data"]["version"], detached["version"]);

        // Nhóm cũ nay thiếu `en`: dịch lại được.
        let (status, en_again) =
            translate(&app, "ada", &id, json!({"locale": "en", "slug": "goc-en"})).await;
        assert_eq!(status, StatusCode::CREATED, "{en_again}");

        // Xoá mục gốc (mang id đã đặt làm nhóm lúc tạo hay không, nhóm vẫn đứng): hai bản còn lại vẫn chung nhóm.
        let answer = app
            .delete(&format!("/api/v1/content/entries/{id}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(group_locales(&app, &id_of(&ja)).await, ["en", "ja"]);
        // Và dịch tiếp từ một bản còn lại được.
        let (status, vi) = translate(&app, "ada", &id_of(&ja), json!({"locale": "vi"})).await;
        assert_eq!(status, StatusCode::CREATED, "{vi}");
        assert_eq!(group_locales(&app, &id_of(&ja)).await, ["en", "ja", "vi"]);

        // Bản đang đăng: gỡ khỏi nhóm cần thêm `content.publish` (liên kết ngôn ngữ trên website đổi ngay).
        let (status, _) = act(&app, "ada", &id_of(&ja), "publish", Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, problem) =
            act(&app, "cam", &id_of(&ja), "translations/detach", Some("*")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        let (status, _) = act(&app, "bob", &id_of(&ja), "translations/detach", Some("*")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = act(&app, "ada", &id_of(&ja), "translations/detach", Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(group_locales(&app, &id_of(&ja)).await, ["ja"]);
    })
    .await
    .unwrap();
}

/// Gọi tool, trả (có lỗi không, thân có cấu trúc). Tool người gọi không có quyền: lỗi giao thức, coi như lỗi.
async fn call(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    match client.call_tool(tool(name, args)).await {
        Ok(answer) => {
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        }
        Err(_) => (true, Value::Null),
    }
}

#[tokio::test]
async fn tool_mcp_tao_liet_ke_go_ban_dich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let source = entry(&app, json!({"kind": "post", "locale": "vi", "title": "Tin"})).await;
        let id = id_of(&source);
        let cam = app.mcp("cam").await.unwrap();
        let bob = app.mcp("bob").await.unwrap();

        let (failed, made) = call(
            &cam,
            "content.create_translation",
            json!({"id": id, "locale": "en", "title": "News"}),
        )
        .await;
        assert!(!failed, "{made}");
        let made = &made["data"];
        assert_eq!(made["slug"], "news", "{made}");
        assert_eq!(made["translation_group_id"], source["translation_group_id"]);
        // Cùng lỗi như REST.
        let (failed, _) =
            call(&cam, "content.create_translation", json!({"id": id, "locale": "en"})).await;
        assert!(failed);
        // Người chỉ đọc không gọi được tool ghi, nhưng liệt kê được.
        let (failed, _) =
            call(&bob, "content.create_translation", json!({"id": id, "locale": "ja"})).await;
        assert!(failed);
        let (failed, page) = call(&bob, "content.list_translations", json!({"id": id})).await;
        assert!(!failed, "{page}");
        assert_eq!(page["data"].as_array().unwrap().len(), 2);

        // Gỡ: `version` bắt buộc như `If-Match`.
        let en_id = made["id"].as_str().unwrap();
        let (failed, _) =
            call(&cam, "content.detach_translation", json!({"id": en_id, "version": ""})).await;
        assert!(failed);
        let (failed, detached) = call(
            &cam,
            "content.detach_translation",
            json!({"id": en_id, "version": made["version"]}),
        )
        .await;
        assert!(!failed, "{detached}");
        assert_eq!(group_locales(&app, &id).await, ["vi"]);

        // Bản đang đăng: tool gỡ cũng cần thêm `content.publish`, như REST.
        let (status, ja) = translate(&app, "ada", &id, json!({"locale": "ja"})).await;
        assert_eq!(status, StatusCode::CREATED, "{ja}");
        let ja_id = id_of(&ja["data"]);
        let (status, _) = act(&app, "ada", &ja_id, "publish", Some("*")).await;
        assert_eq!(status, StatusCode::OK);
        let (failed, problem) =
            call(&cam, "content.detach_translation", json!({"id": ja_id, "version": "*"})).await;
        assert!(failed, "{problem}");
        assert_eq!(group_locales(&app, &id).await, ["ja", "vi"]);
    })
    .await
    .unwrap();
}

/// Hai khách, một database chung, một database riêng: không khách nào dịch, liệt kê hay gỡ được mục của khách kia.
#[tokio::test]
async fn khach_khong_thay_ban_dich_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("APP_CONTENT_LOCALES", "vi,en,ja")
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let marker = format!("LEAK-{owner}");
            let (status, created) =
                create(&app, owner, json!({"kind": "post", "locale": "vi", "title": marker})).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = id_of(&created["data"]);
            let (status, translated) =
                translate(&app, owner, &id, json!({"locale": "en", "title": marker})).await;
            assert_eq!(status, StatusCode::CREATED, "{translated}");
            assert_eq!(
                translated["data"]["translation_group_id"],
                created["data"]["translation_group_id"]
            );

            let leaks = leak_check(&app, other, &marker, &[("id", id.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let (status, _) = translate(&app, other, &id, json!({"locale": "ja"})).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let listed = app
                .get(&format!("/api/v1/content/entries/{id}/translations"))
                .token(other)
                .send()
                .await
                .unwrap();
            assert_eq!(listed.status_code(), StatusCode::NOT_FOUND);
            let (status, _) = act(&app, other, &id, "translations/detach", Some("*")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
    })
    .await
    .unwrap();
}
