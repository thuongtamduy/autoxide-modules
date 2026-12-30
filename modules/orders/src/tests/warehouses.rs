//! Đơn giữ hàng ở hai kho, và mọi việc dở cùng một lúc: mỗi bước đụng đủ cả hai kho, đúng một lần.

use std::sync::atomic::Ordering;

use autoxide_kernel::currency::Currency;

use super::world::{World, entered, force, row, shared_goods, stock_in, world};
use super::*;
use crate::api::{Orders, PaymentOutcome, PaymentResult};
use crate::entity::delivery_status;

/// Đơn của nút A lấy `quantity` cái `goods`, rồi đi qua `steps`.
async fn makes(world: &World, key: &str, goods: &str, quantity: i64, steps: &[&str]) -> Value {
    let lines = json!({"lines": [{"variant_id": goods, "quantity": quantity}]});
    let body = entered(key, world.tree.a.as_uuid(), goods, lines);
    let order = ok(world, "boss", "POST", "/orders", Some(body)).await;
    for step in steps {
        let uri = format!("/orders/{}/{step}", id(&order));
        ok(world, "boss", "POST", &uri, Some(json!({}))).await;
    }
    order
}

/// (Trong kho, đang giữ) ở kho nhánh và kho tổng.
async fn both(world: &World, central: &str, goods: &str) -> [(i64, i64); 2] {
    let branch = stock_in(world, "boss", &world.house, goods).await;
    let central = stock_in(world, "boss", central, goods).await;
    [(branch.0, branch.1), (central.0, central.1)]
}

/// Đơn 5 cái: 3 ở kho nhánh, 2 ở kho tổng. Giao, quay về, trả hàng, huỷ đều đủ cả hai kho.
#[tokio::test]
async fn hang_giu_o_hai_kho() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let (pan, central) = shared_goods(&world, 3, 4).await;
        let held = [(3, 3), (4, 2)];
        let whole = [(3, 0), (4, 0)];

        let order = makes(&world, "huy", &pan, 5, &["confirm"]).await;
        assert_eq!(both(&world, &central, &pan).await, held);
        let uri = format!("/orders/{}", id(&order));
        let other = Some(json!({"reason": "other"}));
        ok(&world, "boss", "POST", &format!("{uri}/cancel"), other).await;
        assert_eq!(both(&world, &central, &pan).await, whole);

        let order = makes(&world, "quay-ve", &pan, 5, &["confirm", "ship"]).await;
        assert_eq!(both(&world, &central, &pan).await, [(0, 0), (2, 0)]);
        let uri = format!("/orders/{}", id(&order));
        let back = Some(json!({"restock": true}));
        ok(&world, "boss", "POST", &format!("{uri}/undeliver"), back).await;
        assert_eq!(both(&world, &central, &pan).await, whole);
        assert_eq!(row(&world.acme, &order).await.unwrap().stock, "taken_back");

        let order = makes(&world, "tra", &pan, 5, &["confirm", "ship", "deliver"]).await;
        let uri = format!("/orders/{}", id(&order));
        let part = ok(&world, "boss", "GET", &uri, None).await["lines"][0]["parts"][0]["id"].clone();
        let ask = json!({"order_id": order["id"], "key": "1", "reason": "defective", "lines": [{"part_id": part, "quantity": 5}]});
        let one = ok(&world, "boss", "POST", "/orders/returns", Some(ask)).await;
        let uri = format!("/orders/returns/{}/receive", id(&one));
        ok(&world, "boss", "POST", &uri, Some(json!({}))).await;
        assert_eq!(both(&world, &central, &pan).await, whole);
        audit_tenant(&world, &world.acme).await;
    })
    .await
    .unwrap();
}

