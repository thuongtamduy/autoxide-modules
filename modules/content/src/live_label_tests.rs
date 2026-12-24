//! Nhãn AI của thứ hiện ngay trên website: hồ sơ tác giả và chữ của chuyên mục / thẻ theo từng ngôn ngữ
//! (`ai_label::live_label`, m0021), và index của danh sách chuyên mục gốc (m0022). Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::config::DatabaseBackend;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{ALL, call, entry, id, made, publish};
use crate::support_tests::SqlQueries as _;

/// `ada`: người, mọi quyền; `clerk`: người, không có `content.publish`; `bot`: agent (API key), mọi quyền.
async fn app(test: &TestDatabase) -> TestApp {
    let names = |list: &[&str]| list.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    TestApp::builder(test)
        .setting("APP_CONTENT_LOCALES", "vi,en,fr,de,ja")
        .user("ada", 1, &ALL)
        .user("clerk", 2, &["content.read", "content.write", "content.manage"])
        .principal(
            "bot",
            Principal::new(Uuid::from_u128(3), names(&ALL))
                .via_api_key(Uuid::from_u128(30))
                .with_actor_kind(ActorKind::Agent),
        )
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Lệnh phải thành công, trả `data`.
async fn ok(app: &TestApp, method: &str, uri: &str, who: &str, body: Value) -> Value {
    let (status, answer) = call(app, method, uri, who, Some(body)).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer["data"].clone()
}

async fn locked(app: &TestApp, uri: &str, who: &str, body: Value) {
    let (status, problem) = call(app, "PATCH", uri, who, Some(body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    assert_eq!(problem["code"], "content.ai_label_locked", "{problem}");
}

async fn public(app: &TestApp, uri: &str) -> Value {
    let answer = app.get(&format!("/api/v1/content/public{uri}")).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{uri}: {}", answer.json());
    answer.json()["data"].clone()
}

const GENERATED: &str = "ai_generated";

/// Hồ sơ do agent tạo / sửa (REST hay MCP) mang `ai_generated`; endpoint công khai báo phải thông báo; chỉ một người có
/// `content.publish` hạ được; người sửa thì nhãn giữ nguyên.
#[tokio::test]
async fn ho_so_tac_gia_mang_nhan_ai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let by_person = ok(&app, "POST", "/authors", "ada", json!({"name": "Người"})).await;
        assert_eq!(by_person["ai_label"], "none");
        let by_agent =
            ok(&app, "POST", "/authors", "bot", json!({"name": "Máy", "bio": "x"})).await;
        assert_eq!(by_agent["ai_label"], GENERATED);
        // Người khai nhãn lúc tạo; agent không khai thấp hơn được.
        let declared = json!({"name": "Khai", "ai_label": "ai_assisted"});
        assert_eq!(
            ok(&app, "POST", "/authors", "clerk", declared).await["ai_label"],
            "ai_assisted"
        );
        let low = json!({"name": "Giấu", "ai_label": "none"});
        let (status, problem) = call(&app, "POST", "/authors", "bot", Some(low)).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::FORBIDDEN, &json!("content.ai_label_locked"))
        );
        let wrong = json!({"name": "Sai", "ai_label": "robot"});
        let (status, problem) = call(&app, "POST", "/authors", "ada", Some(wrong)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"][0]["field"], "ai_label", "{problem}");

        // Qua MCP, người cũng tính là agent.
        let mcp = app.mcp("ada").await.unwrap();
        let args = json!({"name": "Qua MCP"});
        let answer = mcp.call_tool(tool("content.create_author", args)).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["data"]["ai_label"], GENERATED);

        let person = id(&by_person);
        let uri = format!("/authors/{person}");
        // Agent chỉ đổi tài khoản liên kết: không phải nội dung người đọc thấy.
        let link = json!({"user_id": Uuid::from_u128(77)});
        assert_eq!(ok(&app, "PATCH", &uri, "bot", link).await["ai_label"], "none");
        let args = json!({"id": person, "version": "*", "bio": "Viết lại."});
        let answer = mcp.call_tool(tool("content.update_author", args)).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["data"]["ai_label"], GENERATED);
        mcp.cancel().await.unwrap();

        // Website: hồ sơ kèm bài và trang tác giả đều mang thông báo.
        let post = id(&entry(&app, "ada", None, "post", "Bài", "bai").await);
        ok(
            &app,
            "PUT",
            &format!("/entries/{post}/authors"),
            "ada",
            json!({"author_ids": [person]}),
        )
        .await;
        publish(&app, "ada", &post).await;
        let notice = json!({"label": GENERATED, "reviewed": false, "notice_required": true});
        let page = public(&app, "/authors/nguoi?locale=vi").await;
        assert_eq!(page["author"]["ai"], notice);
        assert_eq!(page["entries"][0]["authors"][0]["ai"], notice);
        assert_eq!(page["entries"][0]["ai"]["label"], Value::Null, "nhãn của bài là việc riêng");
        let found = public(&app, "/resolve?locale=vi&path=/bai-viet/bai").await;
        assert_eq!(found["entry"]["authors"][0]["ai"], notice);

        // Hạ nhãn: agent, người thiếu `content.publish` đều không; người sửa chữ thì nhãn ở lại.
        locked(&app, &uri, "bot", json!({"ai_label": "none"})).await;
        locked(&app, &uri, "bot", json!({"name": "Người", "ai_label": "ai_assisted"})).await;
        locked(&app, &uri, "clerk", json!({"ai_label": "none"})).await;
        assert_eq!(
            ok(&app, "PATCH", &uri, "ada", json!({"bio": "Người viết."})).await["ai_label"],
            GENERATED
        );
        let lowered = ok(&app, "PATCH", &uri, "ada", json!({"ai_label": "none"})).await;
        assert_eq!(lowered["ai_label"], "none");
        let page = public(&app, "/authors/nguoi?locale=vi").await;
        assert_eq!(
            page["author"]["ai"],
            json!({"label": null, "reviewed": false, "notice_required": false})
        );
        // Nâng thì ai sửa được hồ sơ là được.
        assert_eq!(
            ok(&app, "PATCH", &uri, "clerk", json!({"ai_label": "ai_assisted"})).await["ai_label"],
            "ai_assisted"
        );
        // Phiên bản cũ: 412 trước mọi lỗi nhãn.
        let answer = app
            .patch(&format!("/api/v1/content{uri}"))
            .token("clerk")
            .header("if-match", &format!("\"{}\"", lowered["version"].as_str().unwrap()))
            .json(json!({"ai_label": "none"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::PRECONDITION_FAILED);
    })
    .await
    .unwrap();
}

