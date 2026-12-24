//! Đồ dùng chung của test phần form, và test quản trị form. Nhận bài ở `forms_submit.rs`, hộp thư ở `forms_inbox.rs`, dữ
//! liệu cá nhân và hạn lưu ở `forms_privacy.rs`, cách ly khách / nhánh ở `forms_isolation.rs`.

use autoxide_testkit::{TestResponse, tool};
use serde_json::{Value, json};

use super::*;

pub(super) const ALL: [&str; 5] = [
    "engage.forms.read",
    "engage.forms.manage",
    "engage.forms.review",
    "engage.forms.delete",
    "engage.forms.export",
];

/// `ada`: mọi quyền; `max`: chỉ quản lý form; `rev`: chỉ đổi trạng thái bài; `eve`: không quyền nào.
pub(super) async fn app(test: &TestDatabase) -> (TestApp, Arc<FakeMailer>) {
    let mailer = Arc::new(FakeMailer::new());
    let app = with_mail(test, mailer.clone())
        .user("ada", 0xada, &[&ALL[..], &["kernel.settings.manage"]].concat())
        .user("max", 0x3a0, &["engage.forms.manage"])
        .user("rev", 0x4e5, &["engage.forms.review"])
        .user("eve", 0xe5e, &[])
        .build()
        .await
        .unwrap();
    // Đồng hồ đứng yên: khung giờ của bộ đếm và hạn lưu không phụ thuộc lúc chạy test.
    app.clock().set(app.clock().now());
    (app, mailer)
}

/// Các trường của một form liên hệ: tên, email, lời nhắn, ô đồng ý xử lý và ô nhận bản tin.
pub(super) fn contact_fields() -> Value {
    json!([
        {"key": "name", "type": "text", "label": {"vi": "Họ tên", "en": "Name"}, "required": true},
        {"key": "email", "type": "email", "label": {"vi": "Email", "en": "Email"}},
        {"key": "message", "type": "textarea", "label": {"vi": "Lời nhắn", "en": "Message"}},
        {"key": "agree", "type": "consent", "required": true,
         "label": {"vi": "Tôi đồng ý cho xử lý thông tin để trả lời yêu cầu.", "en": "I agree to the processing."}},
        {"key": "news", "type": "consent", "purpose": "marketing",
         "label": {"vi": "Tôi muốn nhận bản tin.", "en": "I want the newsletter."}}
    ])
}

pub(super) fn contact(key: &str) -> Value {
    json!({
        "key": key,
        "name": "Liên hệ",
        "default_locale": "vi",
        "fields": contact_fields(),
        "success_message": {"vi": "Cảm ơn bạn!", "en": "Thank you!"}
    })
}

/// Bài gửi hợp lệ cho form liên hệ.
pub(super) fn filled(name: &str, email: &str) -> Value {
    json!({
        "answers": {"name": name, "email": email, "message": "Xin chào", "agree": true},
        "fields_version": 1,
        "locale": "vi"
    })
}

