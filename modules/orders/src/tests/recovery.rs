//! Máy chủ chết giữa chừng: đơn và kho là hai transaction, nên mọi chỗ đứt được phải tự lành: gọi lại cùng khoá, hay job đối soát.

use inventory::api::{Held, HoldRequest, Quantity};

use super::*;
use crate::entity::delivery_status;

/// Sửa thẳng một đơn, như thể máy chủ chết đúng lúc đó.
macro_rules! force {
    ($store:expr, $order:expr, $($column:ident = $value:expr),+ $(,)?) => {{
        let tenant = $store.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let update = write.update::<Order>().filter(Order::ID.eq(uuid(&id($order))));
        let update = update$(.set(Order::$column, $value))+;
        assert_eq!(update.exec().await.unwrap(), 1);
        write.commit().await.unwrap();
    }};
}

async fn row(store: &Store, id: Uuid) -> Option<Order> {
    let tenant = store.default_tenant();
    tenant.db().read_latest().find::<Order>().filter(Order::ID.eq(id)).one().await.unwrap()
}

/// Đứt sau khi giữ hàng, trước khi thành đơn: gọi lại cùng khoá thì thành đơn với đúng lần giữ đó.
#[tokio::test]
async fn dut_giua_luc_dat() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 5).await;
        let cart = store.guest_cart(&[(&pan, 2)]).await;
        let mut body = store.order("k", 246_000);
        body["cart_key"] = json!(cart);
        let placed = ok(&store, "", "POST", "/orders/checkout", Some(body.clone())).await;
        let order = placed["order"].clone();
        // Lùi về đúng lúc vừa giữ hàng xong: chưa có số, hàng còn trong giỏ, chưa ai thấy.
        for hold_done in [true, false] {
            force!(
                store,
                &order,
                STATUS = status::PLACING.to_owned(),
                STOCK = stock::TO_HOLD.to_owned(),
                NUMBER = None,
                PLACED_AT = None,
            );
            // Chưa thành đơn thì hàng còn nguyên trong giỏ.
            let line = json!({"cart_key": cart, "variant_id": pan, "quantity": 2});
            ok(&store, "", "POST", "/orders/cart/lines", Some(line)).await;
            if !hold_done {
                let inventory = store.api::<dyn Inventory>().unwrap();
                let tenant = store.default_tenant();
                // Lần giữ cũng chưa chạy: xoá dấu của nó bằng cách sang lần giữ thứ hai.
                force!(store, &order, HOLD_ATTEMPT = 2);
                let key = format!("{}:1", id(&order));
                inventory
                    .release(&tenant, Actor::system(), HoldKey::new("orders", &key))
                    .await
                    .unwrap();
            }
            let uri = format!("/orders/{}", id(&order));
            refused(&store, "boss", "GET", &uri, None, (404, "orders.order_not_found")).await;
            let (_, list) = call(&store, "boss", "GET", "/orders", None).await;
            assert_eq!(list["data"], json!([]));
            let again = ok(&store, "", "POST", "/orders/checkout", Some(body.clone())).await;
            assert_eq!(
                (&again["order"]["id"], &again["access_key"]),
                (&order["id"], &placed["access_key"])
            );
            assert_eq!(store.stock_of(&pan).await, (5, 2, 3));
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Đứt lúc đang đặt mà không ai gọi lại: job bỏ lần đặt, nhả hàng; không đơn nào mọc lên sau lưng người mua.
#[tokio::test]
async fn khong_ai_goi_lai_thi_bo() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 5).await;
        let (order, _) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        force!(
            store,
            &order,
            STATUS = status::PLACING.to_owned(),
            STOCK = stock::TO_HOLD.to_owned(),
            NUMBER = None,
            PLACED_AT = None,
        );
        store.clock().advance(Duration::from_mins(5));
        drain(&store).await;
        assert!(row(&store, uuid(&id(&order))).await.is_some(), "còn trong giờ gọi lại");
        pass(&store, Duration::from_mins(20)).await;
        assert!(row(&store, uuid(&id(&order))).await.is_none());
        let tenant = store.default_tenant();
        let read = tenant.db().read_latest();
        assert_eq!(read.find::<Line>().count().await.unwrap(), 0);
        assert_eq!(read.find::<Part>().count().await.unwrap(), 0);
        assert_eq!(store.stock_of(&pan).await, (5, 0, 5));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Mọi ý định với kho ghi rồi mà chưa làm: job làm nốt, đúng một lần.