/// Chuyên mục / thẻ: mỗi ngôn ngữ một nhãn. Agent thêm bản tiếng Anh thì bản tiếng Việt của người viết giữ nguyên.
#[tokio::test]
async fn chuyen_muc_mang_nhan_ai_theo_ngon_ngu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let vi = json!({"locale": "vi", "name": "Du lịch", "slug": "du-lich"});
        let new = json!({"kind": "category", "translations": [vi]});
        let term = id(&ok(&app, "POST", "/terms", "ada", new).await);
        let uri = format!("/terms/{term}");
        let labels = |term: &Value| -> Vec<(String, String)> {
            let texts = term["translations"].as_array().unwrap();
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            texts.iter().map(|row| (text(&row["locale"]), text(&row["ai_label"]))).collect()
        };
        let pair = |locale: &str, label: &str| (locale.to_owned(), label.to_owned());
        let en = json!({"locale": "en", "name": "Travel", "slug": "travel", "description": "Trips."});
        let changed = ok(&app, "PATCH", &uri, "bot", json!({"translations": [en]})).await;
        assert_eq!(labels(&changed), [pair("en", GENERATED), pair("vi", "none")]);
        let made = json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Máy"}]});
        assert_eq!(labels(&ok(&app, "POST", "/terms", "bot", made).await), [pair("vi", GENERATED)]);

        // Trang chuyên mục công khai của từng ngôn ngữ.
        for (locale, slug, term_slug, expected) in
            [("vi", "bai", "du-lich", Value::Null), ("en", "post", "travel", json!(GENERATED))]
        {
            let post = json!({"kind": "post", "locale": locale, "title": "T", "slug": slug});
            let post = id(&made_as(&app, post).await);
            ok(&app, "PUT", &format!("/entries/{post}/terms"), "ada", json!({"term_ids": [term]})).await;
            publish(&app, "ada", &post).await;
            let page = public(&app, &format!("/terms/category/{term_slug}?locale={locale}")).await;
            assert_eq!(page["term"]["ai"]["label"], expected, "{locale}: {page}");
            assert_eq!(page["term"]["ai"]["notice_required"], json!(!expected.is_null()), "{locale}");
        }

        let relabel = |label: &str| json!({"translations": [{"locale": "en", "name": "Travel", "ai_label": label}]});
        locked(&app, &uri, "bot", relabel("none")).await;
        locked(&app, &uri, "clerk", relabel("none")).await;
        let wrong = relabel("robot");
        let (status, problem) = call(&app, "PATCH", &uri, "ada", Some(wrong)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "translations.ai_label");
        // Người sửa ngôn ngữ đó mà không nêu nhãn: giữ; chuyển chỗ trong cây không phải nội dung.
        let kept = ok(&app, "PATCH", &uri, "clerk", json!({"translations": [{"locale": "en", "name": "Trips"}]})).await;
        assert_eq!(labels(&kept)[0], pair("en", GENERATED));
        ok(&app, "PATCH", &uri, "ada", relabel("ai_assisted")).await;
        let moved = ok(&app, "POST", &format!("{uri}/move"), "bot", json!({"parent_id": null})).await;
        assert_eq!(labels(&moved), [pair("en", "ai_assisted"), pair("vi", "none")]);
    })
    .await
    .unwrap();
}