pub(super) async fn call(
    app: &TestApp,
    who: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> TestResponse {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = app
        .request(method, &format!("/api/v1/engage{path}"))
        .token(who)
        .header("if-match", "*")
        .header("accept-language", "vi");
    if let Some(body) = body {
        request = request.json(body);
    }
    request.send().await.unwrap()
}

/// Tạo form bằng `ada`, trả `data`.
pub(super) async fn make(app: &TestApp, body: Value) -> Value {
    let answer = call(app, "ada", "POST", "/forms", Some(body)).await;
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    answer.json()["data"].clone()
}

pub(super) fn id(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

/// Người xem gửi form `key`; thân chưa có token form thì lấy một cái mới, như trang web làm.
pub(super) async fn send(app: &TestApp, key: &str, body: Value) -> TestResponse {
    let body = with_token(app, body).await;
    app.post(&format!("/api/v1/engage/public/forms/{key}/submissions"))
        .header("accept-language", "vi")
        .json(body)
        .send()
        .await
        .unwrap()
}

pub(super) async fn with_token(app: &TestApp, mut body: Value) -> Value {
    if body.get("form_token").is_none() {
        body["form_token"] = json!(form_token(app, "engage:form").await);
    }
    body
}

/// Bài gửi của form trong hộp thư, mới nhất trước.
pub(super) async fn inbox(app: &TestApp, form: &str, query: &str) -> Vec<Value> {
    let answer = call(app, "ada", "GET", &format!("/forms/{form}/submissions{query}"), None).await;
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
    answer.json()["data"].as_array().unwrap().clone()
}

/// Chạy hết hàng đợi job (mỗi lượt worker chỉ lấy vài job, job theo lịch cũng chen vào).
pub(super) async fn work(app: &TestApp) {
    while app.run_jobs().await.unwrap() > 0 {}
}

/// `(field, code)` của mọi lỗi, đã sắp.
pub(super) fn problems(answer: &TestResponse) -> Vec<(String, String)> {
    let mut found: Vec<_> = answer.json()["errors"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|e| (e["field"].as_str().unwrap().into(), e["code"].as_str().unwrap().into()))
        .collect();
    found.sort();
    found
}

pub(super) fn expected(list: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut list: Vec<_> = list.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect();
    list.sort();
    list
}

#[tokio::test]
async fn tao_doc_sua_xoa_form() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let form = make(&app, contact("lien-he")).await;
        assert_eq!(form["status"], "open");
        assert_eq!(form["fields_version"], 1);
        assert_eq!(form["retention_days"], 365);
        assert_eq!(form["submissions"], json!({"new": 0, "read": 0, "archived": 0, "spam": 0}));
        let path = format!("/forms/{}", id(&form));

        // Trùng khoá trong khách: 409.
        let again = call(&app, "ada", "POST", "/forms", Some(contact("lien-he"))).await;
        assert_eq!(again.status_code(), StatusCode::CONFLICT);
        assert_eq!(again.json()["code"], "engage.form_key_taken");

        // Đổi tên không sinh phiên bản trường mới; gửi lại đúng các trường cũ cũng không.
        let renamed = call(&app, "ada", "PATCH", &path, Some(json!({"name": "Hỏi đáp"}))).await;
        assert_eq!(renamed.status_code(), StatusCode::OK, "{}", renamed.json());
        let same =
            call(&app, "ada", "PATCH", &path, Some(json!({"fields": contact_fields()}))).await;
        assert_eq!(same.json()["data"]["fields_version"], 1);
        assert_eq!(same.json()["data"]["name"], "Hỏi đáp");
        let mut fields = contact_fields();
        fields[0]["label"]["vi"] = json!("Tên của bạn");
        let changed = call(&app, "ada", "PATCH", &path, Some(json!({"fields": fields}))).await;
        assert_eq!(changed.json()["data"]["fields_version"], 2);

        // Phiên bản cũ của `If-Match`: 412, kể cả khi đồng hồ đứng yên. Thiếu header: 428.
        let stale = app
            .patch(&format!("/api/v1/engage{path}"))
            .token("ada")
            .header("if-match", &format!("\"{}\"", form["version"].as_str().unwrap()))
            .json(json!({"name": "X"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);
        let missing =
            app.delete(&format!("/api/v1/engage{path}")).token("ada").send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::PRECONDITION_REQUIRED);

        let listed = call(&app, "ada", "GET", "/forms", None).await;
        assert_eq!(listed.json()["data"].as_array().unwrap().len(), 1);
        let gone = call(&app, "ada", "DELETE", &path, None).await;
        assert_eq!(gone.status_code(), StatusCode::NO_CONTENT);
        let read = call(&app, "ada", "GET", &path, None).await;
        assert_eq!(read.json()["code"], "engage.form_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dinh_nghia_sai_bao_moi_loi_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let body = json!({
            "key": "Liên hệ", "name": " ", "default_locale": "vi",
            "retention_days": 0,
            "allowed_origins": ["https://example.com/path"],
            "notify_emails": ["not-an-email"],
            "fields": [
                {"key": "A", "type": "text", "label": {"vi": "A"}},
                {"key": "b", "type": "text", "label": {"en": "B"}, "min": 1, "purpose": "other"},
                {"key": "b", "type": "select", "label": {"vi": "B"}},
                {"key": "c", "type": "select", "label": {"vi": "C"},
                 "options": [{"value": "x", "label": {"vi": "X"}}, {"value": " x ", "label": {"vi": "X"}}]},
                {"key": "d", "type": "text", "label": {"vi": "D"}, "min_length": 9, "max_length": 5},
                {"key": "e", "type": "email", "label": {"vi": "E"}, "max_length": 5},
                {"key": "f", "type": "hidden", "label": {"vi": "F"}, "required": true},
                {"key": "g", "type": "number", "label": {"vi": "G"}, "min": 5, "max": 1}
            ]
        });
        let answer = call(&app, "ada", "POST", "/forms", Some(body)).await;
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            problems(&answer),
            expected(&[
                ("key", "invalid"),
                ("name", "invalid"),
                ("retention_days", "range"),
                ("allowed_origins[0]", "invalid"),
                ("notify_emails[0]", "email"),
                ("fields[0].key", "invalid"),
                ("fields[1].label", "required"),
                ("fields[1].min", "not_allowed"),
                ("fields[1].purpose", "not_allowed"),
                ("fields[2].key", "duplicate"),
                ("fields[2].options", "length"),
                ("fields[3].options[1].value", "duplicate"),
                ("fields[4].min_length", "range"),
                ("fields[5].max_length", "not_allowed"),
                ("fields[6].required", "not_allowed"),
                ("fields[7].min", "range"),
                ("fields", "consent_required"),
            ])
        );
        // Lỗi có bản tiếng Việt.
        assert!(answer.text().contains("phải"), "{}", answer.text());
    })
    .await
    .unwrap();
}

