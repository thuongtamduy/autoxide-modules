//! Test dữ liệu cá nhân của phần form: xem / xoá theo email, theo tài khoản, hạn lưu, event và nhật ký không mang câu trả lời.

use autoxide_kernel::access::{Grant, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::Duration;
use serde_json::{Value, json};
use uuid::Uuid;

use super::forms::*;
use super::kit::SqlQueries as _;
use super::*;
use crate::forms::{FormsPerson, SubmissionEmailRow, SubmissionRow, VersionRow, plus_days};
use crate::people::{People, PersonPart as _};

async fn stored(app: &TestApp) -> Vec<SubmissionRow> {
    autoxide_testkit::all_tenants(app.database()).read().find().all().await.unwrap()
}

async fn stored_emails(app: &TestApp) -> Vec<SubmissionEmailRow> {
    autoxide_testkit::all_tenants(app.database()).read().find().all().await.unwrap()
}

#[tokio::test]
async fn xem_va_xoa_moi_bai_cua_mot_email() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        make(&app, contact("a")).await;
        let mut other = contact("b");
        // Email nằm trong trường chữ thường vẫn tìm được.
        other["fields"][1] = json!({"key": "email", "type": "text", "label": {"vi": "Email bạn bè", "en": "Friend"}});
        make(&app, other).await;
        send(&app, "a", filled("Ada", "Ada@Example.com")).await;
        send(&app, "b", filled("Ada B", " ada@example.com ")).await;
        let mut spam = filled("Ada C", "ada@example.com");
        spam["trap"] = json!("x");
        send(&app, "a", spam).await;
        send(&app, "a", filled("Bob", "bob@example.com")).await;

        let body = json!({"email": "ADA@example.com"});
        let search = "/form-submissions/by-email/search";
        let found = call(&app, "ada", "POST", search, Some(body.clone())).await;
        assert_eq!(found.status_code(), StatusCode::OK, "{}", found.json());
        assert_eq!(found.json()["data"].as_array().unwrap().len(), 3);
        assert!(!found.text().contains("bob@example.com"));
        let wrong = call(&app, "ada", "POST", search, Some(json!({"email": "x"}))).await;
        assert_eq!(problems(&wrong), expected(&[("email", "email")]));

        let erase = "/form-submissions/by-email/delete";
        let erased = call(&app, "ada", "POST", erase, Some(body.clone())).await;
        assert_eq!(erased.json()["data"], json!({"deleted": 3}));
        assert_eq!(call(&app, "ada", "POST", erase, Some(body)).await.json()["data"]["deleted"], 0);
        let left = stored(&app).await;
        assert_eq!(left.len(), 1);
        assert!(left[0].answers.contains("bob@example.com"));
        assert_eq!(stored_emails(&app).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Bài gửi lúc đang đăng nhập đi theo tài khoản: có trong bản xuất, mất khi tài khoản bị xoá. API key của máy chủ gửi hộ thì
/// không gắn vào chủ key; khảo sát không xin đồng ý thì không gắn vào ai.
#[tokio::test]
async fn bai_theo_tai_khoan() {
    TestDatabase::run(async |test| {
        let person = Uuid::from_u128(0xbed);
        let key = Principal::with_grants(person, Vec::<(String, Grant)>::new())
            .via_api_key(Uuid::from_u128(0x11));
        let app = builder(test)
            .user("ada", 0xada, &ALL)
            .user("bea", 0xbed, &[])
            .principal("server", key)
            .build()
            .await
            .unwrap();
        app.clock().set(app.clock().now());
        make(&app, contact("f")).await;
        let mut survey = contact("s");
        survey["fields"] = json!([{"key": "color", "type": "select", "label": {"vi": "Màu"},
                                   "options": [{"value": "red", "label": {"vi": "Đỏ"}}]}]);
        make(&app, survey).await;
        let as_user = async |who: &str, form: &str, body: Value| {
            let uri = format!("/api/v1/engage/public/forms/{form}/submissions");
            let answer = app.post(&uri).token(who).json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        };
        as_user("bea", "f", filled("Bea", "bea@example.com")).await;
        as_user("server", "f", filled("Khách", "khach@example.com")).await;
        let vote = json!({"answers": {"color": "red"}, "fields_version": 1, "locale": "vi"});
        as_user("bea", "s", vote).await;
        let owners: Vec<Option<Uuid>> = stored(&app).await.iter().map(|row| row.user_id).collect();
        assert_eq!(owners.iter().filter(|owner| **owner == Some(person)).count(), 1, "{owners:?}");

        let tenant = app.default_tenant();
        let export = FormsPerson.export(&tenant, person).await.unwrap();
        assert_eq!(export["submissions"].as_array().unwrap().len(), 1);
        assert_eq!(export["submissions"][0]["answers"]["name"], "Bea");
        assert_eq!(export["submissions"][0]["consents"][0]["field"], "agree");
        let admin = Uuid::from_u128(0xada);
        let export = FormsPerson.export(&tenant, admin).await.unwrap();
        assert_eq!(export["forms_created"].as_array().unwrap().len(), 2);

        // Nhận lại cùng event vô hại.
        for user in [person, person, admin] {
            FormsPerson.forget(&tenant, user).await.unwrap();
        }
        let left = stored(&app).await;
        assert_eq!(left.len(), 2);
        assert!(left.iter().all(|row| row.user_id.is_none()));
        assert_eq!(stored_emails(&app).await.len(), 1);
        let export = FormsPerson.export(&tenant, admin).await.unwrap();
        assert_eq!(export["forms_created"], json!([]));
        assert_eq!(
            call(&app, "ada", "GET", "/forms", None).await.json()["data"].as_array().unwrap().len(),
            2
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_xoa_theo_han_luu() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        // Job theo lịch thật: đồng hồ đi thêm một giờ thì lịch hằng giờ tới lượt.
        let clean = async || {
            app.clock().advance(Duration::from_hours(1));
            work(&app).await;
        };
        let names = async || {
            let mut names: Vec<String> = stored(&app)
                .await
                .iter()
                .map(|row| {
                    let answers: Value = serde_json::from_str(&row.answers).unwrap();
                    answers["name"].as_str().unwrap().to_owned()
                })
                .collect();
            names.sort();
            names
        };
        let mut short = contact("ngan");
        short["retention_days"] = json!(10);
        make(&app, short).await;
        let long = make(&app, contact("dai")).await;
        send(&app, "ngan", filled("Ngắn", "a@example.com")).await;
        send(&app, "dai", filled("Dài", "b@example.com")).await;
        let mut spam = filled("Spam", "c@example.com");
        spam["trap"] = json!("x");
        send(&app, "dai", spam).await;
        clean().await;
        assert_eq!(stored(&app).await.len(), 3);

        app.clock().advance(Duration::from_days(11));
        clean().await;
        assert_eq!(names().await, ["Dài", "Spam"]);
        app.clock().advance(Duration::from_days(20));
        clean().await;
        assert_eq!(names().await, ["Dài"]);
        assert_eq!(stored_emails(&app).await.len(), 1);

        // Rút ngắn hạn của form: bài cũ cũng theo hạn mới, `expires_at` nói đúng. Kéo dài thì không kéo dài bài cũ.
        let path = format!("/forms/{}", id(&long));
        send(&app, "dai", filled("Mới", "d@example.com")).await;
        call(&app, "ada", "PATCH", &path, Some(json!({"retention_days": 30}))).await;
        clean().await;
        clean().await;
        assert_eq!(names().await, ["Mới"], "31 days old, now kept 30 days");
        let row = stored(&app).await.remove(0);
        assert_eq!(row.expires_at, plus_days(row.created_at, 30));
        call(&app, "ada", "PATCH", &path, Some(json!({"retention_days": 3650}))).await;
        app.clock().advance(Duration::from_days(366));
        clean().await;
        assert_eq!(names().await, Vec::<String>::new());
        // Chạy lại vô hại.
        clean().await;
    })
    .await
    .unwrap();
}

/// Event (vào nhật ký, webhook) và hàng đợi job không mang câu trả lời hay email; đọc bài gửi có ghi nhật ký đọc.
#[tokio::test]
async fn event_va_job_khong_mang_du_lieu_ca_nhan() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut body = contact("f");
        body["notify_emails"] = json!(["cskh@example.com"]);
        let form = make(&app, body).await;
        send(&app, "f", filled("TÊN-RIÊNG", "rieng@example.com")).await;
        let sent = inbox(&app, &id(&form), "").await[0].clone();
        call(&app, "ada", "GET", &format!("/forms/{}/submissions/export", id(&form)), None).await;
        call(&app, "ada", "DELETE", &format!("/form-submissions/{}", id(&sent)), None).await;

        let everyone = autoxide_testkit::all_tenants(app.database());
        let read = everyone.read();
        // raw-sql: test đọc bảng của kernel (outbox, hàng đợi), module không có record cho chúng.
        let events: Vec<(String, String)> = read
            .sql("SELECT name, CAST(payload AS TEXT) FROM engage_events ORDER BY id")
            .all()
            .await
            .unwrap();
        let names: Vec<&str> = events.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            ["engage.form_created", "engage.form_submission_received", "engage.form_submission_deleted"]
        );
        // raw-sql: như trên.
        let jobs: Vec<(String,)> =
            read.sql("SELECT CAST(payload AS TEXT) FROM engage_jobs").all().await.unwrap();
        // Thư báo xếp thẳng vào hàng đợi của `mail` cùng transaction: không job nào của `engage` phải mang dữ liệu để gửi thư.
        assert_eq!(jobs.len(), 0, "{jobs:?}");
        let texts = events.iter().map(|(_, text)| text).chain(jobs.iter().map(|(text,)| text));
        for text in texts {
            for secret in ["TÊN-RIÊNG", "rieng@example.com", "cskh@example.com"] {
                assert!(!text.contains(secret), "{text}");
            }
        }
        // raw-sql: như trên.
        let reads: Vec<(String,)> = read
            .sql("SELECT CAST(payload AS TEXT) FROM kernel_events WHERE name = 'kernel.sensitive_data_read'")
            .all()
            .await
            .unwrap();
        assert_eq!(reads.len(), 2, "{reads:?}");
        assert!(reads[0].0.contains(&id(&sent)) && reads[1].0.contains(&id(&form)));
    })
    .await
    .unwrap();
}