async fn made_as(app: &TestApp, body: Value) -> Value {
    made(app, "/entries", "ada", body).await
}

/// Nhiều lần sửa cùng lúc, mỗi lần một ngôn ngữ (`If-Match: *`): không lần nào làm mất chữ hay nhãn của lần khác.
#[tokio::test]
async fn sua_dong_thoi_nhieu_ngon_ngu_khong_mat_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let new = json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Gốc"}]});
        let term = id(&ok(&app, "POST", "/terms", "ada", new).await);
        let uri = format!("/terms/{term}");
        let add = async |locale: &str, who: &str| {
            let text = json!({"locale": locale, "name": locale, "slug": format!("s-{locale}")});
            ok(&app, "PATCH", &uri, who, json!({"translations": [text]})).await;
        };
        tokio::join!(add("en", "bot"), add("fr", "ada"), add("de", "bot"), add("ja", "ada"));
        let (_, read) = call(&app, "GET", &uri, "ada", None).await;
        let labels: Vec<_> = read["data"]["translations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|text| (text["locale"].as_str().unwrap(), text["ai_label"].as_str().unwrap()))
            .collect();
        let expected =
            [("de", GENERATED), ("en", GENERATED), ("fr", "none"), ("ja", "none"), ("vi", "none")];
        assert_eq!(labels, expected);
    })
    .await
    .unwrap();
}

/// Hạ nhãn và agent sửa cùng lúc (`If-Match: *`): kết quả luôn là kết quả của một thứ tự chạy lần lượt — agent sửa sau
/// thì nhãn là `ai_generated`, không bị lần hạ nhãn chạy trước đè mất.
#[tokio::test]
async fn ha_nhan_va_agent_sua_cung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let author = id(&ok(&app, "POST", "/authors", "bot", json!({"name": "Máy"})).await);
        let uri = format!("/authors/{author}");
        for round in 0..6 {
            let bio = format!("Lần {round}");
            let (lowered, edited) = tokio::join!(
                ok(&app, "PATCH", &uri, "ada", json!({"ai_label": "none"})),
                ok(&app, "PATCH", &uri, "bot", json!({"bio": bio})),
            );
            assert_eq!(
                (&lowered["ai_label"], &edited["ai_label"]),
                (&json!("none"), &json!(GENERATED))
            );
            let (_, read) = call(&app, "GET", &uri, "ada", None).await;
            let last_was_agent = lowered["bio"] != json!(bio);
            let expected = if last_was_agent { GENERATED } else { "none" };
            assert_eq!(read["data"]["ai_label"], expected, "lần {round}");
            assert_eq!(read["data"]["bio"], json!(bio), "lần {round}");
        }
    })
    .await
    .unwrap();
}

