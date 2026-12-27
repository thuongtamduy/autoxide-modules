//! Ô tìm kiếm chung và số liệu tổng quan của core hỏi module này.

use super::*;

async fn found(app: &TestApp, who: &str, q: &str) -> Vec<String> {
    let uri = format!("/api/v1/kernel/find?limit=20&q={q}");
    let answer = ok(app, "GET", &uri, who, None).await;
    assert_eq!(answer["incomplete"], json!([]), "{answer}");
    let groups = answer["groups"].as_array().unwrap().iter();
    let groups = groups.filter(|group| group["kind"] == "customers.customer");
    groups
        .flat_map(|group| group["items"].as_array().unwrap())
        .map(|item| text(&item["title"]))
        .collect()
}

async fn figures(app: &TestApp, who: &str) -> Vec<(String, i64)> {
    let shown = ok(app, "GET", "/api/v1/kernel/figures", who, None).await;
    let own =
        shown.as_array().unwrap().iter().filter(|one| text(&one["id"]).starts_with("customers."));
    own.map(|one| (text(&one["id"]), one["count"].as_i64().unwrap())).collect()
}

#[tokio::test]
async fn chi_ra_khi_go_tron_email_hay_so() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        customer(
            &app,
            "boss",
            json!({"name": "Ada Example", "email": "ada@example.com", "phone": "0912345678"}),
        )
        .await;
        for q in [
            "ada%40example.com",
            "ADA%40Example.com",
            "0912345678",
            "0912%20345%20678",
            "%2B84912345678",
        ] {
            assert_eq!(found(&app, "boss", q).await, ["Ada Example"], "{q}");
        }
        for q in ["ada", "Ada%20Example", "0912", "ada%40example"] {
            assert_eq!(found(&app, "boss", q).await, Vec::<String>::new(), "{q}");
        }
        assert_eq!(found(&app, "lan", "0912345678").await, Vec::<String>::new());
        let reads = super::customers::kit::events(&app, "kernel_events").await;
        assert_eq!(
            reads.iter().filter(|(name, _)| name == "kernel.sensitive_data_read").count(),
            5
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_lieu_bang_danh_sach() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let old = customer(&app, "boss", json!({"name": "Cũ", "email": "ada@example.com"})).await;
        let write = app.default_tenant().db().begin_write().await.unwrap();
        let long_ago = autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(24 * 8);
        let row = crate::entity::Customer::ID.eq(uuid(&old));
        write
            .update::<crate::entity::Customer>()
            .set(crate::entity::Customer::CREATED_AT, long_ago)
            .filter(row)
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        customer(&app, "boss", json!({"name": "Mới"})).await;
        ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan", "email": "ada@example.com"})))
            .await;
        let mut shown = figures(&app, "boss").await;
        shown.sort();
        assert_eq!(
            shown,
            [
                ("customers.duplicates".to_owned(), 1),
                ("customers.members".to_owned(), 0),
                ("customers.new".to_owned(), 2)
            ]
        );
        assert!(figures(&app, "lan").await.is_empty());
    })
    .await
    .unwrap();
}