/// Luật 91/2025/QH15 Điều 9: mỗi mục đích một ô, ô quảng cáo không bắt buộc, chữ đồng ý có ở mọi ngôn ngữ, không có giá trị
/// mặc định.
#[tokio::test]
async fn luat_ve_o_dong_y() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let create = async |fields: Value| {
            let mut body = contact("f");
            body["fields"] = fields;
            call(&app, "ada", "POST", "/forms", Some(body)).await
        };
        let consent = |purpose: &str, required: bool| {
            json!({"key": format!("c_{purpose}"), "type": "consent", "purpose": purpose, "required": required,
                   "label": {"vi": "Đồng ý"}})
        };
        let phone = json!({"key": "phone", "type": "phone", "label": {"vi": "Số điện thoại"}});
        let cases = [
            (json!([phone]), vec![("fields", "consent_required")]),
            (json!([phone, consent("processing", false)]), vec![("fields[1].required", "consent_required")]),
            // Chỉ có ô nhận quảng cáo thì chưa phải đồng ý xử lý yêu cầu.
            (json!([phone, consent("marketing", false)]), vec![("fields", "consent_required")]),
            (
                json!([phone, consent("processing", true), consent("marketing", true)]),
                vec![("fields[2].required", "consent_optional")],
            ),
            (
                json!([consent("processing", true), {"key": "x", "type": "consent", "required": true, "label": {"vi": "Y"}}]),
                vec![("fields[1].purpose", "duplicate")],
            ),
            // Form có tiếng Anh thì chữ đồng ý cũng phải có tiếng Anh.
            (
                json!([{"key": "p", "type": "phone", "label": {"vi": "SĐT", "en": "Phone"}}, consent("processing", true)]),
                vec![("fields[1].label", "required")],
            ),
        ];
        for (fields, wanted) in cases {
            let answer = create(fields.clone()).await;
            assert_eq!(problems(&answer), expected(&wanted), "{fields}");
        }
        // Không có chỗ khai giá trị mặc định.
        let mut ticked = consent("processing", true);
        ticked["default"] = json!(true);
        let answer = create(json!([phone, ticked])).await;
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        // Khảo sát chỉ có câu chọn thì không cần ô đồng ý.
        let survey = json!([{"key": "color", "type": "select", "label": {"vi": "Màu"},
                             "options": [{"value": "red", "label": {"vi": "Đỏ"}}]}]);
        assert_eq!(create(survey).await.status_code(), StatusCode::CREATED);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quyen_cua_tung_viec() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let form = make(&app, contact("a")).await;
        let path = format!("/forms/{}", id(&form));
        // Không quyền: mọi lệnh bị từ chối.
        for (method, path, body) in [
            ("GET", "/forms".to_owned(), None),
            ("POST", "/forms".to_owned(), Some(contact("b"))),
            ("GET", path.clone(), None),
            ("PATCH", path.clone(), Some(json!({"name": "X"}))),
            ("DELETE", path.clone(), None),
            ("GET", format!("{path}/submissions"), None),
            ("GET", format!("{path}/submissions/export"), None),
            (
                "POST",
                "/form-submissions/by-email/search".to_owned(),
                Some(json!({"email": "a@example.com"})),
            ),
            (
                "POST",
                "/form-submissions/by-email/delete".to_owned(),
                Some(json!({"email": "a@example.com"})),
            ),
        ] {
            let answer = call(&app, "eve", method, &path, body).await;
            assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{method} {path}");
        }
        // Chỉ quản lý form: tạo được, nhưng không đặt được email báo (thư mang câu trả lời), không thấy email báo đang đặt.
        let mut with_mail = contact("c");
        with_mail["notify_emails"] = json!(["max@example.com"]);
        let refused = call(&app, "max", "POST", "/forms", Some(with_mail)).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.json());
        let made = call(&app, "max", "POST", "/forms", Some(contact("c"))).await;
        assert_eq!(made.status_code(), StatusCode::CREATED);
        assert_eq!(made.json()["data"]["notify_emails"], Value::Null);
        assert_eq!(made.json()["data"]["submissions"], Value::Null);
        let emails = json!({"notify_emails": ["ada@example.com"]});
        let set = call(&app, "ada", "PATCH", &path, Some(emails)).await;
        assert_eq!(set.status_code(), StatusCode::OK);
        let steal = json!({"notify_emails": ["max@example.com"]});
        // `max` không đọc được form nên nhận 403 (biết form tồn tại vì được quản lý nó).
        let refused = call(&app, "max", "PATCH", &path, Some(steal)).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        let renamed = call(&app, "max", "PATCH", &path, Some(json!({"name": "Mới"}))).await;
        assert_eq!(renamed.status_code(), StatusCode::OK, "{}", renamed.json());
        assert!(!renamed.text().contains("ada@example.com"));
        // Không có quyền xoá.
        let refused = call(&app, "max", "DELETE", &path, None).await;
        assert!(matches!(refused.status_code(), StatusCode::FORBIDDEN | StatusCode::NOT_FOUND));
    })
    .await
    .unwrap();
}

