//! Thùng rác: nhả SKU / slug, khôi phục, xoá hẳn, job dọn, tài khoản bị xoá.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::privacy::PersonalData as _;
use autoxide_kernel::time::{Duration, Timestamp};

use super::*;
use crate::entity::{Price, Product, ProductCategory, ProductText, Variant};
use crate::people::People;

/// Số dòng còn lại của mọi bảng con, kể cả trong thùng rác.
async fn rows(app: &TestApp) -> [i64; 5] {
    let tenant = app.default_tenant();
    let read = tenant.db().read_latest();
    [
        read.find::<Product>().with_deleted().count().await.unwrap(),
        read.find::<ProductText>().with_deleted().count().await.unwrap(),
        read.find::<Variant>().with_deleted().count().await.unwrap(),
        read.find::<Price>().count().await.unwrap(),
        read.find::<ProductCategory>().count().await.unwrap(),
    ]
}

#[tokio::test]
async fn xoa_khoi_phuc_xoa_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let uri = format!("/products/{}", id(&made));
        let (status, _) = send(&app, "ada", "DELETE", &uri, "1", None).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        ok(&app, "DELETE", &uri, None).await;
        refused(&app, "GET", &uri, None, (404, "catalog.product_not_found")).await;
        refused(&app, "PATCH", &uri, Some(json!({})), (404, "catalog.product_not_found")).await;
        let (_, trash) = send(&app, "bob", "GET", "/trash/products", "*", None).await;
        assert_eq!(trash["data"][0]["product"]["skus"], json!(["CG26", "CG24"]));
        assert_eq!(trash["data"][0]["trash"]["deleted_by"], Uuid::from_u128(ADA).to_string());

        // SKU, mã vạch, slug đã nhả: sản phẩm khác lấy được, và khi đó không khôi phục được.
        let again = ok(&app, "POST", "/products", Some(pan())).await;
        assert_eq!(again["translations"][1]["slug"], "chao-gang");
        let restore = format!("/trash{uri}/restore");
        refused(&app, "POST", &restore, None, (409, "catalog.slug_taken")).await;
        let other = format!("/products/{}", id(&again));
        ok(&app, "PATCH", &other, Some(json!({"translations": [{"locale": "vi", "name": "K", "slug": "k"}, {"locale": "en", "name": "K", "slug": "k"}]}))).await;
        let answer = refused(&app, "POST", &restore, None, (409, "catalog.sku_taken")).await;
        assert!(answer["detail"].as_str().unwrap().contains("CG2"), "{answer}");
        ok(&app, "DELETE", &other, None).await;
        ok(&app, "DELETE", &format!("/trash{other}"), None).await;
        let restored = ok(&app, "POST", &restore, None).await;
        for part in ["translations", "variants", "options", "status"] {
            assert_eq!(restored[part], made[part], "{part}");
        }
        assert_ne!(restored["version"], made["version"]);
        // Chỉ thứ đang ở thùng rác mới xoá hẳn được.
        refused(&app, "DELETE", &format!("/trash{uri}"), None, (404, "catalog.product_not_found")).await;
        assert_eq!(rows(&app).await, [1, 2, 2, 2, 0]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_don_thung_rac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let start = Timestamp::now();
        app.clock().set(start);
        while app.run_jobs().await.unwrap() > 0 {}
        let (old, new) = (
            ok(&app, "POST", "/products", Some(pan())).await,
            ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await,
        );
        ok(&app, "DELETE", &format!("/products/{}", id(&old)), None).await;
        app.clock().advance(Duration::from_hours(24 * 20));
        ok(&app, "DELETE", &format!("/products/{}", id(&new)), None).await;
        app.clock().advance(Duration::from_hours(24 * 11));
        while app.run_jobs().await.unwrap() > 0 {}
        // 31 ngày thì xoá hẳn cả khối, 11 ngày thì còn.
        assert_eq!(rows(&app).await, [1, 1, 1, 1, 0]);
        ok(&app, "POST", &format!("/trash/products/{}/restore", id(&new)), None).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tai_khoan_bi_xoa_thi_bo_dau_nguoi_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        ok(&app, "DELETE", &format!("/products/{}", id(&made)), None).await;
        let (tenant, ada) = (app.default_tenant(), Uuid::from_u128(ADA));
        let export = People.export(&tenant, ada).await.unwrap();
        assert_eq!(export["products_moved_to_trash"][0]["product_id"], made["id"]);
        let name = autoxide_kernel::privacy::USER_DELETED;
        let event = Delivered::new(tenant.clone(), "auth", name, json!({"before": {"id": ada}}));
        // Event có thể tới hai lần.
        for _ in 0..2 {
            People.handle(&event).await.unwrap();
        }
        let export = People.export(&tenant, ada).await.unwrap();
        assert_eq!(export["products_moved_to_trash"], json!([]));
        let read = tenant.db().read_latest();
        let marked =
            read.find::<Variant>().only_deleted().filter(Variant::DELETED_BY.is_not_null());
        assert_eq!(marked.count().await.unwrap(), 0);
        let (_, trash) = send(&app, "bob", "GET", "/trash/products", "*", None).await;
        assert_eq!(trash["data"][0]["trash"]["deleted_by"], Value::Null);
    })
    .await
    .unwrap();
}

/// Từng dấu người làm đều được nêu cho lượt quét mỗi đêm của `privacy`, cả ở thứ đang trong thùng rác, và thôi nêu khi đã bỏ.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    use crate::entity::{Product, ProductText};
    TestDatabase::run(async |test| {
        let app = app(test).await;
        ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        ok(&app, "DELETE", &format!("/products/{}", id(&made)), None).await;
        let tenant = app.default_tenant();
        assert_eq!(
            modules_common::people_check::listed(&People, &tenant).await.unwrap(),
            [Uuid::from_u128(ADA)]
        );
        modules_common::person_marks!(People, tenant, [
            Product[ID] CREATED_BY,
            Product.only_deleted[ID] CREATED_BY,
            Product.only_deleted[ID] DELETED_BY,
            ProductText.only_deleted[ID] DELETED_BY,
            Variant.only_deleted[ID] DELETED_BY,
        ]);
    })
    .await
    .unwrap();
}
