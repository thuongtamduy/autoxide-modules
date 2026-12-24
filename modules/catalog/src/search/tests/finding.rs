//! Tìm theo tên, thương hiệu, SKU, mã vạch; thứ người mua không được thấy thì không dò ra được.

use super::*;

#[tokio::test]
async fn tim_theo_moi_thu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Bếp Mộc"}))).await);
        let mut body = simple("Chảo gang", "CG-26/DEN");
        body["brand_id"] = json!(brand);
        body["variants"][0]["barcode"] = json!("4006381333931");
        body["translations"][0]["summary"] = json!("Đúc nguyên khối");
        let pan = on_sale(&app, "ada", body).await;
        on_sale(&app, "ada", simple("Nồi gang có chảo", "NG")).await;
        on_sale(&app, "ada", simple("Áo thun", "AT")).await;
        let one = ["Chảo gang"];
        for q in [
            "chảo gang",
            "CHAO GANG",
            "cha",
            "bếp mộc",
            "bep",
            "chao moc",
            "CG-26/DEN",
            "cg26den",
            "cg26",
            "cg 26",
            "4006381333931",
            "400638",
            "nguyen khoi",
            "Cha\u{309}o gang duc",
        ] {
            let names = found(&app, q).await;
            assert!(names.contains(&one[0].to_owned()), "{q}: {names:?}");
        }
        // Đúng cụm từ đứng trước; giữa từ, thiếu một từ, chỉ có dấu câu thì không khớp.
        assert_eq!(found(&app, "chao").await, ["Nồi gang có chảo", "Chảo gang"]);
        assert_eq!(found(&app, "chao gang").await, ["Chảo gang", "Nồi gang có chảo"]);
        for q in ["hao", "chao ao", "%", "★", "_"] {
            assert_eq!(found(&app, q).await, Vec::<String>::new(), "{q}");
        }
        assert_eq!(found(&app, "  ").await.len(), 3, "trống là không tìm");
        // Cùng một tập ở mọi thứ tự và ở bộ đếm.
        for sort in ["newest", "price", "relevance"] {
            let names =
                public_names(&app, &format!("/products?locale=vi&q=chao&sort={sort}")).await;
            assert_eq!(names.len(), 2, "{sort}");
        }
        let (_, filters) = public(&app, "/product-filters?locale=vi&q=chao").await;
        assert_eq!(filters["data"]["total"], 2);

        // Sửa là tìm được ngay, thứ cũ thì không: SKU, tên, bỏ thương hiệu.
        let uri = format!("/products/{}", id(&pan));
        let variant = format!("{uri}/variants/{}", id(&pan["variants"][0]));
        ok(&app, "PATCH", &variant, Some(json!({"sku": "MOI-1", "barcode": null}))).await;
        ok(&app, "PATCH", &uri, Some(json!({"brand_id": null}))).await;
        for (q, count) in [("moi1", 1), ("cg26", 0), ("4006381333931", 0), ("moc", 0)] {
            assert_eq!(found(&app, q).await.len(), count, "{q}");
        }
        let renamed = json!({"translations": [{"locale": "vi", "name": "Vỉ nướng"}]});
        ok(&app, "PATCH", &uri, Some(renamed)).await;
        assert_eq!(found(&app, "vi nuong moi 1").await, ["Vỉ nướng"]);
        assert_eq!(found(&app, "chao").await, ["Nồi gang có chảo"]);
    })
    .await
    .unwrap();
}

/// Bản nháp, hàng ngừng bán, SKU của cỡ đã tắt: không tìm ra, không gợi ý.
#[tokio::test]
async fn khong_do_ra_thu_chua_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let hidden = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Sắp Mở"}))).await);
        let mut draft = simple("Mật hàng nháp", "MATNHAP");
        draft["brand_id"] = json!(hidden);
        let draft = ok(&app, "POST", "/products", Some(draft)).await;
        let mut body = crate::tests::pan();
        body["variants"]
            .as_array_mut()
            .unwrap()
            .push(json!({"sku": "MAT28", "options": {"size": "28"}, "active": false}));
        let pan = on_sale(&app, "ada", body).await;
        for q in ["mat hang", "matnhap", "mat28", "sap mo"] {
            assert_eq!(found(&app, q).await, Vec::<String>::new(), "{q}");
            assert_eq!(suggested(&app, q, "").await, (vec![], vec![]), "{q}");
        }
        // Bật cỡ đó, mở bán hàng đó thì ra; ngừng bán thì lại mất.
        let off =
            pan["variants"].as_array().unwrap().iter().find(|one| one["sku"] == "MAT28").unwrap();
        let off = format!("/products/{}/variants/{}", id(&pan), id(off));
        ok(&app, "PUT", &format!("{off}/price"), Some(json!({"amount_minor": 1}))).await;
        ok(&app, "PATCH", &off, Some(json!({"active": true}))).await;
        assert_eq!(found(&app, "mat28").await, ["Chảo gang"]);
        let uri = format!("/products/{}", id(&draft));
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let shown = suggested(&app, "sap mo", "").await;
        assert_eq!(shown, (vec!["Mật hàng nháp".to_owned()], vec!["Sắp Mở".to_owned()]));
        ok(&app, "POST", &format!("{uri}/stop-selling"), None).await;
        assert_eq!(suggested(&app, "sap mo", "").await, (vec![], vec![]));
    })
    .await
    .unwrap();
}

/// Hãng đổi tên lúc hàng nằm ở thùng rác: khôi phục rồi mở bán thì tìm được bằng tên mới, không bằng tên cũ.
#[tokio::test]
async fn khoi_phuc_tu_thung_rac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Hãng Kín"}))).await);
        let mut body = simple("Áo", "AO");
        body["brand_id"] = json!(brand);
        let made = id(&ok(&app, "POST", "/products", Some(body)).await);
        ok(&app, "DELETE", &format!("/products/{made}"), None).await;
        let renamed = json!({"name": "Hãng Mở"});
        ok(&app, "PATCH", &format!("/brands/{brand}"), Some(renamed)).await;
        settle(&app).await;
        ok(&app, "POST", &format!("/trash/products/{made}/restore"), None).await;
        ok(&app, "POST", &format!("/products/{made}/put-on-sale"), None).await;
        assert_eq!(found(&app, "hang kin").await, Vec::<String>::new());
        assert_eq!(found(&app, "hang mo").await, ["Áo"]);
    })
    .await
    .unwrap();
}

/// Đổi tên thương hiệu: job đưa tên mới vào mọi sản phẩm của nó, kể cả khi nhiều hơn một lượt.
#[tokio::test]
async fn doi_ten_thuong_hieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Cũ Kỹ"}))).await);
        for number in 0..53 {
            let mut body = simple(&format!("Hàng {number}"), &format!("H{number}"));
            body["brand_id"] = json!(brand);
            on_sale(&app, "ada", body).await;
        }
        on_sale(&app, "ada", simple("Không hãng", "KH")).await;
        ok(&app, "PATCH", &format!("/brands/{brand}"), Some(json!({"name": "Tân Thời"}))).await;
        settle(&app).await;
        let count = async |q: &str| {
            let (_, filters) = public(&app, &format!("/product-filters?locale=vi&q={q}")).await;
            filters["data"]["total"].as_i64().unwrap()
        };
        assert_eq!((count("tan%20thoi").await, count("cu%20ky").await), (53, 0));
    })
    .await
    .unwrap();
}
