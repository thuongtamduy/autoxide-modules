//! Các cột thuộc tính, SEO, số đo, bảo hành; bộ lọc của file xuất.

use super::*;

#[tokio::test]
async fn thuoc_tinh_va_seo_qua_file() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        attributes(&app, "ada").await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}", id(&made));
        // Thuộc tính, lựa chọn không có: dòng lỗi, không tạo gì; JSON sai cũng vậy. Dòng khác vẫn ghi.
        let csv = "sku,attributes,meta_title,noindex\n\
            AO,\"{\"\"mau\"\": 1}\",,\n\
            AO,\"{\"\"bep\"\": [\"\"cui\"\"]}\",,\n\
            AO,do-day=2,,\n\
            AO,\"{\"\"do-day\"\": 2}\",Áo đẹp,true\n";
        let (view, errors) = import(&app, "ada", "catalog.products", csv, false).await;
        let at = |row, column: &str, code: &str| (row, column.to_owned(), code.to_owned());
        assert_eq!(
            errors,
            [
                at(2, "attributes", "not_found"),
                at(3, "attributes", "not_found"),
                at(4, "attributes", "format")
            ],
            "{view}"
        );
        let now = ok(&app, "GET", &uri, None).await;
        assert_eq!(now["attributes"][0]["value"], 2, "{now}");
        assert_eq!(now["translations"][0]["seo"]["meta_title"], "Áo đẹp");
        assert_eq!(now["translations"][0]["seo"]["noindex"], true);
        assert_eq!(ok(&app, "GET", "/attributes", None).await.as_array().unwrap().len(), 3);
        // `null` là bỏ giá trị; chạy thử không ghi.
        let csv = "sku,attributes,meta_title\nAO,\"{\"\"do-day\"\": null}\",Khác\n";
        clean(&app, "ada", "catalog.products", csv, true).await;
        assert_eq!(ok(&app, "GET", &uri, None).await, now);
        clean(&app, "ada", "catalog.products", csv, false).await;
        let after = ok(&app, "GET", &uri, None).await;
        assert_eq!(after["attributes"], json!([]), "{after}");
    })
    .await
    .unwrap();
}

/// Bộ lọc chỉ làm hẹp: mỗi bộ lọc cho đúng phần của nó, cùng nhau thì phải khớp hết, và không bao giờ mở ra thứ người xuất không được xem. Tool MCP
/// của core nhận đúng các bộ lọc đó và cho cùng file.
#[tokio::test]
async fn bo_loc_khi_xuat() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::nil()));
        let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .member("south", 2, tree.b, &grants)
            .publish_users()
            .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let (a, b) = (tree.a.as_uuid(), tree.b.as_uuid());
        let category = async |name: &str, parent: Option<&str>, org: Uuid| {
            let mut body = json!({"org_id": org, "translations": [{"locale": "vi", "name": name}]});
            body["parent_id"] = json!(parent);
            id(&ok(&app, "POST", "/categories", Some(body)).await)
        };
        let brand = async |name: &str, org: Uuid| {
            id(&ok(&app, "POST", "/brands", Some(json!({"name": name, "org_id": org}))).await)
        };
        let root = tree.root.as_uuid();
        let kitchen = category("Bếp", None, root).await;
        let pans = category("Chảo", Some(&kitchen), root).await;
        category("Riêng A", None, a).await;
        let (moc, _) = (brand("Mộc", root).await, brand("Riêng A", a).await);
        let product = async |sku: &str, org: Uuid, brand: Option<&str>, category: Option<&str>| {
            let mut body = simple(sku, sku);
            body["org_id"] = json!(org);
            body["brand_id"] = json!(brand);
            body["category_ids"] = json!(category.into_iter().collect::<Vec<_>>());
            ok(&app, "POST", "/products", Some(body)).await
        };
        let sold = product("A-1", a, Some(&moc), Some(&pans)).await;
        ok(&app, "POST", &format!("/products/{}/put-on-sale", id(&sold)), None).await;
        product("A-2", a, None, Some(&kitchen)).await;
        product("B-1", b, Some(&moc), None).await;

        let skus = |file: &str| -> Vec<String> {
            let lines = file.lines().skip(1).map(|line| line.split('"').nth(1).unwrap().to_owned());
            lines.collect()
        };
        let nowhere = Uuid::now_v7();
        for (filters, expected) in [
            (json!({}), &["A-1", "A-2", "B-1"][..]),
            (json!({"org_id": a}), &["A-1", "A-2"]),
            (json!({"status": "active"}), &["A-1"]),
            (json!({"status": "draft"}), &["A-2", "B-1"]),
            (json!({"brand_id": moc}), &["A-1", "B-1"]),
            // Kể cả danh mục con.
            (json!({"category_id": kitchen}), &["A-1", "A-2"]),
            (json!({"category_id": pans}), &["A-1"]),
            (json!({"category_id": kitchen, "status": "draft"}), &["A-2"]),
            (json!({"brand_id": moc, "org_id": b, "status": "draft"}), &["B-1"]),
            (json!({"brand_id": moc, "org_id": b, "status": "active"}), &[]),
            (json!({"category_id": nowhere}), &[]),
            (json!({"org_id": nowhere}), &[]),
        ] {
            let file = filtered(&app, "ada", "products", filters.clone()).await;
            assert_eq!(skus(&file), expected, "{filters}");
        }
        // Chi nhánh B hỏi đúng đơn vị A: không dòng nào, như đơn vị không có thật. Không lọc thì vẫn chỉ thấy hàng của mình.
        for (filters, expected) in [(json!({"org_id": a}), &[][..]), (json!({"org_id": nowhere}), &[]), (json!({}), &["B-1"])] {
            let file = filtered(&app, "south", "products", filters.clone()).await;
            assert_eq!(skus(&file), expected, "{filters}");
        }
        for (kind, own, other) in [("categories", "rieng-a", "bep"), ("brands", "rieng-a", "moc")] {
            assert_eq!(skus(&filtered(&app, "ada", kind, json!({"org_id": a})).await), [own], "{kind}");
            let all = skus(&filtered(&app, "ada", kind, json!({})).await);
            assert!(all.contains(&own.to_owned()) && all.contains(&other.to_owned()), "{kind}: {all:?}");
            assert_eq!(skus(&filtered(&app, "south", kind, json!({"org_id": a})).await), [""; 0], "{kind}");
        }

        // Bộ lọc lạ, giá trị sai: từ chối ngay, không có lượt xuất nào.
        let bad = json!({"exporter": "catalog.products", "filters": {"status": "gone", "brand_id": "x", "colour": "do"}});
        let answer = app.post(EXPORTS).token("ada").json(bad).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(answer.json()["errors"].as_array().unwrap().len(), 3, "{}", answer.text());

        // Tool của core: cùng tham số, cùng file.
        let filters = json!({"category_id": kitchen, "status": "draft"});
        let by_rest = filtered(&app, "ada", "products", filters.clone()).await;
        let client = app.mcp("ada").await.unwrap();
        let ask = json!({"exporter": "catalog.products", "filters": filters});
        let made = client.call_tool(tool("kernel.create_export", ask)).await.unwrap();
        assert_ne!(made.is_error, Some(true), "{made:?}");
        let made = made.structured_content.unwrap();
        drain(&app).await;
        let (status, file) = download(&app, "ada", &id(&made["data"])).await;
        assert_eq!((status, quoted(&file)), (StatusCode::OK, by_rest));
        // Không có `catalog.read` thì không xin được.
        app.users().set("ada", Principal::new(Uuid::from_u128(0xada), ["catalog.write".to_owned()]));
        let ask = json!({"exporter": "catalog.products"});
        let answer = app.post(EXPORTS).token("ada").json(ask).send().await.unwrap();
        assert!(answer.status_code().is_client_error(), "{}", answer.text());
    })
    .await
    .unwrap();
}

