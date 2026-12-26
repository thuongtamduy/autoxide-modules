//! Nhập trạng thái hàng loạt và xuất danh sách kiện qua khung của lõi: chạy thử không ghi, lỗi đúng dòng đúng cột, nhập lại không làm hai lần, từng bộ lọc, đúng quyền.

use autoxide_testkit::MemoryStorage;

use self::kit::Storage;
use super::*;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

async fn world(test: &TestDatabase) -> Store {
    let app = people(builder(test))
        .publish_users()
        .provide::<dyn Storage>(std::sync::Arc::new(MemoryStorage::new()));
    stock_up(app.build().await.unwrap()).await
}

/// Nhập và chạy; trả (số dòng đã ghi, lỗi `dòng cột mã`).
async fn import(app: &TestApp, who: &str, csv: &str, dry_run: bool) -> (i64, Vec<String>) {
    let uri = format!("/api/v1/kernel/imports?importer=shipping.parcel_updates&dry_run={dry_run}");
    let made = app.post(&uri).token(who).bytes(csv.as_bytes().to_vec()).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    let own = format!("/kernel/imports/{}", id(&made.json()["data"]));
    drain(app).await;
    let (_, view) = call(app, who, "GET", &own, None).await;
    assert_eq!(view["data"]["status"], "succeeded", "{view}");
    let (_, errors) = call(app, who, "GET", &format!("{own}/errors?limit=100"), None).await;
    let errors = errors["data"].as_array().unwrap().iter().map(|error| {
        let column = error["column"].as_str().unwrap_or("-");
        format!("{} {column} {}", error["row"], error["code"].as_str().unwrap())
    });
    (view["data"]["rows_written"].as_i64().unwrap(), errors.collect())
}

