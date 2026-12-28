//! Kho và ngưỡng: kiểm đầu vào, phiên bản, xoá, mức tồn đổi theo ngưỡng.

use super::*;

#[tokio::test]
async fn kho_them_sua_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = root(&app).as_uuid();
        let bad = json!({"code": "kho số 1", "name": " ", "priority": -1, "serves": "ai", "org_id": root});
        let answer = refused(&app, "ada", "POST", "/warehouses", Some(bad), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["code:characters", "name:required", "priority:range", "serves:choice"]);
        // Không nêu nút: nút duy nhất của người gọi.
        let made = ok(&app, "ada", "POST", "/warehouses", Some(json!({"code": "kho-1", "name": "Kho Một"}))).await;
        assert_eq!((&made["code"], &made["org_id"], &made["serves"], &made["priority"]), (&json!("KHO-1"), &json!(root), &json!("units_below"), &json!(100)));
        let twice = json!({"code": "KHO-1", "name": "x"});
        refused(&app, "ada", "POST", "/warehouses", Some(twice), (409, "inventory.warehouse_code_taken")).await;
        refused(&app, "kim", "POST", "/warehouses", Some(json!({"code": "x", "name": "x"})), (403, "permission_denied")).await;

        let own = format!("/inventory/warehouses/{}", id(&made));
        let body = |code: &str| Some(json!({"code": code, "name": "Kho Hai", "active": true, "priority": 5, "serves": "everyone", "allow_backorder": true}));
        let version = made["version"].as_str().unwrap();
        let (status, changed) = call(&app, "ada", "PUT", &own, version, body("KHO-2")).await;
        assert!(status.is_success(), "{changed}");
        let (status, answer) = call(&app, "ada", "PUT", &own, version, body("KHO-3")).await;
        assert_eq!((status.as_u16(), &answer["code"]), (412, &json!("precondition_failed")));
        // Sửa mà không đổi gì thì phiên bản giữ nguyên.
        let (_, same) = call(&app, "ada", "PUT", &own, "*", body("KHO-2")).await;
        assert_eq!(same["data"], changed["data"]);
        let other = warehouse(&app, "KHAC", json!({})).await;
        refused(&app, "ada", "PUT", &format!("/warehouses/{other}"), body("kho-2"), (409, "inventory.warehouse_code_taken")).await;

        // Thứ tự danh sách là thứ tự xuất hàng.
        let (_, page) = call(&app, "bob", "GET", "/inventory/warehouses", "*", None).await;
        let codes: Vec<&str> = page["data"].as_array().unwrap().iter().map(|one| one["code"].as_str().unwrap()).collect();
        assert_eq!(codes, ["KHO-2", "KHAC"]);

        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&other, &pan, 1)).await;
        refused(&app, "ada", "DELETE", &format!("/warehouses/{other}"), None, (409, "inventory.warehouse_in_use")).await;
        // Kho chỉ có ngưỡng khai sẵn thì chưa phải là đã dùng.
        let settings = format!("/warehouses/{}/stock/{pan}/settings", id(&made));
        ok(&app, "ada", "PUT", &settings, Some(json!({"low_threshold": 3}))).await;
        ok(&app, "ada", "DELETE", &format!("/warehouses/{}", id(&made)), None).await;
        let (status, _) = call(&app, "ada", "GET", &own, "*", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nguong_sap_het_va_phien_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        let row = stock(&app, &house, &pan).await;
        assert_eq!(row["level"], "in_stock");
        let uri = format!("/inventory/warehouses/{house}/stock/{pan}/settings");
        let version = row["version"].as_str().unwrap().to_owned();
        // Hàng ra vào không làm cũ phiên bản của ngưỡng.
        post(&app, receipt(&house, &pan, 1)).await;
        let (status, set) =
            call(&app, "ada", "PUT", &uri, &version, Some(json!({"low_threshold": 6}))).await;
        assert!(status.is_success(), "{set}");
        assert_eq!(
            (&set["data"]["level"], &set["data"]["low_threshold"]),
            (&json!("low_stock"), &json!(6))
        );
        let (status, _) =
            call(&app, "ada", "PUT", &uri, &version, Some(json!({"low_threshold": 1}))).await;
        assert_eq!(status.as_u16(), 412);
        let answer = refused(
            &app,
            "ada",
            "PUT",
            &uri.replace("/inventory", ""),
            Some(json!({"low_threshold": -1})),
            (422, "validation_failed"),
        )
        .await;
        assert_eq!(problems(&answer), ["low_threshold:range"]);
        refused(
            &app,
            "kim",
            "PUT",
            &uri.replace("/inventory", ""),
            Some(json!({})),
            (403, "permission_denied"),
        )
        .await;
        let (_, page) =
            call(&app, "bob", "GET", "/inventory/stock?level=low_stock", "*", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 1);
        post(&app, adjustment(&house, &pan, -6)).await;
        assert_eq!(stock(&app, &house, &pan).await["level"], "out_of_stock");
        post(&app, receipt(&house, &pan, 7)).await;
        assert_eq!(stock(&app, &house, &pan).await["level"], "in_stock");
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hàng cận hạn không bán cho đơn mới khi còn dưới số ngày đã đặt; đơn đã giữ thì vẫn giao được tới ngày cuối.
#[tokio::test]
async fn con_du_ngay_han_moi_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock()
            .set(autoxide_kernel::time::Timestamp::parse_rfc3339("2027-06-01T03:00:00Z").unwrap());
        let (house, milk) = (warehouse(&app, "K1", json!({})).await, milk(&app, "SUA").await);
        post(&app, lot_receipt(&house, &milk, 4, "GAN", "2027-06-10")).await;
        post(&app, lot_receipt(&house, &milk, 5, "XA", "2027-12-31")).await;
        let held = hold(&app, "orders:1", &[of(&milk, 1)]).await;
        assert_eq!(held.lines[0].lot.as_deref(), Some("GAN"));
        let uri = format!("/warehouses/{house}/stock/{milk}/settings");
        // Còn 9 ngày: đặt 9 thì còn bán, đặt 10 thì không.
        for (days, available, short) in [(9, 8, 0), (10, 5, 3)] {
            let row = ok(&app, "ada", "PUT", &uri, Some(json!({"min_days_left": days}))).await;
            assert_eq!(
                (&row["available"], &row["short_dated"], &row["expired"]),
                (&json!(available), &json!(short), &json!(0)),
                "{days}"
            );
        }
        // Lô nhập sau khi đặt cũng theo.
        post(&app, lot_receipt(&house, &milk, 2, "MOI", "2027-06-05")).await;
        assert_eq!(stock(&app, &house, &milk).await["available"], 5);
        let next = hold(&app, "orders:2", &[of(&milk, 1)]).await;
        assert_eq!(next.lines[0].lot.as_deref(), Some("XA"));
        let gone = orders(&app)
            .commit(&app.default_tenant(), Actor::system(), named("orders:1"))
            .await
            .unwrap();
        assert_eq!(gone.lines[0].lot.as_deref(), Some("GAN"));
        // Bỏ số ngày: bán lại tới ngày cuối.
        let row = ok(&app, "ada", "PUT", &uri, Some(json!({}))).await;
        assert_eq!((&row["available"], &row["short_dated"]), (&json!(3 + 5 + 2 - 1), &json!(0)));
        let answer = refused(
            &app,
            "ada",
            "PUT",
            &uri,
            Some(json!({"min_days_left": 3651, "reorder_to": 5, "location": "kệ #1"})),
            (422, "validation_failed"),
        )
        .await;
        let mut found = problems(&answer);
        found.sort();
        assert_eq!(found, ["location:characters", "low_threshold:required", "min_days_left:range"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Đề xuất nhập thêm trừ thứ đang tới: từ kho khác và từ nhà cung cấp.
#[tokio::test]
async fn de_xuat_nhap_them() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let far = warehouse(&app, "K2", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        for variant in [&pan, &lid] {
            post(&app, receipt(&house, variant, 3)).await;
        }
        post(&app, receipt(&far, &pan, 50)).await;
        let set = async |variant: &str, body: Value| {
            ok(&app, "ada", "PUT", &format!("/warehouses/{house}/stock/{variant}/settings"), Some(body)).await
        };
        set(&pan, json!({"low_threshold": 5, "reorder_to": 20})).await;
        set(&lid, json!({"low_threshold": 5})).await;
        let answer = refused(&app, "ada", "PUT", &format!("/warehouses/{house}/stock/{pan}/settings"), Some(json!({"low_threshold": 5, "reorder_to": 5})), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["reorder_to:range"]);
        let wanted = async || {
            let rows = listed(&app, "bob", &format!("/reorder?warehouse_id={house}")).await;
            let of = |variant: &str| rows.iter().find(|row| row["stock"]["variant_id"] == variant).map(|row| (row["expected"].as_i64().unwrap(), row["suggested"].as_i64().unwrap()));
            (of(&pan), of(&lid))
        };
        // Vung không đặt mức: vừa đủ để hết báo thiếu (trên ngưỡng 5).
        assert_eq!(wanted().await, (Some((3, 17)), Some((3, 3))));
        let sending = json!({"from_warehouse_id": far, "to_warehouse_id": house, "lines": [{"variant_id": pan, "quantity": 2}]});
        ok(&app, "ada", "POST", "/transfers", Some(sending)).await;
        assert_eq!(wanted().await.0, Some((5, 15)));
        let order = json!({"warehouse_id": house, "lines": [{"variant_id": pan, "quantity": 4}]});
        ok(&app, "ada", "POST", "/purchases", Some(order)).await;
        // 3 + 2 + 4 = 9, trên ngưỡng: không phải đặt nữa, nhưng vẫn đang thấp nên còn trong danh sách.
        assert_eq!(wanted().await.0, Some((9, 0)));
        post(&app, receipt(&house, &pan, 10)).await;
        assert_eq!(wanted().await.0, None);
        audit(&app).await;
    })
    .await
    .unwrap();
}