#[tokio::test]
async fn y_dinh_do_dang_thi_job_lam_not() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 20).await;
        let settle = async || {
            pass(&store, Duration::from_mins(20)).await;
        };
        // Huỷ xong mà chưa nhả.
        let (released, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        force!(
            store,
            &released,
            STATUS = status::CANCELLED.to_owned(),
            EXPIRES_AT = None,
            STOCK = stock::TO_RELEASE.to_owned(),
        );
        assert_eq!(store.stock_of(&pan).await, (20, 1, 19));
        settle().await;
        assert_eq!(store.stock_of(&pan).await, (20, 0, 20));
        // Bấm giao rồi chết, trước hay sau khi kho đã trừ: đơn vẫn thành đã giao, kho trừ một lần.
        for taken in [false, true] {
            let before = store.stock_of(&pan).await.0;
            let (shipped, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
            store.step(&shipped, "confirm").await;
            force!(store, &shipped, STOCK = stock::TO_COMMIT.to_owned());
            if taken {
                let inventory = store.api::<dyn Inventory>().unwrap();
                let key = format!("{}:1", id(&shipped));
                let key = HoldKey::new("orders", &key);
                inventory.commit(&store.default_tenant(), Actor::system(), key).await.unwrap();
            }
            // Trong lúc đó không ai huỷ được.
            let uri = format!("/orders/{}/cancel", id(&shipped));
            let body = Some(json!({"reason": "other"}));
            refused(&store, "boss", "POST", &uri, body, (409, "orders.being_shipped")).await;
            settle().await;
            assert_eq!(store.seen(&shipped).await["status"], "shipped");
            assert_eq!(store.stock_of(&pan).await, (before - 1, 0, before - 1));
        }
        // Hàng quay về mà chưa kịp nhập lại.
        let (back, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.steps(&back, &["confirm", "ship"]).await;
        let before = store.stock_of(&pan).await.0;
        force!(
            store,
            &back,
            STATUS = status::CANCELLED.to_owned(),
            DELIVERY_STATUS = delivery_status::UNDELIVERED.to_owned(),
            STOCK = stock::TO_TAKE_BACK.to_owned(),
        );
        settle().await;
        settle().await;
        assert_eq!(store.stock_of(&pan).await, (before + 1, 0, before + 1));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Kho nhả hàng của một đơn vừa hết giờ giữ: đơn đang gia hạn thì giữ lại bằng khoá mới, không mất hàng nếu còn.
#[tokio::test]
async fn kho_nha_truoc_thi_giu_lai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 3).await;
        let (order, _) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        let inventory = store.api::<dyn Inventory>().unwrap();
        let (tenant, key) = (store.default_tenant(), format!("{}:1", id(&order)));
        inventory.release(&tenant, Actor::system(), HoldKey::new("orders", &key)).await.unwrap();
        store.step(&order, "confirm").await;
        assert_eq!(store.stock_of(&pan).await, (3, 2, 1));
        assert_eq!(store.seen(&order).await["stock"], "held");
        // Mất lần giữ ngay trước lúc giao: giao vẫn được khi còn hàng.
        let key = format!("{}:2", id(&order));
        inventory.release(&tenant, Actor::system(), HoldKey::new("orders", &key)).await.unwrap();
        store.step(&order, "ship").await;
        assert_eq!(store.stock_of(&pan).await, (1, 0, 1));
        // Hết hàng thật: lệnh giao từ chối, đơn về như trước chứ không kẹt ở giữa.
        let (last, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        store.step(&last, "confirm").await;
        let key = format!("{}:1", id(&last));
        inventory.release(&tenant, Actor::system(), HoldKey::new("orders", &key)).await.unwrap();
        let lines = [Quantity { variant_id: uuid(&pan), quantity: 1 }];
        let request = HoldRequest::new(HoldKey::new("kho", "1"), root(&store), &lines);
        let held = inventory.hold(&tenant, Actor::system(), request).await.unwrap();
        assert!(matches!(held, Held::Held(_)));
        let uri = format!("/orders/{}/ship", id(&last));
        let expected = (409, "orders.not_enough_stock");
        refused(&store, "boss", "POST", &uri, Some(json!({})), expected).await;
        let seen = store.seen(&last).await;
        assert_eq!((&seen["status"], &seen["stock"]), (&json!("confirmed"), &json!("short")));
        store.step(&last, "cancel").await;
        inventory.release(&tenant, Actor::system(), HoldKey::new("kho", "1")).await.unwrap();
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Kho nào cũng giữ có hạn, để hàng không kẹt mãi khi một lệnh nhả bị lỡ; đơn đã nhận mà để lâu thì được gia hạn, không mất hàng.
#[tokio::test]
async fn don_da_nhan_giu_duoc_hang_lau_dai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 5).await;
        let (order, _) = store.guest_buys(&[(&pan, 2)], json!({})).await;
        store.step(&order, "confirm").await;
        let key = format!("{}:1", id(&order));
        let tenant = store.default_tenant();
        let inventory = store.api::<dyn Inventory>().unwrap();
        for _ in 0..12 {
            pass(&store, Duration::from_days(8)).await;
            let hold = inventory.find_hold(&tenant, HoldKey::new("orders", &key));
            let hold = hold.await.unwrap().unwrap();
            assert_eq!(hold.status, HoldStatus::Held);
            assert!(hold.until.unwrap() > Timestamp::now() + Duration::from_days(20), "{hold:?}");
        }
        assert_eq!(store.stock_of(&pan).await, (5, 2, 3));
        audit(&store).await;
        store.steps(&order, &["ship", "deliver"]).await;
        audit(&store).await;
    })
    .await
    .unwrap();
}