/// Module bị tắt: dữ liệu đang giữ vẫn được xoá theo hạn lưu, vẫn có trong bản xuất của người dùng.
#[tokio::test]
async fn module_tat_van_don_va_xuat() {
    TestDatabase::run(async |test| {
        let person = Uuid::from_u128(0xbed);
        let on =
            builder(test).user("ada", 0xada, &ALL).user("bea", 0xbed, &[]).build().await.unwrap();
        on.clock().set(on.clock().now());
        let mut body = contact("f");
        body["retention_days"] = json!(10);
        make(&on, body).await;
        let sent = on
            .post("/api/v1/engage/public/forms/f/submissions")
            .token("bea")
            .json(filled("Bea", "bea@example.com"))
            .send()
            .await
            .unwrap();
        assert_eq!(sent.status_code(), StatusCode::OK);
        drop(on);

        let off = TestApp::builder(test)
            .module(super::base::Stub("auth"))
            .module(super::base::Stub("mail"))
            .module(content::module())
            .module_turned_off(crate::module())
            .build()
            .await
            .unwrap();
        let all = off.modules().personal_data();
        let export = all.export(&off.default_tenant(), person).await.unwrap();
        assert_eq!(export["engage"]["forms"]["submissions"][0]["answers"]["name"], "Bea");
        work(&off).await;
        assert_eq!(stored(&off).await.len(), 1);
        off.clock().advance(Duration::from_days(11));
        work(&off).await;
        assert_eq!(stored(&off).await.len(), 0);
        assert_eq!(stored_emails(&off).await.len(), 0);
    })
    .await
    .unwrap();
}