/// m0021 / m0022 lùi rồi nâng trên dữ liệu có sẵn: không mất dòng nào, nhãn về `none`, danh sách gốc vẫn chạy.
#[tokio::test]
async fn migration_nhan_va_index_lui_va_nang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let author =
            id(&ok(&app, "POST", "/authors", "bot", json!({"name": "Máy", "bio": "Chữ"})).await);
        let new = json!({"kind": "category", "translations": [{"locale": "vi", "name": "Tin"}]});
        let term = id(&ok(&app, "POST", "/terms", "bot", new).await);
        crate::support_tests::redo_from(&app, "m0021_live_ai_label").await;
        let (_, read) = call(&app, "GET", &format!("/authors/{author}"), "ada", None).await;
        assert_eq!(
            (&read["data"]["bio"], &read["data"]["ai_label"]),
            (&json!("Chữ"), &json!("none"))
        );
        let (_, roots) = call(&app, "GET", "/terms?root=true", "ada", None).await;
        assert_eq!(roots["data"][0]["id"], json!(term));
        assert_eq!(roots["data"][0]["translations"][0]["ai_label"], "none");
    })
    .await
    .unwrap();
}

/// Danh sách chuyên mục gốc đi thẳng trong `content_term_root_idx`, không sắp lại, dù thẻ và chuyên mục con đông hơn
/// nhiều. PostgreSQL chọn kế hoạch theo thống kê nên dựng vài nghìn dòng rồi `ANALYZE`; SQLite chọn theo luật.
#[tokio::test]
async fn danh_sach_goc_di_theo_index() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant().id().as_uuid();
        let database = autoxide_testkit::all_tenants(app.database());
        let postgres = test.backend() == DatabaseBackend::Postgres;
        if postgres {
            let write = database.begin_write().await.unwrap();
            let seed = format!(
                "INSERT INTO content_term (id, tenant_id, org_id, kind, parent_id, created_at, updated_at) \
                 SELECT gen_random_uuid(), '{tenant}', '{tenant}', \
                 CASE WHEN n % 4 = 0 THEN 'category' ELSE 'tag' END, \
                 CASE WHEN n % 8 = 0 THEN gen_random_uuid() ELSE NULL END, now(), now() \
                 FROM generate_series(1, 8000) AS n"
            );
            write.sql(&seed).execute().await.unwrap();
            write.sql("ANALYZE content_term").execute().await.unwrap();
            write.commit().await.unwrap();
        }
        let uri = "/api/v1/content/terms?root=true&limit=20";
        app.get(uri).token("ada").send().await.unwrap();
        let (answer, statements) = app.statements(app.get(uri).token("ada").send()).await;
        assert_eq!(answer.unwrap().status_code(), StatusCode::OK);
        let list = statements
            .iter()
            .find(|sql| sql.contains("FROM \"content_term\"") && sql.contains("LIMIT"))
            .unwrap_or_else(|| panic!("không thấy câu danh sách: {statements:#?}"));
        let plan: Vec<String> = if postgres {
            // Điền tham số bằng giá trị thật theo cột đứng trước nó, chỉ để lập kế hoạch.
            let mut inlined = String::new();
            let mut rest = list.as_str();
            while let Some(at) = rest.find('$') {
                let digits = rest[at + 1..].chars().take_while(char::is_ascii_digit).count();
                inlined.push_str(&rest[..at]);
                let column = inlined.rsplit('"').nth(1).unwrap_or_default().to_owned();
                inlined.push_str(&match column.as_str() {
                    _ if inlined.trim_end().ends_with("LIMIT") => "21".to_owned(),
                    "kind" => "'category'".to_owned(),
                    _ => format!("'{tenant}'::uuid"),
                });
                rest = &rest[at + 1 + digits..];
            }
            inlined.push_str(rest);
            let rows = database.read().sql(&format!("EXPLAIN {inlined}")).all::<(String,)>().await;
            rows.unwrap().into_iter().map(|(line,)| line).collect()
        } else {
            let rows = database
                .read()
                .sql(&format!("EXPLAIN QUERY PLAN {list}"))
                .all::<(i64, i64, i64, String)>()
                .await;
            rows.unwrap().into_iter().map(|(_, _, _, detail)| detail).collect()
        };
        let plan = plan.join("\n");
        assert!(plan.contains("content_term_root_idx"), "{list}\n{plan}");
        assert!(!plan.contains("Sort") && !plan.contains("TEMP B-TREE"), "{list}\n{plan}");
    })
    .await
    .unwrap();
}

