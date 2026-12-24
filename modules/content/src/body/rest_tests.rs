//! Thân bài qua REST và MCP thật, trên database `TEST_DATABASE_URL` chọn (SQLite hay PostgreSQL).

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::{Value, json};

use crate::tests::{app, create};

fn paragraph(text: &str) -> Value {
    json!({"type": "paragraph", "content": [{"type": "text", "text": text}]})
}

fn doc(content: Value) -> Value {
    json!({"type": "doc", "content": content})
}

/// (field, code) của mọi lỗi trong một `Problem`.
fn errors(problem: &Value) -> Vec<(String, String)> {
    problem["errors"]
        .as_array()
        .unwrap_or_else(|| panic!("no errors: {problem}"))
        .iter()
        .map(|error| {
            (
                error["field"].as_str().unwrap().to_owned(),
                error["code"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn tao_sua_xem_than_bai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;

        // Không gửi thân bài: thân bài trống, 0 chữ.
        let (status, created) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "Trống"})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["body"], doc(json!([])));
        assert_eq!(created["data"]["word_count"], 0);
        assert_eq!(created["data"]["reading_time_minutes"], 0);

        // Có thân bài: lưu nguyên, đếm chữ tiếng Việt có dấu.
        let body = doc(json!([
            {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "Đà Lạt"}]},
            paragraph("Thành phố ngàn hoa, sương mù và đồi thông."),
        ]));
        let (status, created) = create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "vi", "title": "Đà Lạt", "body": body}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["body"], body);
        assert_eq!(created["data"]["word_count"], 11);
        assert_eq!(created["data"]["reading_time_minutes"], 1);
        let uri = format!("/api/v1/content/entries/{}", created["data"]["id"].as_str().unwrap());

        let read = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(read.json()["data"]["body"], body);
        let etag = read.header("etag").to_owned();

        // Danh sách không kèm thân bài, nhưng có số chữ.
        let list = app.get("/api/v1/content/entries").token("bob").send().await.unwrap().json();
        let first = &list["data"][0];
        assert_eq!(first["title"], "Đà Lạt");
        assert!(first.get("body").is_none(), "{first}");
        assert_eq!(first["word_count"], 11);

        // Sửa không gửi thân bài: giữ nguyên.
        let renamed = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"title": "Đà Lạt mùa hoa"}))
            .send()
            .await
            .unwrap();
        assert_eq!(renamed.status_code(), StatusCode::OK, "{}", renamed.json());
        assert_eq!(renamed.json()["data"]["body"], body);
        let etag = renamed.header("etag").to_owned();

        // Sửa thân bài: thay cả thân bài, tính lại số chữ (239 chữ = 2 phút).
        let long = doc(json!([paragraph(&vec!["chữ"; 239].join(" "))]));
        let changed = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"body": long}))
            .send()
            .await
            .unwrap();
        assert_eq!(changed.status_code(), StatusCode::OK, "{}", changed.json());
        assert_eq!(changed.json()["data"]["body"], long);
        assert_eq!(changed.json()["data"]["word_count"], 239);
        assert_eq!(changed.json()["data"]["reading_time_minutes"], 2);
        let etag = changed.header("etag").to_owned();

        // Thân bài sai khi sửa: 422, mục giữ nguyên.
        let refused = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"body": doc(json!([{"type": "script"}]))}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(errors(&refused.json()), [("body.content[0].type".to_owned(), "not_allowed".to_owned())]);
        let after = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(after.header("etag"), etag);
        assert_eq!(after.json()["data"]["body"], long);

        // MCP trả cùng thân bài.
        let bob = app.mcp("bob").await.unwrap();
        let id = created["data"]["id"].clone();
        let one = bob.call_tool(tool("content.get_entry", json!({"id": id}))).await.unwrap();
        let one = one.structured_content.unwrap();
        assert_eq!(one["data"]["body"], long, "{one}");
        assert_eq!(one["data"]["word_count"], 239);
        let listed = bob.call_tool(tool("content.list_entries", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert!(listed["data"][0].get("body").is_none(), "{listed}");
        bob.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Mỗi loại nội dung bị chặn, gửi cùng một lần với lỗi của trường khác: mọi lỗi về một lần, mỗi lỗi đúng vị trí;
/// không gì được lưu.
#[tokio::test]
async fn chan_tung_loai_noi_dung_bao_moi_loi_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let link = |href: &str| {
            json!({"type": "paragraph", "content": [
                {"type": "text", "text": "x", "marks": [{"type": "link", "attrs": {"href": href}}]}
            ]})
        };
        let body = doc(json!([
            link("javascript:alert(document.cookie)"),
            link("data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg=="),
            link("vbscript:msgbox(1)"),
            link("file:///etc/passwd"),
            link("//evil.example/x"),
            {"type": "html", "content": [{"type": "text", "text": "<script>alert(1)</script>"}]},
            {"type": "paragraph", "attrs": {"onclick": "alert(1)"}},
            {"type": "paragraph", "content": [{"type": "text", "text": "x", "marks": [{"type": "textStyle", "attrs": {"style": "x"}}]}]},
            {"type": "image", "attrs": {"src": "https://evil.example/x.png"}},
            {"type": "embed", "attrs": {"url": "https://www.youtube.com/redirect?q=https://evil.example"}},
            {"type": "heading", "attrs": {"level": 1}},
        ]));
        let (status, problem) = create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "vi", "title": " ", "body": body}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let href = |index: usize| {
            (format!("body.content[{index}].content[0].marks[0].attrs.href"), "unsafe_link".to_owned())
        };
        let expected = vec![
            ("title".to_owned(), "length".to_owned()),
            href(0),
            href(1),
            href(2),
            href(3),
            href(4),
            ("body.content[5].type".to_owned(), "not_allowed".to_owned()),
            ("body.content[6].attrs".to_owned(), "not_allowed".to_owned()),
            ("body.content[7].content[0].marks[0].type".to_owned(), "not_allowed".to_owned()),
            ("body.content[8].attrs.src".to_owned(), "not_allowed".to_owned()),
            ("body.content[8].attrs.fileId".to_owned(), "required".to_owned()),
            ("body.content[9].attrs.url".to_owned(), "host_not_allowed".to_owned()),
            ("body.content[10].attrs.level".to_owned(), "range".to_owned()),
        ];
        assert_eq!(errors(&problem), expected);
        // Câu báo lỗi theo `Accept-Language` (bản tiếng Việt ở `locales/vi.json`).
        assert_eq!(
            problem["errors"][1]["detail"],
            "phải là đường dẫn bắt đầu bằng `/`, neo `#…`, hay địa chỉ bắt đầu bằng một trong: http:, https:, \
             mailto:, tel:"
        );

        // Quá lớn (dưới giới hạn request 1 MiB của core): một lỗi `too_large`.
        let big = doc(json!([paragraph(&"x".repeat(crate::body::MAX_BYTES))]));
        let (status, problem) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "Lớn", "body": big}))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(errors(&problem), [("body".to_owned(), "too_large".to_owned())]);

        // Không phải tài liệu ProseMirror.
        let (status, problem) = create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "vi", "title": "Sai", "body": "<p>chữ</p>"}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(errors(&problem), [("body".to_owned(), "invalid".to_owned())]);

        let list = app.get("/api/v1/content/entries").token("bob").send().await.unwrap().json();
        assert_eq!(list["data"], json!([]));
    })
    .await
    .unwrap();
}

/// Core giới hạn mỗi mảng JSON 1000 phần tử; thân bài được tới `MAX_NODES` node, qua cả tạo lẫn sửa. Lỗi ở khối thứ
/// 1500 vẫn báo đúng vị trí.
#[tokio::test]
async fn than_bai_hon_1000_khoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let many: Vec<Value> = (0..1500).map(|index| paragraph(&format!("đoạn {index}"))).collect();
        let (status, created) = create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "vi", "title": "Dài", "body": doc(json!(many))}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["data"]["word_count"], 3000);
        assert_eq!(created["data"]["reading_time_minutes"], 13);

        let mut wrong = many.clone();
        wrong.push(json!({"type": "script"}));
        let uri = format!("/api/v1/content/entries/{}", created["data"]["id"].as_str().unwrap());
        let refused = app
            .patch(&uri)
            .token("ada")
            .header("if-match", "*")
            .json(json!({"body": doc(json!(wrong))}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            errors(&refused.json()),
            [("body.content[1500].type".to_owned(), "not_allowed".to_owned())]
        );
    })
    .await
    .unwrap();
}