/// Form hơn một lượt xoá (500 bài): xoá theo từng đoạn, không sót gì.
#[tokio::test]
async fn xoa_form_nhieu_bai() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let form = make(&app, contact("f")).await;
        send(&app, "f", filled("Ada", "ada@example.com")).await;
        let (row, email) = (stored(&app).await.remove(0), stored_emails(&app).await.remove(0));
        let ids: Vec<Uuid> = (0..1_200).map(|_| Uuid::now_v7()).collect();
        let write = app.default_tenant().db().begin_write().await.unwrap();
        let rows = ids.iter().map(|id| SubmissionRow { id: *id, ..row.clone() });
        write.insert_many(rows).exec().await.unwrap();
        let emails = ids.iter().map(|id| SubmissionEmailRow {
            id: Uuid::now_v7(),
            submission_id: *id,
            ..email.clone()
        });
        write.insert_many(emails).exec().await.unwrap();
        write.commit().await.unwrap();
        let path = format!("/forms/{}", id(&form));
        let gone = call(&app, "ada", "DELETE", &path, None).await;
        assert_eq!(gone.status_code(), StatusCode::NO_CONTENT, "{}", gone.text());
        assert_eq!(stored(&app).await.len() + stored_emails(&app).await.len(), 0);
        assert_eq!(
            call(&app, "ada", "GET", &path, None).await.status_code(),
            StatusCode::NOT_FOUND
        );
        let everyone = autoxide_testkit::all_tenants(app.database());
        let read = everyone.read();
        // raw-sql: test đọc bảng của kernel (outbox), module không có record cho nó. Form nhiều bài được đóng trước khi xoá.
        let events: Vec<(String,)> =
            read.sql("SELECT name FROM engage_events ORDER BY id").all().await.unwrap();
        let last: Vec<&str> = events.iter().rev().take(2).map(|(name,)| name.as_str()).collect();
        assert_eq!(last, ["engage.form_deleted", "engage.form_updated"]);
        assert_eq!(read.find::<VersionRow>().count().await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Xoá theo email, xoá cả form, và job dọn cùng chạy trên các bài đó: không lệnh nào lỗi, không sót dòng nào.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cac_viec_xoa_dong_thoi() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        for round in 0..6 {
            let key = format!("f{round}");
            let form = make(&app, contact(&key)).await;
            let write = app.default_tenant().db().begin_write().await.unwrap();
            for n in 0..40 {
                let id = Uuid::now_v7();
                let (row, email) = rows(&form, id, n, app.clock().now());
                write.insert(row).exec().await.unwrap();
                write.insert(email).exec().await.unwrap();
            }
            write.commit().await.unwrap();
            app.clock().advance(Duration::from_hours(1));
            let erase = call(
                &app,
                "ada",
                "POST",
                "/form-submissions/by-email/delete",
                Some(json!({"email": "ada@example.com"})),
            );
            let path = format!("/forms/{}", id(&form));
            let (erased, gone, cleaned) =
                tokio::join!(erase, call(&app, "ada", "DELETE", &path, None), async {
                    work(&app).await;
                    true
                });
            assert_eq!(erased.status_code(), StatusCode::OK, "{}", erased.text());
            assert_eq!(gone.status_code(), StatusCode::NO_CONTENT, "{}", gone.text());
            assert!(cleaned);
            assert_eq!(stored(&app).await.len() + stored_emails(&app).await.len(), 0);
        }
    })
    .await
    .unwrap();
}