/// Kho trừ ĐỦ hai kho, máy chủ dừng trước khi đơn ghi. `back`: hàng đã nhập lại một phần rồi mới dừng.
async fn died_after_taking(back: bool, step: &'static str) {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let (pan, central) = shared_goods(&world, 3, 4).await;
        let order = makes(&world, "1", &pan, 5, &["confirm"]).await;
        drain(&world).await;
        let inventory = world.api::<dyn Inventory>().unwrap();
        let key = format!("{}:1", id(&order));
        let key = HoldKey::new("orders", &key);
        inventory.commit(&world.acme, Actor::system(), key).await.unwrap();
        force!(world.acme, &order, STOCK = stock::TO_COMMIT.to_owned());
        if back {
            let three = [inventory::api::Quantity { variant_id: uuid(&pan), quantity: 3 }];
            let request = inventory::api::ReturnRequest::new("undelivered:0", key, &three);
            inventory.take_back(&world.acme, Actor::system(), request).await.unwrap();
        }
        let uri = format!("/orders/{}/{step}", id(&order));
        if step == "cancel" {
            // Đang giao dở: job làm nốt trước.
            let body = Some(json!({"reason": "other"}));
            refused(&world, "boss", "POST", &uri, body, (409, "orders.being_shipped")).await;
        } else {
            ok(&world, "boss", "POST", &uri, Some(json!({}))).await;
        }
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        assert_eq!(row(&world.acme, &order).await.unwrap().status, "shipped");
        let [branch, rest] = both(&world, &central, &pan).await;
        assert_eq!((branch.0 + rest.0, branch.1 + rest.1), (2, 0), "{branch:?} {rest:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dut_sau_khi_tru_roi_huy() {
    died_after_taking(false, "cancel").await;
}

#[tokio::test]
async fn dut_sau_khi_tru_roi_giao() {
    died_after_taking(false, "ship").await;
}

#[tokio::test]
async fn dut_sau_khi_nhap_lai_roi_giao() {
    died_after_taking(true, "ship").await;
}

/// Mọi việc dở cùng một lúc: job đối soát làm nốt từng việc, không việc nào chắn việc nào.
#[tokio::test]
async fn moi_viec_do_cung_luc() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let pan = world.pan.clone();
        let make = async |key: &str, steps: &[&str]| makes(&world, key, &pan, 1, steps).await;
        let to_hold = make("to_hold", &[]).await;
        let to_keep = make("to_keep", &["confirm"]).await;
        let to_release = make("to_release", &[]).await;
        let to_commit = make("to_commit", &["confirm"]).await;
        let to_take = make("to_take", &["confirm", "ship"]).await;
        let placing = make("placing", &[]).await;
        let pending = make("pending", &[]).await;
        // Khoản hoàn đang chờ cổng.
        world.gateway.waits.store(true, Ordering::SeqCst);
        ok(&world, "lan", "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
        let online =
            entered("online", world.tree.a.as_uuid(), &pan, json!({"payment_method": "fakepay"}));
        let online = ok(&world, "boss", "POST", "/orders", Some(online)).await;
        force!(world.acme, &online, USER_ID = Some(Uuid::from_u128(LAN)));
        ok(&world, "lan", "POST", &format!("/orders/me/{}/pay", id(&online)), Some(json!({})))
            .await;
        let (payment, amount) = *world.gateway.started.lock().unwrap().last().unwrap();
        let outcome = PaymentOutcome::Paid { amount_minor: amount, currency: Currency::VND };
        let orders = world.api::<dyn Orders>().unwrap();
        orders
            .payment_result(&world.acme, "fakepay", PaymentResult::new(payment, "TX1", outcome))
            .await
            .unwrap();
        ok(
            &world,
            "boss",
            "POST",
            &format!("/orders/{}/cancel", id(&online)),
            Some(json!({"reason": "other"})),
        )
        .await;
        let body = json!({"key": "1", "amount_minor": amount, "payment_id": payment});
        let refund =
            ok(&world, "boss", "POST", &format!("/orders/{}/refunds", id(&online)), Some(body))
                .await;
        assert_eq!(refund["status"], "pending");
        drain(&world).await;
        audit_tenant(&world, &world.acme).await;

        let now = Timestamp::now();
        force!(world.acme, &to_hold, STOCK = stock::TO_HOLD.to_owned(), STOCK_AT = now);
        force!(world.acme, &to_keep, STOCK = stock::TO_KEEP.to_owned(), STOCK_AT = now);
        force!(
            world.acme,
            &to_release,
            STATUS = status::CANCELLED.to_owned(),
            EXPIRES_AT = None,
            STOCK = stock::TO_RELEASE.to_owned(),
            STOCK_AT = now
        );
        force!(world.acme, &to_commit, STOCK = stock::TO_COMMIT.to_owned(), STOCK_AT = now);
        force!(
            world.acme,
            &to_take,
            STATUS = status::CANCELLED.to_owned(),
            DELIVERY_STATUS = delivery_status::UNDELIVERED.to_owned(),
            STOCK = stock::TO_TAKE_BACK.to_owned(),
            STOCK_AT = now
        );
        force!(
            world.acme,
            &placing,
            STATUS = status::PLACING.to_owned(),
            STOCK = stock::TO_HOLD.to_owned(),
            NUMBER = None,
            PLACED_AT = None,
            STOCK_AT = now,
            CREATED_AT = now
        );
        world.gateway.waits.store(false, Ordering::SeqCst);
        world.gateway.asked.lock().unwrap().clear();
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        for (order, status, stock) in [
            (&to_hold, "pending", "held"),
            (&to_keep, "confirmed", "held"),
            (&to_release, "cancelled", "released"),
            (&to_commit, "shipped", "committed"),
            (&to_take, "cancelled", "taken_back"),
            (&pending, "pending", "held"),
            (&online, "cancelled", "released"),
        ] {
            let now = row(&world.acme, order).await.unwrap();
            assert_eq!((now.status.as_str(), now.stock.as_str()), (status, stock), "{order}");
        }
        // Lần đặt dở không ai gọi lại: bỏ.
        assert!(row(&world.acme, &placing).await.is_none());
        assert_eq!(row(&world.acme, &online).await.unwrap().refunded_minor, 100_000);
        assert_eq!(world.gateway.asked.lock().unwrap().len(), 1);
        audit_tenant(&world, &world.acme).await;
        pass(&world, Duration::from_days(4)).await;
        assert_eq!(row(&world.acme, &pending).await.unwrap().status, "cancelled");
        assert_eq!(row(&world.acme, &to_hold).await.unwrap().status, "cancelled");
        // Ra kho: to_commit. Đã về: to_take. Còn giữ: to_keep.
        assert_eq!(stock_in(&world, "boss", &world.house, &pan).await, (49, 1, 48));
        audit_tenant(&world, &world.acme).await;
    })
    .await
    .unwrap();
}
