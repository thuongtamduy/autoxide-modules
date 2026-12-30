//! Phản ví dụ của lượt kiểm độc lập thứ nhất: huỷ ở hãng, địa chỉ nhận tin, dữ liệu cá nhân.

use autoxide_kernel::access::Principal;

use super::carrier::Mood;
use super::*;

/// Đơn huỷ, hãng không chịu huỷ, người tự huỷ ở trang của hãng rồi ghi lại: hết việc thì phải hết vướng.
#[tokio::test]
async fn huy_xong_van_vuong_mai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, parcel) = store.packed(&store.fake, &pan).await;
        store.carrier().set(Mood::Refuses);
        let uri = format!("/orders/{}/cancel", id(&order));
        ok(&store, "boss", "POST", &uri, Some(json!({"reason": "buyer_asked"}))).await;
        drain(&store).await;
        assert_eq!(store.seen(&parcel).await["problem"], "shipping.order_cancelled");
        store.carrier().set(Mood::Kind);
        let uri = format!("/shipping/parcels/{}/cancel", id(&parcel));
        ok(&store, "boss", "POST", &uri, Some(json!({"cancelled_at_carrier": true}))).await;
        ok(&store, "boss", "POST", &format!("/shipping/parcels/{}/retry", id(&parcel)), None).await;
        pass(&store, Duration::from_days(2)).await;
        let seen = store.seen(&parcel).await;
        assert_eq!((&seen["status"], &seen["problem"]), (&json!("cancelled"), &Value::Null));
    })
    .await
    .unwrap();
}

/// Ghi chú viết thêm sau lượt dọn 90 ngày: không bao giờ được dọn nữa.
#[tokio::test]
async fn ghi_chu_sau_khi_da_don() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        store.say(&parcel, json!({"status": "delivered"})).await;
        pass(&store, Duration::from_days(92)).await;
        let uri = format!("/shipping/parcels/{}", id(&parcel));
        ok(&store, "boss", "PATCH", &uri, Some(json!({"note": "Chị Ada 0912345678 gọi lại"})))
            .await;
        for _ in 0..10 {
            pass(&store, Duration::from_days(40)).await;
        }
        assert_eq!(store.seen(&parcel).await["note"], Value::Null);
    })
    .await
    .unwrap();
}

/// Địa chỉ nhận tin là của cả khách thuê: người chỉ quản lý một nhánh không được thấy.
#[tokio::test]
async fn nhanh_xem_dia_chi_nhan_tin() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::access::{Grant, Scope};
        let (app, acme, tree) = super::shop::acme(test).await;
        let grant = |name: &str| (name.to_owned(), Grant::new(tree.a, Scope::Subtree));
        let grants: Vec<_> = everything().into_iter().map(grant).collect();
        let branch = Principal::with_grants(Uuid::from_u128(0x10), grants).in_tenant(acme.id());
        app.users().set("branch", branch);
        let uri = format!("/shipping/carriers?org_id={}", tree.a.as_uuid());
        let (status, page) = call(&app, "branch", "GET", &uri, None).await;
        assert!(status.is_success(), "{page}");
        assert_eq!(page["data"][0]["webhook_url"], Value::Null, "{page}");
    })
    .await
    .unwrap();
}
