//! Mọi đường mở bán, và đường sửa hàng đang bán, qua cùng một điều kiện; hàng bị ngừng không tự mở lại.

use serde_json::json;

use super::*;
use crate::rules::tests::{code, morning, refusal};
use crate::tests::{id, send};

#[tokio::test]
async fn moi_duong_mo_ban_cung_mot_dieu_kien() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        let not_ready = refusal(409, "catalog.not_ready");
        // Khôi phục từ thùng rác: chỉ bản nháp vào được đó, và ra vẫn là bản nháp.
        let made = ok(app, "POST", "/products", Some(crate::tests::simple("Nháp", "NH"))).await;
        let uri = format!("/products/{}", id(&made));
        ok(app, "DELETE", &uri, None).await;
        let back = ok(app, "POST", &format!("/trash{uri}/restore"), None).await;
        assert_eq!(back["status"], "draft");
        let open = format!("{uri}/put-on-sale");
        for who in ["ada", "bot"] {
            assert_eq!(code(app, who, "POST", &open, None).await, not_ready, "{who}");
        }
        // Ngừng rồi mở lại: đòi đủ như lần đầu, theo quy tắc của hôm nay.
        let sold = world.selling("Hộp", &[&other]).await;
        let uri = format!("/products/{}", id(&sold));
        ok(app, "POST", &format!("{uri}/stop-selling"), None).await;
        world.rule(json!({"kind": "attribute", "attribute": "bao-hanh", "reason": "x"})).await;
        let open = format!("{uri}/put-on-sale");
        assert_eq!(code(app, "ada", "POST", &open, None).await, not_ready);
        // Hai lệnh cùng lúc: bên thôi dùng giấy tờ và bên mở bán. Kết cục nào thì hàng cũng không ở lại trạng thái đang bán với giấy hỏng.
        ok(app, "POST", "/attributes", Some(json!({"kind": "text", "code": "bao-hanh", "names": {"vi": "Bảo hành"}}))).await;
        world.fill(&sold, &["bao-hanh"]).await;
        world.rule(json!({"kind": "document", "document_kind": "giay", "reason": "x"})).await;
        for round in 0..4 {
            let paper = json!({"kind": "giay", "number": format!("{round}"), "issuer": "x", "product_ids": [id(&sold)]});
            let paper = ok(app, "POST", "/documents", Some(paper)).await;
            let withdraw = format!("/documents/{}/withdraw", id(&paper));
            let (withdrawn, opened) = tokio::join!(
                send(app, "ada", "POST", &withdraw, "*", None),
                send(app, "ada", "POST", &open, "*", None),
            );
            assert!(withdrawn.0.is_success(), "{withdrawn:?}");
            assert!(matches!(opened.0.as_u16(), 200 | 409), "{opened:?}");
            let now = app.clock().now();
            world.go(now + autoxide_kernel::time::Duration::from_mins(5));
            world.work().await;
            assert_eq!(world.status(&sold).await, "inactive", "lượt {round}");
        }
    })
    .await
    .unwrap();
}

/// Nhập CSV: không mở bán được, và không làm hàng đang bán thành thiếu.
#[tokio::test]
async fn nhap_csv_khong_ne_duoc() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let other = world.grouped("Khác", &["label-other"]).await;
        world.selling("HOP", &[&other]).await;
        let import = async |cells: &str| {
            let content = format!("sku,attributes\n{cells}\n");
            let done =
                crate::transfers::tests::import(app, "ada", "catalog.products", &content, false);
            done.await.1.len()
        };
        assert_eq!(import("HOP,\"{\"\"xuat-xu\"\": {\"\"vi\"\": \"\"Nhật Bản\"\"}}\"").await, 0);
        assert_eq!(import("HOP,\"{\"\"xuat-xu\"\": null}\"").await, 1);
        world.go(morning(2, 2));
        start_of_day(&world).await;
        assert_eq!(issues(&world).await, json!([]));
    })
    .await
    .unwrap();
}
