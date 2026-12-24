//! Ghi đồng thời: SKU, mã vạch, slug duy nhất; phiên bản; cây danh mục không thành vòng; danh mục bị xoá giữa lúc gắn.

use std::collections::BTreeSet;

use super::categories::category;
use super::*;

/// Chạy cùng lúc hai lệnh, trả (mã HTTP, mã lỗi) đã sắp.
pub(crate) async fn race(
    app: &TestApp,
    one: (&str, &str, &str, Option<Value>),
    two: (&str, &str, &str, Option<Value>),
) -> Vec<(u16, String)> {
    let run = |(method, uri, version, body): (&str, &str, &str, Option<Value>)| {
        let (method, uri, version) = (method.to_owned(), uri.to_owned(), version.to_owned());
        async move { send(app, "ada", &method, &uri, &version, body).await }
    };
    let (first, second) = tokio::join!(run(one), run(two));
    let mut results: Vec<(u16, String)> = [first, second]
        .into_iter()
        .map(|(status, body)| {
            (status.as_u16(), body["code"].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    results.sort();
    results
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sku_ma_vach_va_slug_duy_nhat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..5 {
            // Cùng SKU: đúng một bên được.
            let body =
                |name: &str| Some(simple(&format!("{name} {round}"), &format!("DUA-{round}")));
            let results = race(
                &app,
                ("POST", "/products", "*", body("Một")),
                ("POST", "/products", "*", body("Hai")),
            )
            .await;
            assert_eq!(results, [(201, String::new()), (409, "catalog.sku_taken".to_owned())]);
            // Cùng mã vạch.
            let body = |sku: &str| {
                let mut body = simple(&format!("{sku} {round}"), &format!("{sku}{round}"));
                body["variants"][0]["barcode"] = json!(format!("MV-{round}"));
                Some(body)
            };
            let results = race(
                &app,
                ("POST", "/products", "*", body("X")),
                ("POST", "/products", "*", body("Y")),
            )
            .await;
            assert_eq!(results, [(201, String::new()), (409, "catalog.barcode_taken".to_owned())]);
            // Cùng tên, slug tự sinh: cả hai được, slug khác nhau.
            let body =
                |sku: &str| Some(simple(&format!("Trùng tên {round}"), &format!("{sku}-{round}")));
            let results = race(
                &app,
                ("POST", "/products", "*", body("T1")),
                ("POST", "/products", "*", body("T2")),
            )
            .await;
            assert_eq!(results, [(201, String::new()), (201, String::new())]);
            let (_, page) =
                send(&app, "ada", "GET", &format!("/products?q=trung%20ten%20{round}"), "*", None)
                    .await;
            let slugs: BTreeSet<&str> = page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|one| one["names"][0]["slug"].as_str().unwrap())
                .collect();
            let base = format!("trung-ten-{round}");
            assert_eq!(slugs, BTreeSet::from([base.as_str(), format!("{base}-2").as_str()]));
            // Cùng slug tự đặt: đúng một bên được.
            let body = |sku: &str| {
                let mut body = simple("Đặt tay", &format!("{sku}-{round}"));
                body["translations"][0]["slug"] = json!(format!("dat-tay-{round}"));
                Some(body)
            };
            let results = race(
                &app,
                ("POST", "/products", "*", body("S1")),
                ("POST", "/products", "*", body("S2")),
            )
            .await;
            assert_eq!(results, [(201, String::new()), (409, "catalog.slug_taken".to_owned())]);
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_nguoi_sua_cung_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut now = on_sale(&app, "ada", pan()).await;
        let uri = format!("/products/{}", id(&now));
        for round in 1..=5 {
            // Một người đổi giá, một người đổi tên: không ai ghi đè lên bản người kia chưa thấy.
            let version = now["version"].as_str().unwrap().to_owned();
            let price = format!("{uri}/variants/{}/price", id(&now["variants"][0]));
            let results = race(
                &app,
                ("PUT", &price, &version, Some(json!({"amount_minor": 1000 * round}))),
                (
                    "PATCH",
                    &uri,
                    &version,
                    Some(
                        json!({"translations": [{"locale": "vi", "name": format!("Tên {round}")}]}),
                    ),
                ),
            )
            .await;
            assert_eq!(results, [(200, String::new()), (412, "precondition_failed".to_owned())]);
            now = ok(&app, "GET", &uri, None).await;
        }
        // Hai lệnh cùng bỏ điều kiện bán, mỗi lệnh tự nó vẫn đủ: chỉ một lệnh qua, sản phẩm đang bán luôn còn biến thể bật.
        for _ in 0..5 {
            let off = |at: usize| format!("{uri}/variants/{}", id(&now["variants"][at]));
            let results = race(
                &app,
                ("PATCH", &off(0), "*", Some(json!({"active": false}))),
                ("PATCH", &off(1), "*", Some(json!({"active": false}))),
            )
            .await;
            assert_eq!(results, [(200, String::new()), (409, "catalog.not_ready".to_owned())]);
            for at in [0, 1] {
                ok(&app, "PATCH", &off(at), Some(json!({"active": true}))).await;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cay_va_danh_muc_bi_xoa_giua_chung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..5 {
            // A vào dưới B và B vào dưới A cùng lúc: đúng một bên được.
            let (a, b) = (
                category(&app, &format!("A{round}"), None).await,
                category(&app, &format!("B{round}"), None).await,
            );
            let results = race(
                &app,
                ("POST", &format!("/categories/{a}/move"), "*", Some(json!({"parent_id": b}))),
                ("POST", &format!("/categories/{b}/move"), "*", Some(json!({"parent_id": a}))),
            )
            .await;
            assert_eq!(results, [(200, String::new()), (409, "catalog.category_cycle".to_owned())]);
            // Gắn sản phẩm vào danh mục đang bị xoá: không để lại dòng nối mồ côi.
            let gone = category(&app, &format!("Xoá {round}"), None).await;
            let product =
                ok(&app, "POST", "/products", Some(simple("Áo", &format!("Z{round}")))).await;
            let uri = format!("/products/{}", id(&product));
            let results = race(
                &app,
                ("DELETE", &format!("/categories/{gone}"), "*", None),
                ("PATCH", &uri, "*", Some(json!({"category_ids": [gone]}))),
            )
            .await;
            assert!(
                results.iter().all(|(status, _)| [200, 204, 422].contains(status)),
                "{results:?}"
            );
            assert_eq!(ok(&app, "GET", &uri, None).await["category_ids"], json!([]));
        }
    })
    .await
    .unwrap();
}

/// Hai lệnh hợp lệ chạy cùng lúc không được thành 500 vì chờ khoá vòng nhau (PostgreSQL huỷ một bên, `40P01`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ghi_nguoc_thu_tu_khong_ket_khoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..15 {
            // Cùng tên ở hai ngôn ngữ, gửi ngược thứ tự: cả hai được tạo, slug khác nhau.
            let body = |sku: &str, order: [&str; 2]| {
                let mut body = simple("x", &format!("{sku}-{round}"));
                let texts = order.map(|locale| json!({"locale": locale, "name": format!("Tên {round}")}));
                body["translations"] = json!(texts);
                Some(body)
            };
            let results = race(
                &app,
                ("POST", "/products", "*", body("VE", ["vi", "en"])),
                ("POST", "/products", "*", body("EV", ["en", "vi"])),
            )
            .await;
            assert_eq!(results, [(201, String::new()), (201, String::new())], "lượt {round}");

            // Danh mục không tự thêm hậu tố: một bên được, một bên biết là trùng.
            let body = |order: [&str; 2]| {
                let texts = order.map(|locale| json!({"locale": locale, "name": format!("Loại {round}")}));
                Some(json!({"translations": texts}))
            };
            let results = race(
                &app,
                ("POST", "/categories", "*", body(["vi", "en"])),
                ("POST", "/categories", "*", body(["en", "vi"])),
            )
            .await;
            let expected = [(201, String::new()), (409, "catalog.category_slug_taken".to_owned())];
            assert_eq!(results, expected, "lượt {round}");

            // Cùng mười mã vạch, thứ tự ngược với SKU: hai index duy nhất, sắp theo SKU không tránh được, phải chạy lại.
            let many = |prefix: &str, reverse: bool| {
                let values: Vec<Value> = (0..10).map(|n| json!({"code": format!("c{n}"), "names": {"vi": format!("C{n}")}})).collect();
                let variants: Vec<Value> = (0..10)
                    .map(|n| {
                        let barcode = if reverse { 9 - n } else { n };
                        json!({"sku": format!("{prefix}{round}-{n}"), "barcode": format!("V{round}-{barcode}"), "options": {"co": format!("c{n}")}})
                    })
                    .collect();
                Some(json!({
                    "kind": "physical",
                    "translations": [{"locale": "vi", "name": format!("{prefix} {round}")}],
                    "options": [{"code": "co", "names": {"vi": "Cỡ"}, "values": values}],
                    "variants": variants,
                }))
            };
            let results = race(
                &app,
                ("POST", "/products", "*", many("P", false)),
                ("POST", "/products", "*", many("Q", true)),
            )
            .await;
            let expected = [(201, String::new()), (409, "catalog.barcode_taken".to_owned())];
            assert_eq!(results, expected, "lượt {round}");
        }
    })
    .await
    .unwrap();
}

/// Xoá thương hiệu cùng lúc khôi phục sản phẩm của nó: không bao giờ còn sản phẩm sống trỏ vào thương hiệu đã mất.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_thuong_hieu_trong_luc_khoi_phuc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..20 {
            let name = json!({"name": format!("Hãng {round}")});
            let brand = id(&ok(&app, "POST", "/brands", Some(name)).await);
            let mut body = simple(&format!("Áo {round}"), &format!("TH{round}"));
            body["brand_id"] = json!(brand);
            let product = id(&ok(&app, "POST", "/products", Some(body)).await);
            ok(&app, "DELETE", &format!("/products/{product}"), None).await;
            race(
                &app,
                ("DELETE", &format!("/brands/{brand}"), "*", None),
                ("POST", &format!("/trash/products/{product}/restore"), "*", None),
            )
            .await;
            let live = ok(&app, "GET", &format!("/products/{product}"), None).await;
            let (status, _) =
                send(&app, "ada", "GET", &format!("/brands/{brand}"), "*", None).await;
            let expected = if status == StatusCode::OK { json!(brand) } else { Value::Null };
            assert_eq!(live["brand_id"], expected, "lượt {round}");
        }
    })
    .await
    .unwrap();
}