/// Banner hiện ngay trên website nên mang nhãn AI như hồ sơ tác giả: agent (REST hay MCP) viết thì `ai_generated` và
/// website được báo phải thông báo; đổi khung giờ, bật / tắt không phải là viết; chỉ một người có `content.publish` hạ được.
#[tokio::test]
async fn banner_mang_nhan_ai() {
    TestDatabase::run(async |test| {
        let mut manager = ALL.to_vec();
        manager.push("content.placements.manage");
        let names = manager.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        let app = TestApp::builder(test)
            .user("ada", 1, &manager)
            .user("clerk", 2, &["content.read", "content.placements.manage"])
            .principal(
                "bot",
                Principal::new(Uuid::from_u128(3), names)
                    .via_api_key(Uuid::from_u128(30))
                    .with_actor_kind(ActorKind::Agent),
            )
            .module(crate::module())
            .build()
            .await
            .unwrap();
        ok(&app, "POST", "/placements", "ada", json!({"key": "home", "name": "Đầu trang"})).await;
        let ai = async || {
            let place = public(&app, "/placements/home?locale=vi").await;
            place["banners"][0]["ai"].clone()
        };
        let text = |title: &str| json!({"title": title});
        let human = ok(&app, "POST", "/placements/home/banners", "clerk", text("Người viết")).await;
        let uri = format!("/banners/{}", id(&human));
        assert_eq!(
            (&human["ai_label"], ai().await["label"].clone()),
            (&json!("none"), Value::Null)
        );

        // Agent chỉ đổi khung giờ: chữ vẫn của người viết.
        let window = json!({"title": "Người viết", "ends_at": "2099-01-01T00:00:00Z"});
        assert_eq!(ok(&app, "PUT", &uri, "bot", window).await["ai_label"], "none");
        assert_eq!(ok(&app, "PUT", &uri, "bot", text("Máy viết")).await["ai_label"], GENERATED);
        assert_eq!(ai().await["notice_required"], true);
        // Người sửa chữ mà không nêu nhãn: nhãn giữ nguyên. Hạ nhãn cần quyền đăng.
        assert_eq!(ok(&app, "PUT", &uri, "clerk", text("Sửa lại")).await["ai_label"], GENERATED);
        let lower = json!({"title": "Sửa lại", "ai_label": "none"});
        for who in ["clerk", "bot"] {
            let (status, problem) = call(&app, "PUT", &uri, who, Some(lower.clone())).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
            assert_eq!(problem["code"], "content.ai_label_locked");
        }
        assert_eq!(ok(&app, "PUT", &uri, "ada", lower).await["ai_label"], "none");
        assert_eq!(ai().await["notice_required"], false);

        // Qua MCP luôn là agent, dù khoá là của người.
        let mcp = app.mcp("ada").await.unwrap();
        let new = json!({"key": "home", "title": "Qua MCP"});
        let made = mcp.call_tool(tool("content.create_banner", new)).await.unwrap();
        assert_eq!(made.structured_content.unwrap()["data"]["ai_label"], GENERATED);
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
