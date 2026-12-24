//! Test hộp thư: lọc, đổi trạng thái, xoá, phân trang, xuất CSV.

use autoxide_kernel::time::Duration;
use serde_json::{Value, json};

use super::forms::*;
use super::*;

async fn patch(app: &TestApp, who: &str, id: &str, status: &str) -> autoxide_testkit::TestResponse {
    call(app, who, "PATCH", &format!("/form-submissions/{id}"), Some(json!({"status": status})))
        .await
}

#[tokio::test]
async fn doi_trang_thai_loc_va_xoa() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let form = make(&app, contact("f")).await;
        for name in ["Ada", "Bob", "Cam"] {
            send(&app, "f", filled(name, &format!("{}@example.com", name.to_lowercase()))).await;
        }
        let all = inbox(&app, &id(&form), "").await;
        let (cam, bob, ada) = (id(&all[0]), id(&all[1]), id(&all[2]));
        // Người chỉ có `review` đổi được trạng thái nhưng không nhận câu trả lời.
        let marked = patch(&app, "rev", &ada, "read").await;
        assert_eq!(marked.status_code(), StatusCode::OK, "{}", marked.json());
        assert!(!marked.text().contains("ada@example.com"), "{}", marked.text());
        let read = call(&app, "rev", "GET", &format!("/form-submissions/{ada}"), None).await;
        assert_eq!(read.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(patch(&app, "max", &ada, "new").await.status_code(), StatusCode::FORBIDDEN);
        let wrong = patch(&app, "rev", &ada, "xong").await;
        assert_eq!(problems(&wrong), expected(&[("status", "choice")]));

        patch(&app, "ada", &bob, "archived").await;
        for (query, wanted) in [
            ("?status=new", vec![&cam]),
            ("?status=read", vec![&ada]),
            ("?status=archived", vec![&bob]),
        ] {
            let found: Vec<String> = inbox(&app, &id(&form), query).await.iter().map(id).collect();
            assert_eq!(found.iter().collect::<Vec<_>>(), wanted, "{query}");
        }
        let counts = call(&app, "ada", "GET", &format!("/forms/{}", id(&form)), None).await;
        let wanted = json!({"new": 1, "read": 1, "archived": 1, "spam": 0});
        assert_eq!(counts.json()["data"]["submissions"], wanted);

        // Phiên bản cũ: 412, dù đồng hồ đứng yên.
        let stale = app
            .patch(&format!("/api/v1/engage/form-submissions/{ada}"))
            .token("ada")
            .header("if-match", &format!("\"{}\"", all[2]["version"].as_str().unwrap()))
            .json(json!({"status": "archived"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);

        let path = format!("/form-submissions/{cam}");
        let refused = call(&app, "rev", "DELETE", &path, None).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(
            call(&app, "ada", "DELETE", &path, None).await.status_code(),
            StatusCode::NO_CONTENT
        );
        let gone = call(&app, "ada", "GET", &path, None).await;
        assert_eq!(gone.json()["code"], "engage.form_submission_not_found");
    })
    .await
    .unwrap();
}