#[tokio::test]
async fn nhap_trang_thai() {
    TestDatabase::run(async |test| {
        let store = world(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (sold, one) = store.packed(&store.fake, &pan).await;
        let (_, two) = store.packed(&store.own, &pan).await;
        let (back, three) = store.packed(&store.own, &pan).await;
        store.app.clock().set(at("2026-12-22T03:00:00Z"));
        let csv = format!(
            "parcel,status,at,collected,restock,place,note\n\
             {},picked_up,2026-12-20T05:00:00Z,,,Kho Ví Dụ,\n\
             {},delivered,2026-12-21T05:00:00Z,125000,,,\n\
             {},in_transit,2026-12-21T06:00:00Z,,,,đi đường vòng\n\
             {},returned,,,true,,\n",
            text(&one["tracking_code"]).to_lowercase(),
            text(&one["tracking_code"]),
            text(&two["number"]),
            text(&back["number"]),
        );
        assert_eq!(import(&store, "boss", &csv, true).await, (0, vec![]));
        assert_eq!(store.journey(&one).await, ["waiting"], "chạy thử không ghi gì");
        assert_eq!(import(&store, "boss", &csv, false).await, (4, vec![]));
        assert_eq!(store.journey(&one).await, ["waiting", "picked_up", "delivered"]);
        assert_eq!(minor(&store.order_seen(&sold).await["amounts"], "paid_minor"), 125_000);
        assert_eq!(store.seen(&two).await["status"], "in_transit");
        let seen = store.seen(&three).await;
        assert_eq!((&seen["status"], &seen["settled"]), (&json!("returned"), &json!(true)));
        // Người ghi trong hành trình là người nhập file, không phải máy.
        let uri = format!("/shipping/parcels/{}/history", id(&two));
        let (_, page) = call(&store, "boss", "GET", &uri, None).await;
        assert_eq!(page["data"][0]["recorded_by"], json!(Uuid::from_u128(BOSS)));
        // Nhập lại đúng file đó: dòng nào kiện đã đóng thì báo, dòng khác không làm gì thêm.
        let (_, errors) = import(&store, "boss", &csv, false).await;
        assert!(errors.iter().all(|one| one.contains("wrong_status")), "{errors:?}");
        assert_eq!(store.journey(&two).await.len(), 2);
        assert_eq!(audit(&store).await, 3);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loi_dung_dong_dung_cot() {
    TestDatabase::run(async |test| {
        let store = world(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, one) = store.packed(&store.own, &pan).await;
        let number = text(&one["number"]);
        let csv = format!(
            "parcel,status,at,reason,collected,restock\n\
             KHONGCO,delivered,,,,\n\
             {number},bay,,,,\n\
             {number},failed,,,,\n\
             {number},delivered,2027-01-01T00:00:00Z,,,\n\
             {number},picked_up,,,5,\n\
             {number},returned,,,,\n"
        );
        let (written, errors) = import(&store, "boss", &csv, false).await;
        assert_eq!(written, 0);
        let expected = [
            "parcel not_found",
            "status choice",
            "reason required",
            "at future",
            "collected only_delivered",
            "restock required",
        ];
        assert_eq!(errors.len(), expected.len(), "{errors:?}");
        for (error, end) in errors.iter().zip(expected) {
            assert!(error.ends_with(end), "{error}: {end}");
        }
        // Người ghi kiện không nhập được tiền; người chỉ đọc không nhập được gì.
        let csv = format!("parcel,status,collected\n{number},delivered,130000\n");
        let (_, errors) = import(&store, "clerk", &csv, false).await;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("permission_denied"), "{errors:?}");
        let uri = "/api/v1/kernel/imports?importer=shipping.parcel_updates";
        let answer =
            store.post(uri).token("reader").bytes(csv.as_bytes().to_vec()).send().await.unwrap();
        assert_eq!(answer.status_code().as_u16(), 403);
        assert_eq!(store.seen(&one).await["status"], "waiting");
        // Đơn từ chối lúc làm theo: dòng đó nằm ở danh sách cập nhật, có lý do.
        let old = format!("parcel,status,at\n{number},delivered,2026-12-19T00:00:00Z\n");
        assert_eq!(import(&store, "boss", &old, false).await.0, 1);
        let (_, page) =
            call(&store, "reader", "GET", "/shipping/updates?state=refused", None).await;
        assert_eq!(
            (&page["data"][0]["source"], &page["data"][0]["problem"]),
            (&json!("import"), &json!("validation_failed"))
        );
        assert_eq!(audit(&store).await, 1);
    })
    .await
    .unwrap();
}

async fn export(app: &TestApp, who: &str, filters: Value) -> Vec<String> {
    let body = json!({"exporter": "shipping.parcels", "filters": filters});
    let made = ok(app, who, "POST", "/kernel/exports", Some(body)).await;
    let own = format!("/kernel/exports/{}", id(&made));
    drain(app).await;
    let done = ok(app, who, "GET", &own, None).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let file = app.get(&format!("/api/v1{own}/download")).token(who).send().await.unwrap();
    let raw = file.text();
    assert!(
        !raw.contains("Ada") && !raw.contains("Trang Tien") && !raw.contains("0912345678"),
        "{raw}"
    );
    let rows = raw.trim_start_matches('\u{feff}').lines().skip(1);
    rows.map(|row| row.split(',').next().unwrap().trim_matches('"').to_owned()).collect()
}

#[tokio::test]
async fn xuat_co_loc() {
    TestDatabase::run(async |test| {
        let store = world(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, one) = store.packed(&store.fake, &pan).await;
        store.app.clock().set(at("2026-12-20T17:30:00Z"));
        let (_, two) = store.packed(&store.own, &pan).await;
        store.say(&two, json!({"status": "picked_up"})).await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/payments", id(&order)),
            Some(json!({"key": "1", "method": "cod", "amount_minor": 5})),
        )
        .await;
        drain(&store).await;
        let (a, b) = (text(&one["number"]), text(&two["number"]));
        for (filters, expected) in [
            (json!({}), vec![&a, &b]),
            (json!({"status": "picked_up"}), vec![&b]),
            (json!({"carrier": "fake"}), vec![&a]),
            (json!({"problem": true}), vec![&a]),
            (json!({"created_from": "2026-12-21"}), vec![&b]),
            (json!({"created_to": "2026-12-20"}), vec![&a]),
            (json!({"org_id": root(&store).as_uuid()}), vec![&a, &b]),
            (json!({"org_id": Uuid::now_v7()}), vec![]),
        ] {
            assert_eq!(
                export(&store, "reader", filters.clone()).await.iter().collect::<Vec<_>>(),
                expected,
                "{filters}"
            );
        }
        let body = json!({"exporter": "shipping.parcels"});
        let (status, _) = call(&store, "nobody", "POST", "/kernel/exports", Some(body)).await;
        assert_eq!(status.as_u16(), 403);
    })
    .await
    .unwrap();
}
