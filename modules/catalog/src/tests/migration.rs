//! Đường lùi của migration, trên database có dữ liệu ở mọi bảng: lùi từng bước về trống rồi nâng lại, schema phải đúng như trước.

use autoxide_testkit::SchemaSnapshot;

use self::kit::{down, kinds, rename_jobs, up};
use super::categories::category;
use super::*;

/// Chỗ test dùng phần thử nghiệm của core: khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;

    fn migrator() -> Migrator {
        Migrator::new(vec![ModuleMigrations::new("catalog", crate::migration::all())]).unwrap()
    }

    /// Lùi một bước; `false`: không còn gì để lùi.
    pub(super) async fn down(app: &TestApp) -> bool {
        !migrator().down(app.database(), "catalog", 1).await.unwrap().is_empty()
    }

    pub(super) async fn up(app: &TestApp) {
        migrator().up(app.database()).await.unwrap();
    }

    /// Đổi loại của mọi job `from` thành `to`: giả job mà bản cũ của module đã xếp.
    pub(super) async fn rename_jobs(app: &TestApp, from: &str, to: &str) {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        // raw-sql: hàng đợi job của kernel không có record công khai.
        let sql = write.sql("UPDATE catalog_jobs SET kind = :to WHERE kind = :from");
        let sql = sql.bind("to", to.to_owned()).bind("from", from.to_owned());
        assert!(sql.execute().await.unwrap() > 0, "{from}");
        write.commit().await.unwrap();
    }

    pub(super) async fn kinds(app: &TestApp) -> Vec<String> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let read = autoxide_testkit::all_tenants(app.database()).read_latest();
        // raw-sql: như trên.
        let rows: Vec<(String,)> =
            read.sql("SELECT kind FROM catalog_jobs ORDER BY kind").all().await.unwrap();
        rows.into_iter().map(|(kind,)| kind).collect()
    }
}

async fn schema(app: &TestApp) -> SchemaSnapshot {
    let own = |name: &str| name.starts_with("catalog_") && name != "catalog_migrations";
    autoxide_testkit::schema_snapshot_where(app.database(), own).await.unwrap()
}

#[tokio::test]
async fn lui_ve_trong_roi_nang_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut body = pan();
        body["category_ids"] = json!([category(&app, "Bếp", None).await]);
        body["brand_id"] =
            json!(id(&ok(&app, "POST", "/brands", Some(json!({"name": "Hãng"}))).await));
        body["variants"][0]["net_content"] = json!({"value": 2, "unit": "kg"});
        body["variants"][0]["track_lots"] = json!(true);
        let made = on_sale(&app, "ada", body).await;
        let uri = format!("/products/{}", id(&made));
        ok(&app, "PUT", &format!("{uri}/warranty"), Some(json!({"covered": false}))).await;
        let renamed = json!({"translations": [{"locale": "vi", "name": "Chảo", "slug": "chao"}]});
        ok(&app, "PATCH", &uri, Some(renamed)).await;
        let origin = json!({"kind": "text", "code": "xuat-xu", "names": {"vi": "Xuất xứ"}});
        ok(&app, "POST", "/attributes", Some(origin)).await;
        let values = json!({"values": {"xuat-xu": {"vi": "Việt Nam"}}});
        ok(&app, "PATCH", &format!("{uri}/attributes"), Some(values)).await;
        let mut bundle = simple("Bộ", "BO");
        bundle["kind"] = json!("bundle");
        let bundle = ok(&app, "POST", "/products", Some(bundle)).await;
        let own = format!("/products/{}", id(&bundle));
        let slot = format!("{own}/variants/{}/components", id(&bundle["variants"][0]));
        let inside = json!({"components": [{"variant_id": made["variants"][0]["id"]}]});
        ok(&app, "PUT", &slot, Some(inside)).await;
        let similar = json!({"similar": [made["id"]]});
        ok(&app, "PUT", &format!("{own}/related"), Some(similar)).await;
        let mut book = simple("Sách", "SA");
        book["kind"] = json!("digital");
        let book = ok(&app, "POST", "/products", Some(book)).await;
        let terms =
            format!("/products/{}/variants/{}/download-terms", id(&book), id(&book["variants"][0]));
        ok(&app, "PATCH", &terms, Some(json!({"valid_days": 30}))).await;
        let mut set = json!({"translations": [{"locale": "vi", "name": "Hè"}]});
        set["product_ids"] = json!([made["id"]]);
        ok(&app, "POST", "/collections", Some(set)).await;
        let of_category =
            format!("/categories/{}/rule-groups", made["category_ids"][0].as_str().unwrap());
        ok(&app, "PUT", &of_category, Some(json!({"groups": ["label-other"]}))).await;
        ok(&app, "POST", "/rules", Some(json!({"kind": "min_age", "years": 16, "reason": "x"})))
            .await;
        let paper =
            json!({"kind": "giay", "number": "1", "issuer": "x", "product_ids": [made["id"]]});
        ok(&app, "POST", "/documents", Some(paper)).await;
        let list = ok(&app, "POST", "/price-lists", Some(json!({"name": "Sỉ"}))).await;
        let item = json!({"variant_id": made["variants"][0]["id"], "amount_minor": 1});
        let price = json!({"price_list_id": list["id"], "items": [item]});
        ok(&app, "POST", "/price-changes", Some(price)).await;
        // Đang bị ẩn vì lý do pháp lý: lùi thì phải bị gỡ hẳn khỏi website chứ không hiện lại.
        let order = json!({"source": "self_found", "reason": "other", "basis": "x"});
        ok(&app, "POST", &format!("{uri}/restrictions"), Some(order)).await;
        let full = schema(&app).await;
        assert!(full.tables.len() >= 22, "{full:?}");
        let mut steps = 0;
        while down(&app).await {
            steps += 1;
        }
        assert!(steps >= crate::migration::all().len());
        assert!(schema(&app).await.tables.is_empty(), "lùi hết thì không còn bảng nào");
        up(&app).await;
        assert_eq!(schema(&app).await, full);
        ok(&app, "POST", "/products", Some(pan())).await;
    })
    .await
    .unwrap();
}

/// Bỏ cách xuất file cũ (m0028): job của nó còn chờ thì đi cùng hai bảng, vì không còn ai chạy chúng và job lạ chặn việc tách / gộp khách; job khác
/// của module còn nguyên. Lùi thì có lại hai bảng, trống.
#[tokio::test]
async fn bo_xuat_file_cu_thi_bo_ca_job_dang_cho() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let order = json!({"source": "self_found", "reason": "other", "basis": "x"});
        let uri = format!("/products/{}/restrictions", id(&made));
        ok(&app, "POST", &uri, Some(order.clone())).await;
        let category = category(&app, "Bếp", None).await;
        ok(&app, "POST", &format!("/categories/{category}/restrictions"), Some(order)).await;
        let has =
            async |table: &str| schema(&app).await.tables.iter().any(|found| found.name == table);
        assert!(!has("catalog_export").await && !has("catalog_export_part").await);
        // m0029 đứng sau nó.
        for _ in 0..2 {
            assert!(down(&app).await);
        }
        assert!(has("catalog_export").await && has("catalog_export_part").await);
        rename_jobs(&app, "catalog.settle_product_files", "catalog.export").await;
        let mut left = kinds(&app).await;
        left.retain(|kind| kind != "catalog.export");
        assert!(!left.is_empty());
        up(&app).await;
        assert_eq!(kinds(&app).await, left);
        assert!(!has("catalog_export").await && !has("catalog_export_part").await);
    })
    .await
    .unwrap();
}