/// Một bài của form (đã hết hạn khi `n` chẵn) và dòng email của nó, ghi thẳng vào bảng.
fn rows(
    form: &Value,
    submission: Uuid,
    n: u32,
    now: autoxide_kernel::time::Timestamp,
) -> (SubmissionRow, SubmissionEmailRow) {
    let form_id: Uuid = id(form).parse().unwrap();
    let org_id: Uuid = form["org_id"].as_str().unwrap().parse().unwrap();
    // Một khách mặc định: nút gốc mang chính id của khách.
    let tenant_id =
        autoxide_kernel::db::TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(org_id));
    let ends = if n.is_multiple_of(2) { now } else { plus_days(now, 30) };
    let row = SubmissionRow {
        id: submission,
        tenant_id,
        org_id,
        form_id,
        form_version: 1,
        status: "new".to_owned(),
        spam_reason: None,
        answers: "{}".to_owned(),
        consents: "[]".to_owned(),
        locale: "vi".to_owned(),
        page_url: None,
        submission_key: None,
        content_hash: String::new(),
        user_id: None,
        created_at: now,
        updated_at: now,
        kept_until: ends,
        expires_at: ends,
    };
    let email = SubmissionEmailRow {
        id: Uuid::now_v7(),
        tenant_id,
        org_id,
        form_id,
        submission_id: submission,
        email: "ada@example.com".to_owned(),
    };
    (row, email)
}

/// Người gửi bài lúc đang đăng nhập và người lập form được nêu cho lượt quét mỗi đêm của `privacy`; bài của khách vãng lai thì không nêu ai.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    use crate::forms::FormRow;
    TestDatabase::run(async |test| {
        let app = builder(test).user("ada", 0xada, &ALL).user("bea", 0xbed, &[]).build().await.unwrap();
        app.clock().set(app.clock().now());
        make(&app, contact("f")).await;
        for (who, name) in [("bea", "Bea"), ("", "Khách")] {
            let uri = "/api/v1/engage/public/forms/f/submissions";
            let body = super::forms::with_token(&app, filled(name, &format!("{}@example.com", name.len())));
            let mut request = app.post(uri).json(body.await);
            if !who.is_empty() {
                request = request.token(who);
            }
            let answer = request.send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        }
        let (people, tenant) = (People { parts: vec![Arc::new(FormsPerson)] }, app.default_tenant());
        let mut known = [0xada, 0xbed].map(Uuid::from_u128);
        known.sort_unstable();
        assert_eq!(modules_common::people_check::listed(&people, &tenant).await.unwrap(), known);
        modules_common::person_marks!(people, tenant, [FormRow[ID] CREATED_BY, SubmissionRow[ID] USER_ID]);
    })
    .await
    .unwrap();
}