/// Rút ngắn hạn lưu là xoá bài cũ: cần quyền xoá, và agent không tự làm được. Gửi `notify_emails` cần quyền đọc dù giá trị
/// không đổi (không dò được danh sách).
#[tokio::test]
async fn rut_ngan_han_luu_can_quyen_xoa() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::access::{ActorKind, Principal};
        let agent = Principal::new(uuid::Uuid::from_u128(0xa9e), ALL.map(str::to_owned))
            .with_actor_kind(ActorKind::Agent);
        let app = builder(test)
            .user("ada", 0xada, &ALL)
            .user("max", 0x3a0, &["engage.forms.manage"])
            .principal("agent", agent)
            .build()
            .await
            .unwrap();
        let mut body = contact("f");
        body["notify_emails"] = json!(["cskh@example.com"]);
        let path = format!("/forms/{}", id(&make(&app, body).await));
        let set = async |who: &str, body: Value| call(&app, who, "PATCH", &path, Some(body)).await;

        let shorter = json!({"retention_days": 1});
        let refused = set("max", shorter.clone()).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.text());
        assert_eq!(refused.json()["code"], "permission_denied");
        let refused = set("agent", shorter.clone()).await;
        assert_eq!(refused.json()["code"], "engage.form_retention_needs_person");
        let form = call(&app, "ada", "GET", &path, None).await.json();
        assert_eq!(form["data"]["retention_days"], 365);
        // Kéo dài thì không xoá gì: quyền quản lý là đủ. Hạn lưu báo cho người gửi nên thuộc phiên bản của form.
        let longer = set("max", json!({"retention_days": 400})).await;
        assert_eq!(longer.json()["data"]["fields_version"], 2, "{}", longer.text());
        assert_eq!(set("ada", shorter).await.status_code(), StatusCode::OK);
        for emails in [json!(["cskh@example.com"]), json!(["khac@example.com"])] {
            let answer = set("max", json!({"notify_emails": emails})).await;
            assert_eq!(answer.status_code(), StatusCode::FORBIDDEN);
        }
        // Agent xoá form hay bài gửi qua REST: chờ người duyệt, chưa xoá gì.
        let mut body = filled("Ada", "ada@example.com");
        body["fields_version"] = json!(3);
        assert_eq!(send(&app, "f", body).await.status_code(), StatusCode::OK);
        let form = path.trim_start_matches("/forms/");
        let sent = format!("/form-submissions/{}", id(&inbox(&app, form, "").await[0]));
        for path in [&path, &sent] {
            let full = format!("/api/v1/engage{path}");
            let read = app.get(&full).token("ada").send().await.unwrap();
            let asked = app.request(autoxide_testkit::http::Method::DELETE, &full).token("agent");
            let asked = asked.header("if-match", read.header("etag")).send().await.unwrap();
            assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
            assert_eq!(call(&app, "ada", "GET", path, None).await.status_code(), StatusCode::OK);
        }
    })
    .await
    .unwrap();
}