/// Đánh dấu spam thì hạn xoá còn 30 ngày; bỏ khỏi spam thì về hạn của form.
#[tokio::test]
async fn spam_xoa_som_hon() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let form = make(&app, contact("f")).await;
        send(&app, "f", filled("Ada", "ada@example.com")).await;
        let sent = inbox(&app, &id(&form), "").await[0].clone();
        let day = |days| (app.clock().now() + Duration::from_days(days)).to_json_string();
        assert_eq!(sent["expires_at"], day(365));
        let spam = patch(&app, "ada", &id(&sent), "spam").await;
        assert_eq!(spam.json()["data"]["expires_at"], day(30));
        assert_eq!(inbox(&app, &id(&form), "?status=spam").await[0]["spam_reason"], "manual");
        // Form kéo dài hạn trong lúc đó: bài cũ vẫn chỉ được giữ tới hạn đã báo cho người gửi.
        let path = format!("/forms/{}", id(&form));
        call(&app, "ada", "PATCH", &path, Some(json!({"retention_days": 3000}))).await;
        let back = patch(&app, "ada", &id(&sent), "new").await;
        assert_eq!(back.json()["data"]["expires_at"], day(365));
        assert_eq!(inbox(&app, &id(&form), "").await[0]["spam_reason"], Value::Null);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn phan_trang_va_so_cau_truy_van_khong_theo_so_bai() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let form = make(&app, contact("f")).await;
        for n in 0..5 {
            send(&app, "f", filled(&format!("N{n}"), &format!("n{n}@example.com"))).await;
        }
        let path = format!("/forms/{}/submissions", id(&form));
        let first = call(&app, "ada", "GET", &format!("{path}?limit=2"), None).await.json();
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap();
        let next =
            call(&app, "ada", "GET", &format!("{path}?limit=2&cursor={cursor}"), None).await.json();
        let names = |page: &Value| -> Vec<String> {
            let rows = page["data"].as_array().unwrap();
            rows.iter().map(|r| r["answers"][0]["value"].as_str().unwrap().to_owned()).collect()
        };
        assert_eq!(
            (names(&first), names(&next)),
            (vec!["N4".into(), "N3".into()], vec!["N2".into(), "N1".into()])
        );

        let cost = async |limit: u32| {
            let uri = format!("{path}?limit={limit}");
            app.statements(call(&app, "ada", "GET", &uri, None)).await.1.len()
        };
        assert_eq!(cost(1).await, cost(5).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_csv() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let form = make(&app, contact("lien-he")).await;
        let mut evil = filled("=HYPERLINK(\"http://x\")", "ada@example.com");
        evil["answers"]["message"] = json!("@cmd \"a\", b\ndòng hai");
        send(&app, "lien-he", evil).await;
        app.clock().advance(Duration::from_days(2));
        // Bài thứ hai theo phiên bản sau, có thêm trường và không còn trường `message`.
        let mut fields = contact_fields();
        fields[2] = json!({"key": "phone", "type": "phone", "label": {"vi": "SĐT", "en": "Phone"}});
        let path = format!("/forms/{}", id(&form));
        call(&app, "ada", "PATCH", &path, Some(json!({"fields": fields}))).await;
        let answers = json!({"name": "Bob", "phone": "+84 901 234 567", "agree": true});
        send(&app, "lien-he", json!({"answers": answers, "fields_version": 2, "locale": "vi"}))
            .await;

        let answer = call(&app, "ada", "GET", &format!("{path}/submissions/export"), None).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert!(answer.header("content-type").starts_with("text/csv"));
        assert!(answer.header("content-disposition").contains("lien-he.csv"));
        assert_eq!(answer.header("cache-control"), "no-store");
        let file = answer.text();
        let mut lines = file.trim_start_matches('\u{feff}').split("\r\n");
        assert_eq!(
            lines.next().unwrap(),
            "\"submission_id\",\"sent_at\",\"status\",\"fields_version\",\"locale\",\"page_url\",\
             \"name\",\"email\",\"phone\",\"agree\",\"news\",\"message\""
        );
        let first = lines.next().unwrap();
        assert!(first.contains(",\"'=HYPERLINK(\"\"http://x\"\")\","), "{first}");
        assert!(first.ends_with(",\"'@cmd \"\"a\"\", b\ndòng hai\""), "{first}");
        assert!(lines.next().unwrap().contains(",\"'+84 901 234 567\","));

        // Lọc theo ngày.
        let from = app.clock().now().to_json_string();
        let part =
            call(&app, "ada", "GET", &format!("{path}/submissions/export?from={from}"), None).await;
        assert!(part.text().contains("Bob") && !part.text().contains("HYPERLINK"));
        let refused = call(&app, "rev", "GET", &format!("{path}/submissions/export"), None).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}
