//! Website nhận ra qua TÊN MIỀN gắn nút tổ chức: website không gửi `site` mà khách vào bằng tên miền của một chi nhánh thì
//! thấy đúng nội dung của chi nhánh đó. Chạy trên SQLite và PostgreSQL.

use std::sync::Arc;

use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::org_tests::{app_with, entry, id, publish};
use crate::support_tests::{Nodes, OrgNodes};

async fn attach(app: &TestApp, domain: &str, org: OrgId) {
    let list = app.get("/api/v1/kernel/domains").token("boss").send().await.unwrap().json();
    let rows = list["data"].as_array().unwrap();
    let row = rows.iter().find(|row| row["domain"] == domain).unwrap();
    let uri = format!("/api/v1/kernel/domains/{}", row["id"].as_str().unwrap());
    let body = json!({"org_id": org.as_uuid()});
    let answer = app.patch(&uri).token("boss").json(body).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

async fn fetch(app: &TestApp, host: &str, uri: &str) -> (StatusCode, String) {
    let answer = app.get(&format!("/api/v1/content/public{uri}")).host(host).send().await.unwrap();
    (answer.status_code(), answer.text())
}

async fn slugs(app: &TestApp, host: &str, query: &str) -> Vec<String> {
    let (status, body) = fetch(app, host, &format!("/entries?locale=vi&order=asc{query}")).await;
    assert_eq!(status, StatusCode::OK, "{host}{query}: {body}");
    let page: Value = serde_json::from_str(&body).unwrap();
    let rows = page["data"].as_array().unwrap();
    rows.iter().map(|row| row["slug"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn ten_mien_cua_chi_nhanh_la_website_cua_chi_nhanh() {
    TestDatabase::run(async |test| {
        let (app, tree) = app_with(test, |builder| {
            ["www.test", "root.test", "a.test", "b.test"]
                .into_iter()
                .fold(builder.provide::<dyn OrgNodes>(Arc::new(Nodes)), |builder, domain| {
                    builder.domain("default", domain)
                })
        })
        .await;
        attach(&app, "root.test", tree.root).await;
        attach(&app, "a.test", tree.a).await;
        attach(&app, "b.test", tree.b).await;
        for (who, org, slug) in
            [("boss", tree.root, "chung"), ("north", tree.a, "bai-a"), ("south", tree.b, "bai-b")]
        {
            let made = entry(&app, who, Some(org), "post", slug, slug).await;
            publish(&app, who, &id(&made)).await;
        }

        // Tên miền không gắn nút, hay gắn nút gốc: cả khách, như khi không gửi `site`.
        assert_eq!(slugs(&app, "www.test", "").await, ["chung", "bai-a", "bai-b"]);
        assert_eq!(slugs(&app, "root.test", "").await, ["chung", "bai-a", "bai-b"]);
        // Tên miền gắn nút: nội dung của nút và các nút trên, không cần khai `content.sites`.
        assert_eq!(slugs(&app, "a.test", "").await, ["chung", "bai-a"]);
        assert_eq!(slugs(&app, "b.test", "").await, ["chung", "bai-b"]);
        let resolve = "/resolve?locale=vi&path=/bai-viet/bai-b";
        assert_eq!(fetch(&app, "a.test", resolve).await.0, StatusCode::NOT_FOUND);
        assert_eq!(fetch(&app, "b.test", resolve).await.0, StatusCode::OK);
        // Chưa khai địa chỉ cho website: sitemap và feed dùng chính tên miền.
        for file in ["/sitemap.xml", "/feed.xml?locale=vi"] {
            let (status, body) = fetch(&app, "a.test", file).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(body.contains("https://a.test/bai-viet/bai-a"), "{file}: {body}");
            assert!(!body.contains("bai-b"), "{file}: {body}");
        }

        // Khách có khai website của nút này: địa chỉ đã khai thắng; `site` gửi rõ thì thắng tên miền.
        let sites = json!({
            "bac": {"org_id": tree.a.as_uuid(), "url": "https://a.example.com"},
            "nam": {"org_id": tree.b.as_uuid()},
        });
        let answer = app
            .put("/api/v1/kernel/settings/content.sites")
            .token("boss")
            .json(json!({"value": sites.to_string()}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let (_, sitemap) = fetch(&app, "a.test", "/sitemap.xml").await;
        assert!(sitemap.contains("https://a.example.com/bai-viet/bai-a"), "{sitemap}");
        assert_eq!(slugs(&app, "a.test", "&site=nam").await, ["chung", "bai-b"]);
    })
    .await
    .unwrap();
}

/// Nhiều website khai cùng một nút: website của request là cái có địa chỉ khớp tên miền, không phải cái đầu danh sách. Không cái
/// nào khớp thì địa chỉ là tên miền, không mượn tên và địa chỉ của website khác.
#[tokio::test]
async fn nhieu_website_cung_nut_chon_theo_ten_mien() {
    TestDatabase::run(async |test| {
        let domains = ["one.test", "two.test", "www.three.test", "other.test"];
        let (app, tree) = app_with(test, |builder| {
            domains
                .into_iter()
                .fold(builder.provide::<dyn OrgNodes>(Arc::new(Nodes)), |builder, domain| {
                    builder.domain("default", domain)
                })
        })
        .await;
        for domain in domains {
            attach(&app, domain, tree.a).await;
        }
        let made = entry(&app, "north", Some(tree.a), "post", "Bài", "bai").await;
        publish(&app, "north", &id(&made)).await;
        let org = tree.a.as_uuid();
        let sites = json!({
            "a-khong-dia-chi": {"org_id": org, "name": "Tên không địa chỉ"},
            "b-mot": {"org_id": org, "url": "https://one.test", "name": "Tên một"},
            "c-hai": {"org_id": org, "url": "http://two.test:8080/vn", "name": "Tên hai"},
            "d-ba": {"org_id": org, "url": "https://three.test", "name": "Tên ba"},
        });
        let answer = app
            .put("/api/v1/kernel/settings/content.sites")
            .token("boss")
            .json(json!({"value": sites.to_string()}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        for (host, url, name) in [
            ("one.test", "https://one.test", "Tên một"),
            ("ONE.test:443", "https://one.test", "Tên một"),
            ("two.test", "http://two.test:8080/vn", "Tên hai"),
            // Có và không có `www.` là một website.
            ("www.three.test", "https://three.test", "Tên ba"),
            ("other.test", "https://other.test", "other.test"),
        ] {
            let (status, feed) = fetch(&app, host, "/feed.xml?locale=vi").await;
            assert_eq!(status, StatusCode::OK, "{host}: {feed}");
            assert!(feed.contains(&format!("{url}/bai-viet/bai")), "{host}: {feed}");
            assert!(
                feed.contains(&format!("<title type=\"text\">{name}</title>")),
                "{host}: {feed}"
            );
        }
    })
    .await
    .unwrap();
}