/// Ghi đồng thời: khoá form chỉ một người lấy được; cùng `If-Match` chỉ một lần sửa qua, không sinh hai phiên bản trùng số.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tao_va_sua_dong_thoi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let create = || call(&app, "ada", "POST", "/forms", Some(contact("f")));
        let (a, b, c) = tokio::join!(create(), create(), create());
        let mut made: Vec<_> = [&a, &b, &c].iter().map(|answer| answer.status_code()).collect();
        made.sort();
        assert_eq!(made, [StatusCode::CREATED, StatusCode::CONFLICT, StatusCode::CONFLICT]);

        let listed = call(&app, "ada", "GET", "/forms", None).await.json();
        let form = listed["data"][0].clone();
        send(&app, "f", filled("Ada", "ada@example.com")).await;
        let sent = inbox(&app, &id(&form), "").await[0].clone();
        let patch = async |path: String, version: &Value, body: Value| {
            app.patch(&format!("/api/v1/engage{path}"))
                .token("ada")
                .header("if-match", &format!("\"{}\"", version.as_str().unwrap()))
                .json(body)
                .send()
                .await
                .unwrap()
                .status_code()
        };
        let edit = |label: &str| {
            let mut fields = contact_fields();
            fields[0]["label"]["vi"] = json!(label);
            patch(format!("/forms/{}", id(&form)), &form["version"], json!({"fields": fields}))
        };
        let (a, b) = tokio::join!(edit("Một"), edit("Hai"));
        let mut both = [a, b];
        both.sort();
        assert_eq!(both, [StatusCode::OK, StatusCode::PRECONDITION_FAILED]);
        let after = call(&app, "ada", "GET", &format!("/forms/{}", id(&form)), None).await.json();
        assert_eq!(after["data"]["fields_version"], 2);
        let mark = |status: &str| {
            let path = format!("/form-submissions/{}", id(&sent));
            patch(path, &sent["version"], json!({"status": status}))
        };
        let (a, b) = tokio::join!(mark("read"), mark("archived"));
        let mut both = [a, b];
        both.sort();
        assert_eq!(both, [StatusCode::OK, StatusCode::PRECONDITION_FAILED]);
    })
    .await
    .unwrap();
}

/// Tool MCP cùng kết quả, cùng lỗi như REST.
#[tokio::test]
async fn tool_nhu_rest() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let run = async |name: &str, args: Value| {
            let answer = ada.call_tool(tool(name, args)).await.unwrap();
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        };
        let (error, made) = run("engage.create_form", contact("lien-he")).await;
        assert!(!error, "{made}");
        let form = made["data"].clone();
        let rest = call(&app, "ada", "GET", &format!("/forms/{}", id(&form)), None).await;
        assert_eq!(rest.json()["data"], form);

        let (error, wrong) = run("engage.create_form", {
            let mut body = contact("x");
            body["fields"] = json!([{"key": "a", "type": "file"}]);
            body
        })
        .await;
        assert!(error);
        assert_eq!(wrong["errors"][0]["field"], "fields", "{wrong}");

        send(&app, "lien-he", filled("Ada", "ada@example.com")).await;
        let (_, list) = run("engage.list_form_submissions", json!({"form_id": id(&form)})).await;
        let sent = &list["data"][0];
        assert_eq!(sent["answers"][0]["value"], "Ada");
        let (_, one) = run("engage.get_form_submission", json!({"id": id(sent)})).await;
        assert_eq!(one["data"], *sent);
        let mark = json!({"id": id(sent), "version": sent["version"], "status": "read"});
        let (error, marked) = run("engage.set_form_submission_status", mark.clone()).await;
        assert!(!error, "{marked}");
        assert_eq!(marked["data"]["status"], "read");
        let (error, stale) = run("engage.set_form_submission_status", mark).await;
        assert!(error);
        assert_eq!(stale["code"], "precondition_failed");

        let closing = json!({"id": id(&form), "version": "*", "status": "closed"});
        let (error, closed) = run("engage.update_form", closing).await;
        assert!(!error, "{closed}");
        assert_eq!(closed["data"]["status"], "closed");
        let (error, _) =
            run("engage.delete_form_submission", json!({"id": id(sent), "version": "*"})).await;
        assert!(!error);
        let (error, _) = run("engage.delete_form", json!({"id": id(&form), "version": "*"})).await;
        assert!(!error);
        let (_, list) = run("engage.list_forms", json!({})).await;
        assert_eq!(list["data"], json!([]));

        // Thiếu quyền thì tool không hiện.
        let eve = app.mcp("eve").await.unwrap();
        let shown = eve.list_all_tools().await.unwrap();
        assert!(!shown.iter().any(|tool| tool.name.contains("form")));
        ada.cancel().await.unwrap();
        eve.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
