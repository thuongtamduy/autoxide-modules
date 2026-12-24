//! Menu công khai nhận ra website qua TÊN MIỀN gắn nút tổ chức khi không gửi `site`; bộ nhớ đệm không trả nhầm menu
//! giữa hai tên miền. Chạy trên SQLite và PostgreSQL.

use std::sync::Arc;

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use self::kit::{Nodes, OrgNodes};
use super::org::{add, app_with, id, menu};

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::error::Error;
    use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
    pub(super) use autoxide_kernel::unstable::tenancy::OrgNodes;

    /// Đứng thay module `organizations`: nút nào có trong cây thì gắn được tên miền (đã xin core, `docs/CORE-REQUESTS.md`).
    pub(super) struct Nodes;

    #[autoxide_kernel::async_trait]
    impl OrgNodes for Nodes {
        async fn has_node(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error> {
            OrgTree::contains(&tenant.db().read_latest(), tenant.id(), org).await
        }
    }
}

#[tokio::test]
async fn ten_mien_cua_chi_nhanh_dung_menu_cua_chi_nhanh() {
    TestDatabase::run(async |test| {
        let (app, tree) = app_with(test, "60", |builder| {
            ["www.test", "a.test", "b.test"]
                .into_iter()
                .fold(builder.provide::<dyn OrgNodes>(Arc::new(Nodes)), |builder, domain| {
                    builder.domain("default", domain)
                })
        })
        .await;
        let list = app.get("/api/v1/kernel/domains").token("boss").send().await.unwrap().json();
        for row in list["data"].as_array().unwrap() {
            let org = match row["domain"].as_str().unwrap() {
                "a.test" => tree.a,
                "b.test" => tree.b,
                _ => continue,
            };
            let uri = format!("/api/v1/kernel/domains/{}", row["id"].as_str().unwrap());
            let body = json!({"org_id": org.as_uuid()});
            let answer = app.patch(&uri).token("boss").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        }
        for (org, label) in [(None, "Chung"), (Some(tree.a), "Của A")] {
            let made = id(&menu(&app, "boss", org, label).await);
            let item = json!({"label": label, "url": "https://example.com"});
            let (status, body) = add(&app, &made, "boss", item).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }

        // Hai lượt: lượt sau đọc từ bộ nhớ đệm. B không có menu riêng nên dùng menu của nút trên.
        for _ in 0..2 {
            for (host, label) in [("www.test", "Chung"), ("a.test", "Của A"), ("b.test", "Chung")]
            {
                let uri = "/api/v1/menus/public/header?locale=vi";
                let answer = app.get(uri).host(host).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{host}: {}", answer.text());
                assert_eq!(answer.json()["data"]["items"][0]["label"], label, "{host}");
            }
        }
    })
    .await
    .unwrap();
}
