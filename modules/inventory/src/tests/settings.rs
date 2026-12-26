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
