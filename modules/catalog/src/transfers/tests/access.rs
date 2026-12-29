//! Quyền và phạm vi chi nhánh xét lúc job chạy; tách khách khi vừa xuất.

use super::*;

#[tokio::test]
async fn quyen_xet_luc_job_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}", id(&made));
        let amount = async || {
            ok(&app, "GET", &uri, None).await["variants"][0]["prices"][0]["amount_minor"].clone()
        };
        // Không có quyền giá: không đổi giá được, dù đổi được tên; không tạo được hàng có giá.
        let csv = "sku,name,price\nAO,Áo mới,100000\nAO,Áo mới,1\nQUAN,Quần,5\n";
        let (_, errors) = import(&app, "ben", "catalog.products", csv, false).await;
        let denied = |row| (row, "price".to_owned(), "permission_denied".to_owned());
        assert_eq!(errors, [denied(3), denied(4)]);
        assert_eq!(amount().await, 100_000);
        assert_eq!(ok(&app, "GET", &uri, None).await["translations"][0]["name"], "Áo mới");

        // Có quyền lúc gửi, bị rút trước khi job chạy: không đổi được giá.
        app.users().set("ben", rights(&ALL));
        let queued = queue(&app, "ben", "catalog.products", "sku,price\nAO,7\n", false).await;
        app.users().set("ben", rights(&["catalog.read", "catalog.write"]));
        let view = run(&app, "ben", &queued).await;
        assert_eq!((&view["rows_written"], &view["rows_failed"]), (&json!(0), &json!(1)), "{view}");
        assert_eq!(amount().await, 100_000);
        // Rút cả quyền nhập: lượt hỏng trước khi ghi.
        app.users().set("ben", rights(&ALL));
        let queued = queue(&app, "ben", "catalog.products", "sku,price\nAO,7\n", false).await;
        app.users().set("ben", rights(&["catalog.read"]));
        let view = run(&app, "ben", &queued).await;
        assert_eq!(view["status"], "failed", "{view}");
        assert_eq!(amount().await, 100_000);

        // Xuất cũng vậy.
        app.users().set("ben", rights(&["catalog.read"]));
        let export = start_export(&app, "ben", "products", json!({})).await;
        app.users().set("ben", rights(&[]));
        drain(&app).await;
        app.users().set("ben", rights(&["catalog.read"]));
        let made =
            app.get(&format!("{EXPORTS}/{export}")).token("ben").send().await.unwrap().json();
        let made = &made["data"];
        assert_eq!(
            (&made["status"], &made["error"]["code"]),
            (&json!("failed"), &json!("permission_revoked")),
            "{made}"
        );
        assert_ne!(download(&app, "ben", &export).await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhanh_khac_khong_cham_toi() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::nil()));
        let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .member("north", 1, tree.a, &grants)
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
        let brand = ok_as(&app, "north", "POST", "/brands", Some(json!({"name": "Bắc"}))).await;
        let category = json!({"translations": [{"locale": "vi", "name": "Bắc"}]});
        let category = ok_as(&app, "north", "POST", "/categories", Some(category)).await;
        let mut body = simple("Áo Bắc", "N-1");
        body["brand_id"] = json!(id(&brand));
        body["category_ids"] = json!([id(&category)]);
        let made = on_sale(&app, "north", body).await;
        let uri = format!("/products/{}", id(&made));

        // Của nhánh khác: đổi gì cũng vậy, kể cả gửi đúng giá đang có (không đoán được giá), kể cả theo slug.
        let csv = "sku,name,price,slug\nN-1,,100000,\nN-1,Đổi,1,\nS-9,Chen,1,ao-bac\n";
        for dry_run in [true, false] {
            let (view, errors) = import(&app, "south", "catalog.products", csv, dry_run).await;
            let refused = |row, column: &str| (row, column.to_owned(), "no_access".to_owned());
            assert_eq!(
                errors,
                [refused(2, "sku"), refused(3, "sku"), refused(4, "slug")],
                "{view}"
            );
        }
        for (importer, csv, column) in [
            ("catalog.brands", "brand,name\nbac,Đổi\n", "brand"),
            ("catalog.categories", "category,name\nbac,Đổi\n", "category"),
        ] {
            let (_, errors) = import(&app, "south", importer, csv, false).await;
            assert_eq!(errors, [(2, column.to_owned(), "no_access".to_owned())]);
        }
        // Không tạo được ở nút ngoài phạm vi, không gắn được thương hiệu, danh mục của nhánh khác.
        let csv = format!(
            "sku,name,org_id,brand,categories\nS-1,Lấn,{},,\nS-2,Mượn,,bac,\nS-3,Mượn,,,bac\n",
            tree.a.as_uuid()
        );
        let (view, errors) = import(&app, "south", "catalog.products", &csv, false).await;
        assert_eq!((view["rows_written"].as_i64(), errors.len()), (Some(0), 3), "{errors:?}");
        assert_eq!(ok_as(&app, "north", "GET", &uri, None).await, made);

        // Người chỉ có quyền ở một nhánh xuất đúng hàng mình thấy, không có gì của nhánh kia; file của người khác như không
        // có.
        ok_as(&app, "south", "POST", "/brands", Some(json!({"name": "Nam"}))).await;
        ok_as(&app, "south", "POST", "/products", Some(simple("Áo Nam", "S-7"))).await;
        for (kind, own, other) in [("products", "S-7", "N-1"), ("brands", "Nam", "Bắc")] {
            let file = export(&app, "south", kind).await;
            assert!(file.contains(own) && !file.contains(other), "{kind}: {file}");
        }
        let file = export(&app, "south", "categories").await;
        assert!(!file.contains("bac"), "{file}");
        let theirs = start_export(&app, "north", "products", json!({})).await;
        drain(&app).await;
        assert_eq!(download(&app, "south", &theirs).await.0, StatusCode::NOT_FOUND);
        assert_eq!(download(&app, "ada", &theirs).await.0, StatusCode::NOT_FOUND);
        let (status, file) = download(&app, "north", &theirs).await;
        assert_eq!(status, StatusCode::OK);
        assert!(line(&file, "N-1").contains("Áo Bắc"), "{file}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tach_khach_khi_vua_xuat() {
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(0xada), ALL.map(str::to_owned));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let root = autoxide_kernel::tenancy::root_of(acme.id());
        let tree = Tree::planned(root).plant(&app, Some("acme")).await;
        let mut body = simple("Áo", "AO");
        body["org_id"] = json!(tree.a.as_uuid());
        ok(&app, "POST", "/products", Some(body)).await;
        // Vừa xuất xong rồi tách: file ở lại, không chặn lượt tách; khách mới xuất được hàng của mình.
        start_export(&app, "ada", "products", json!({})).await;
        drain(&app).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        assert!(export(&app, "north", "products").await.contains("AO"));
    })
    .await
    .unwrap();
}
