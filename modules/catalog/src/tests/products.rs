//! Sản phẩm: tạo, sửa cả khối theo một phiên bản, tuỳ chọn, giá, điều kiện mở bán.

use super::*;

#[tokio::test]
async fn tao_xem_sua_theo_mot_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        assert_eq!(made["status"], "draft");
        assert_eq!(made["translations"][1]["slug"], "chao-gang");
        assert_eq!(made["translations"][1]["description"], "Đoạn một.\n\nĐoạn hai.");
        // Biến thể theo thứ tự giá trị đã khai (28, 26, 24), không theo thứ tự gửi.
        let skus: Vec<&str> = made["variants"].as_array().unwrap().iter().map(|v| v["sku"].as_str().unwrap()).collect();
        assert_eq!(skus, ["CG26", "CG24"]);
        let price = json!({"currency": "VND", "amount_minor": 690_000, "compare_at_minor": null, "tax_included": true, "measure_price": null, "starts_at": null, "ends_at": null});
        assert_eq!(made["variants"][0]["prices"], json!([price]));

        let uri = format!("/products/{}", id(&made));
        let read = app.get(&format!("/api/v1/catalog{uri}")).token("bob").send().await.unwrap();
        assert_eq!(read.header("etag"), format!("\"{}\"", made["version"].as_str().unwrap()));
        assert_eq!(read.json()["data"], made);

        // Đổi giá đổi phiên bản của cả sản phẩm: ai còn cầm bản cũ thì 412, kể cả khi sửa phần khác.
        let old = made["version"].as_str().unwrap();
        let price_uri = format!("{uri}/variants/{}/price", id(&made["variants"][1]));
        let (status, priced) = send(&app, "ada", "PUT", &price_uri, old, Some(json!({"amount_minor": 600_000}))).await;
        assert_eq!(status, StatusCode::OK, "{priced}");
        assert_ne!(priced["data"]["version"], made["version"]);
        let rename = json!({"translations": [{"locale": "vi", "name": "Chảo gang đúc"}]});
        let (status, stale) = send(&app, "ada", "PATCH", &uri, old, Some(rename.clone())).await;
        assert_eq!((status, stale["code"].as_str().unwrap()), (StatusCode::PRECONDITION_FAILED, "precondition_failed"));
        let missing = app.patch(&format!("/api/v1/catalog{uri}")).token("ada").json(rename.clone()).send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::PRECONDITION_REQUIRED);

        // Trường vắng giữ nguyên: slug, tóm tắt, bản tiếng Anh.
        let renamed = ok(&app, "PATCH", &uri, Some(rename.clone())).await;
        let vi = &renamed["translations"][1];
        assert_eq!((vi["name"].as_str(), vi["slug"].as_str(), vi["summary"].as_str()), (Some("Chảo gang đúc"), Some("chao-gang"), Some("Đúc nguyên khối")));
        assert_eq!(renamed["translations"][0], made["translations"][0]);
        assert_eq!(renamed["tax_category"], "vat.standard");
        // Gửi lại y như cũ: không đổi phiên bản.
        let same = ok(&app, "PATCH", &uri, Some(rename)).await;
        assert_eq!(same["version"], renamed["version"]);
        // `null` bỏ giá trị; bỏ một ngôn ngữ.
        let cleared = ok(&app, "PATCH", &uri, Some(json!({"tax_category": null, "remove_locales": ["en"]}))).await;
        assert_eq!(cleared["tax_category"], Value::Null);
        assert_eq!(cleared["translations"].as_array().unwrap().len(), 1);
        let last = refused(&app, "PATCH", &uri, Some(json!({"remove_locales": ["vi"]})), (422, "validation_failed")).await;
        assert_eq!(problems(&last), ["translations:required"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn du_lieu_sai_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let bad = json!({
            "kind": "physical",
            "tax_category": "Thuế 8%",
            "category_ids": [Uuid::nil(), Uuid::nil()],
            "translations": [{"locale": "vi", "name": " "}, {"locale": "VI", "name": "A\u{202e}", "slug": "Sai"}],
            "options": [{"names": {"vi": "Cỡ"}, "values": []}],
        });
        let answer = refused(&app, "POST", "/products", Some(bad), (422, "validation_failed")).await;
        assert_eq!(
            problems(&answer),
            ["translations.locale:duplicate", "translations.name:length", "translations.name:characters", "translations.slug:format", "options.values:length", "category_ids:duplicate", "tax_category:format"]
        );
        let bad = json!({
            "kind": "physical",
            "translations": [{"locale": "vi", "name": "Áo"}],
            "variants": [{"sku": "có dấu", "barcode": "4006381333932", "options": {"size": "m"}, "weight_grams": 0, "price": {"amount_minor": -5, "currency": "VNĐ", "compare_at_minor": -6}}],
        });
        let answer = refused(&app, "POST", "/products", Some(bad), (422, "validation_failed")).await;
        assert_eq!(
            problems(&answer),
            ["variants.sku:format", "variants.barcode:check_digit", "variants.options:invalid", "variants.weight_grams:range", "price.currency:invalid", "price.amount_minor:range", "price.compare_at_minor:range", "price.compare_at_minor:not_allowed"]
        );
        // Số lẻ và số quá lớn không lọt vào giá.
        for amount in [json!(10.5), json!("100"), json!(1_000_000_000_000_000_i64), json!(1e30)] {
            let mut body = simple("Áo", "AO");
            body["variants"][0]["price"]["amount_minor"] = amount.clone();
            let (status, answer) = send(&app, "ada", "POST", "/products", "*", Some(body)).await;
            assert!(status.is_client_error(), "{amount}: {answer}");
        }
        let unknown = json!({"kind": "physical", "translations": [{"locale": "fr", "name": "Poêle"}]});
        refused(&app, "POST", "/products", Some(unknown), (400, "catalog.locale_not_allowed")).await;
        let page = ok(&app, "GET", "/products", None).await;
        assert_eq!(page, json!([]), "không lệnh hỏng nào để lại sản phẩm");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn slug_tu_sinh_them_hau_to_slug_tu_dat_thi_409() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for (sku, slug) in [("A1", "ao-thun"), ("A2", "ao-thun-2"), ("A3", "ao-thun-3")] {
            let made = ok(&app, "POST", "/products", Some(simple("Áo thun", sku))).await;
            assert_eq!(made["translations"][0]["slug"], slug);
        }
        let mut chosen = simple("Khác", "A4");
        chosen["translations"][0]["slug"] = json!("ao-thun");
        let answer =
            refused(&app, "POST", "/products", Some(chosen), (409, "catalog.slug_taken")).await;
        assert_eq!(answer["detail"], "Sản phẩm khác đã dùng slug `ao-thun` ở ngôn ngữ `vi`.");
        // SKU trùng, khác hoa thường; mã vạch trùng.
        let answer = refused(
            &app,
            "POST",
            "/products",
            Some(simple("Khác", "a1")),
            (409, "catalog.sku_taken"),
        )
        .await;
        assert_eq!(answer["detail"], "Biến thể khác đã dùng SKU `A1`.");
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let mut other = simple("Khác", "B1");
        other["variants"][0]["barcode"] = json!("4006381333931");
        refused(&app, "POST", "/products", Some(other), (409, "catalog.barcode_taken")).await;
        let variant = format!("/products/{}/variants/{}", id(&made), id(&made["variants"][0]));
        refused(&app, "PATCH", &variant, Some(json!({"sku": "a2"})), (409, "catalog.sku_taken"))
            .await;
        refused(&app, "PATCH", &variant, Some(json!({"sku": "cg24"})), (409, "catalog.sku_taken"))
            .await;
        // Bỏ trống SKU: tự sinh, mỗi biến thể một mã.
        let mut auto = simple("Tự sinh", "");
        auto["variants"][0]["sku"] = Value::Null;
        let made = ok(&app, "POST", "/products", Some(auto)).await;
        assert!(made["variants"][0]["sku"].as_str().unwrap().starts_with("SP-"), "{made}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tuy_chon_va_bien_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let uri = format!("/products/{}", id(&made));
        let variants = format!("{uri}/variants");
        // Trùng tổ hợp, thiếu tuỳ chọn.
        refused(&app, "POST", &variants, Some(json!({"options": {"size": "26"}})), (409, "catalog.option_combination_taken")).await;
        refused(&app, "POST", &variants, Some(json!({})), (422, "validation_failed")).await;
        let full = ok(&app, "POST", &variants, Some(json!({"sku": "CG28", "options": {"size": "28"}}))).await;
        assert_eq!(full["variants"][0]["sku"], "CG28");
        // Tên tuỳ chọn ở ngôn ngữ khách không bật, hay cả khối quá lớn: từ chối.
        let odd = json!({"options": [{"code": "size", "names": {"ja": "サイズ"}, "values": [{"code": "24", "names": {"ja": "24"}}]}]});
        refused(&app, "PATCH", &uri, Some(odd), (400, "catalog.locale_not_allowed")).await;
        let wide = |code: &str| {
            let name = |n: usize| format!("{n}{}", "ộ".repeat(97));
            let values: Vec<Value> = (0..100).map(|n| json!({"code": format!("v{n}"), "names": {"vi": name(n)}})).collect();
            json!({"code": code, "names": {"vi": code}, "values": values})
        };
        let answer = refused(&app, "PATCH", &uri, Some(json!({"options": [wide("a"), wide("b")]})), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["options:length"]);
        // Thêm tuỳ chọn: biến thể có sẵn nhận giá trị đầu. Bỏ giá trị đang dùng: 409.
        let size = json!({"code": "size", "names": {"vi": "Cỡ"}, "values": [{"code": "24", "names": {"vi": "24"}}, {"code": "26", "names": {"vi": "26"}}, {"code": "28", "names": {"vi": "28"}}]});
        let color = json!({"names": {"vi": "Màu"}, "values": [{"names": {"vi": "Đen"}}, {"names": {"vi": "Đỏ"}}]});
        let wider = ok(&app, "PATCH", &uri, Some(json!({"options": [size, color]}))).await;
        assert_eq!(wider["variants"][0]["options"], json!({"size": "24", "mau": "den"}));
        let fewer = json!({"options": [{"code": "size", "names": {"vi": "Cỡ"}, "values": [{"code": "24", "names": {"vi": "24"}}]}]});
        refused(&app, "PATCH", &uri, Some(fewer), (409, "catalog.option_value_in_use")).await;
        // Bỏ hết tuỳ chọn khi còn ba biến thể: chúng thành giống nhau.
        refused(&app, "PATCH", &uri, Some(json!({"options": []})), (409, "catalog.option_combination_taken")).await;
        for variant in &wider["variants"].as_array().unwrap()[1..] {
            ok(&app, "DELETE", &format!("{variants}/{}", id(variant)), None).await;
        }
        let plain = ok(&app, "PATCH", &uri, Some(json!({"options": []}))).await;
        assert_eq!(plain["variants"][0]["options"], json!({}));
        // Sửa, bỏ giá trị của biến thể; `null` khác với vắng.
        let one = format!("{variants}/{}", id(&plain["variants"][0]));
        ok(&app, "PATCH", &one, Some(json!({"weight_grams": 2600, "length_mm": 380}))).await;
        let sized = ok(&app, "PATCH", &one, Some(json!({"length_mm": null, "active": false}))).await;
        let sized = &sized["variants"][0];
        assert_eq!((&sized["weight_grams"], &sized["length_mm"], &sized["active"]), (&json!(2600), &Value::Null, &json!(false)));
        refused(&app, "PATCH", &format!("{variants}/{}", Uuid::nil()), Some(json!({})), (404, "catalog.variant_not_found")).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mo_ban_doi_du_dieu_kien_va_giu_dieu_kien_do() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body =
            json!({"kind": "service", "translations": [{"locale": "vi", "name": "Mài dao"}]});
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&made));
        let sale = format!("{uri}/put-on-sale");
        refused(
            &app,
            "POST",
            &format!("{uri}/stop-selling"),
            None,
            (409, "catalog.product_not_on_sale"),
        )
        .await;
        let answer = refused(&app, "POST", &sale, None, (409, "catalog.not_ready")).await;
        assert_eq!(problems(&answer), ["variants:required"]);
        let full = ok(&app, "POST", &format!("{uri}/variants"), Some(json!({"sku": "MD"}))).await;
        let variant = format!("{uri}/variants/{}", id(&full["variants"][0]));
        let price = format!("{variant}/price");
        let answer = refused(&app, "POST", &sale, None, (409, "catalog.not_ready")).await;
        assert_eq!(answer["errors"][0]["detail"], "1 biến thể đang bật chưa có giá VND");
        // Giá bằng tiền khác không tính; giá VND chưa gồm thuế lưu được nhưng không mở bán được.
        ok(&app, "PUT", &price, Some(json!({"amount_minor": 500, "currency": "USD"}))).await;
        ok(&app, "PUT", &price, Some(json!({"amount_minor": 50_000, "tax_included": false}))).await;
        let answer = refused(&app, "POST", &sale, None, (409, "catalog.not_ready")).await;
        assert_eq!(problems(&answer), ["variants.price.tax_included:required"]);
        ok(&app, "PUT", &price, Some(json!({"amount_minor": 50_000}))).await;
        let selling = ok(&app, "POST", &sale, None).await;
        assert_eq!(selling["status"], "active");
        assert_ne!(selling["first_active_at"], Value::Null);
        assert_eq!(
            ok(&app, "POST", &sale, None).await["version"],
            selling["version"],
            "mở bán lần nữa không đổi gì"
        );

        // Đang bán: không sửa được thành không đủ điều kiện, dữ liệu còn nguyên.
        for (method, target, body) in [
            ("DELETE", &price, None),
            ("PUT", &price, Some(json!({"amount_minor": 50_000, "tax_included": false}))),
            ("PATCH", &variant, Some(json!({"active": false}))),
        ] {
            refused(&app, method, target, body, (409, "catalog.not_ready")).await;
        }
        assert_eq!(ok(&app, "GET", &uri, None).await, selling);
        // Từng mở bán: không xoá được sản phẩm hay biến thể, kể cả khi đã ngừng bán.
        let stopped = ok(&app, "POST", &format!("{uri}/stop-selling"), None).await;
        assert_eq!(
            (&stopped["status"], &stopped["first_active_at"]),
            (&json!("inactive"), &selling["first_active_at"])
        );
        refused(&app, "DELETE", &uri, None, (409, "catalog.was_on_sale")).await;
        refused(&app, "DELETE", &variant, None, (409, "catalog.was_on_sale")).await;
        ok(&app, "DELETE", &format!("{price}?currency=usd"), None).await;
        ok(&app, "DELETE", &price, None).await;
        refused(&app, "POST", &sale, None, (409, "catalog.not_ready")).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_sach_loc_va_phan_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Bếp Mộc"}))).await);
        let mut skus = Vec::new();
        for number in 0..5 {
            let mut body = simple(&format!("Áo số {number}"), &format!("AO-{number}"));
            if number == 3 {
                body["brand_id"] = json!(brand);
                body["kind"] = json!("digital");
            }
            skus.push(
                ok(&app, "POST", "/products", Some(body)).await["variants"][0]["sku"].clone(),
            );
        }
        on_sale(&app, "ada", pan()).await;
        let list = async |query: &str| -> Vec<String> {
            let (status, body) =
                send(&app, "bob", "GET", &format!("/products{query}"), "*", None).await;
            assert_eq!(status, StatusCode::OK, "{query}: {body}");
            body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|one| one["skus"][0].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(list("?status=active").await, ["CG26"]);
        assert_eq!(list(&format!("?brand_id={brand}")).await, ["AO-3"]);
        assert_eq!(list("?kind=digital").await, ["AO-3"]);
        // Tìm theo tên không dấu ở ngôn ngữ nào cũng được, theo SKU, theo mã vạch; `%` là chữ thường.
        assert_eq!(list("?q=cast%20iron").await, ["CG26"]);
        assert_eq!(list("?q=ao%20so%202").await, ["AO-2"]);
        assert_eq!(list("?q=cg24").await, ["CG26"]);
        assert_eq!(list("?q=400638").await, ["CG26"]);
        assert_eq!(list("?q=%25").await, Vec::<String>::new());
        // Phân trang keyset: đủ, không lặp.
        let (mut seen, mut uri) = (Vec::new(), "/products?limit=2&order=asc".to_owned());
        loop {
            let (_, body) = send(&app, "bob", "GET", &uri, "*", None).await;
            seen.extend(body["data"].as_array().unwrap().iter().map(|one| one["skus"][0].clone()));
            let Some(cursor) = body["pagination"]["next_cursor"].as_str() else { break };
            uri = format!("/products?limit=2&order=asc&cursor={cursor}");
        }
        skus.push(json!("CG26"));
        assert_eq!(seen, skus);
        // Số câu SQL của một trang không theo số sản phẩm.
        let cost = async |limit: u32| {
            let uri = format!("/api/v1/catalog/products?limit={limit}");
            app.statements(app.get(&uri).token("bob").send()).await.1.len()
        };
        assert_eq!(cost(1).await, cost(6).await);
    })
    .await
    .unwrap();
}