/// Số đo và bảo hành đi qua file: xuất rồi nhập lại không đổi gì, khai hàng loạt được, ô sai báo đúng cột.
#[tokio::test]
async fn so_do_va_bao_hanh_trong_file() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let head = "sku,name,net_content,shelf_life,tracking,warranty,warranty_place,warranty_exclusions\n";
        let row = "NC,Nước cam,6x330 ml,12 month,lots|expiry,24 month|purchase,Hà Nội,Rơi vỡ\nBH,Bát,1 piece,,,none,,\n";
        clean(&app, "ada", "catalog.products", &format!("{head}{row}"), false).await;
        let file = export(&app, "ada", "products").await;
        for cell in ["\"6x330 ml\"", "\"12 month\"", "\"lots|expiry\"", "\"24 month|purchase\"", "\"Rơi vỡ\""] {
            assert!(line(&file, "\"NC\"").contains(cell), "{cell}: {file}");
        }
        assert!(line(&file, "\"BH\"").contains("\"1 piece\",\"\",\"none\",\"none\""), "{file}");
        assert_eq!(clean(&app, "ada", "catalog.products", &file, false).await, 2);
        assert_eq!(export(&app, "ada", "products").await, file, "nhập lại không đổi gì, kể cả phiên bản");
        // Ô trống giữ nguyên.
        clean(&app, "ada", "catalog.products", "sku,shelf_life,tracking\nNC,1 year,\n", false).await;
        let after = export(&app, "ada", "products").await;
        assert!(line(&after, "\"NC\"").contains("\"6x330 ml\",\"1 year\",\"lots|expiry\""), "{after}");
        let bad = "sku,net_content,shelf_life,tracking,warranty\nNC,1.5 l,,,\nNC,5 lb,,,\nNC,,soon,,\nNC,,,all,\nNC,,,expiry,\nNC,,,,0 day\n";
        let (_, errors) = import(&app, "ada", "catalog.products", bad, false).await;
        let found: Vec<(&str, &str)> = errors.iter().map(|(_, column, code)| (column.as_str(), code.as_str())).collect();
        let expected = [("net_content", "format"), ("net_content", "unit"), ("shelf_life", "format"),
            ("tracking", "invalid"), ("tracking", "needs_lots"), ("warranty", "range")];
        assert_eq!(found, expected);
    })
    .await
    .unwrap();
}
