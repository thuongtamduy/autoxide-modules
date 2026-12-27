//! Hồ sơ khách bị gộp, bị xoá quanh lúc mua: giới hạn mỗi người vẫn đúng, đường nào báo tin cũng thế.
use super::*;

/// Cửa hàng xoá HỒ SƠ của một tài khoản còn sống. Qua event thì tài khoản vẫn bị đếm; qua `CatchUp` (module vừa bật lại) thì sao?
async fn deleted(test: &TestDatabase, caught_up: bool) {
    let store = store(test).await;
    let pan = store.goods("CHAO", 100_000).await;
    store.runs(json!({"max_uses_per_buyer": 1})).await;
    let me = ok(&store, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
    let first = store.buys("lan", &[(&pan, 1)], json!({})).await;
    assert_eq!(minor(&store.seen(&first).await["amounts"], "discount_minor"), 10_000);
    drain(&store).await;
    ok(&store, "boss", "DELETE", &format!("/customers/{}", id(&me)), None).await;
    if caught_up {
        // Event không tới module (đang tắt); bật lại thì `CatchUp` chạy.
        catch_up(&store, &store.default_tenant()).await;
    }
    drain(&store).await;
    let again = store.buys("lan", &[(&pan, 1)], json!({})).await;
    assert_eq!(
        minor(&store.seen(&again).await["amounts"], "discount_minor"),
        0,
        "caught_up {caught_up}"
    );
}

#[tokio::test]
async fn xoa_ho_so_qua_event() {
    TestDatabase::run(async |test| deleted(test, false).await).await.unwrap();
}

#[tokio::test]
async fn xoa_ho_so_qua_catch_up() {
    TestDatabase::run(async |test| deleted(test, true).await).await.unwrap();
}

/// Đơn dựng trước lúc gộp hồ sơ, lấy lượt ngay sau khi event gộp đã xử lý xong.
#[tokio::test]
async fn lay_luot_bang_ho_so_vua_gop() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let program = store.runs(json!({"max_uses_per_buyer": 1})).await;
        let root = root(&store);
        let customer = async |name: &str| {
            let body = json!({"org_id": root.as_uuid(), "name": name, "email": format!("{name}@example.com")});
            id(&ok(&store, "boss", "POST", "/customers", Some(body)).await)
        };
        let (one, two) = (customer("mot").await, customer("hai").await);
        let merge = json!({"source_id": one, "source_version": "*"});
        ok(&store, "boss", "POST", &format!("/customers/{two}/merge"), Some(merge)).await;
        drain(&store).await;
        let applied = [::orders::api::AppliedDiscount::new(Some(program.clone()), 10_000, None)];
        let mut uses = ::orders::api::DiscountUse::new(root, autoxide_kernel::currency::Currency::VND, 90_000, &applied);
        uses.customer_id = Some(uuid(&one));
        let tenant = store.default_tenant();
        service(&store).take_uses(&tenant, Uuid::now_v7(), uses).await.unwrap();
        let body = json!({"key": "2", "org_id": root.as_uuid(), "customer_id": two, "phone": "0912345678", "shipping_method": store.pickup,
            "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": pan, "quantity": 1}], "payment_method": "cod"});
        let again = store.seen(&ok(&store, "boss", "POST", "/orders", Some(body)).await).await;
        assert_eq!(minor(&again["amounts"], "discount_minor"), 0);
    })
    .await
    .unwrap();
}
