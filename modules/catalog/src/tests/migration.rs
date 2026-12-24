//! Đường lùi của migration, trên database có dữ liệu ở mọi bảng: lùi từng bước về trống rồi nâng lại, schema phải đúng như trước.

use autoxide_testkit::SchemaSnapshot;

use self::kit::{down, up};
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
