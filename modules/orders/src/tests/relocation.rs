//! Tách một nhánh thành khách riêng rồi gộp về, THẬT: đơn đi cùng dòng, tiền, lịch sử, trả hàng; số đơn không đụng nhau; đơn đang chờ vẫn tự hết hạn ở khách mới.

use autoxide_kernel::access::Principal;
use autoxide_testkit::relocation_violations;

use super::*;

#[tokio::test]
async fn don_di_theo_nhanh() {
    TestDatabase::run(async |test| {
        let boss = || {
            Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
        };
        let app = builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .publish_users()
            .build()
            .await
            .unwrap();
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let house = json!({"code": "A", "name": "Kho A", "org_id": tree.a.as_uuid()});
        let house = id(&ok(&app, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        let pan = goods_at(&app, "CHAO", 100_000, None, Some(tree.a), "physical").await;
        let shared = goods_at(&app, "DV", 100_000, None, None, "service").await;
        let body = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": pan, "quantity": 10}]});
        ok(&app, "boss", "POST", "/inventory/movements", Some(body)).await;
        let enter = async |who: &str, key: &str, org: Uuid, goods: &str| {
            let body = json!({"key": key, "org_id": org, "name": "Ada Example", "phone": "0912345678", "shipping_fee_minor": 0,
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": goods, "quantity": 2}], "payment_method": "cod"});
            ok(&app, who, "POST", "/orders", Some(body)).await
        };
        let (a, b) = (tree.a.as_uuid(), tree.b.as_uuid());
        let sold = enter("boss", "1", a, &pan).await;
        let waiting = enter("boss", "2", a, &pan).await;
        let stays = enter("boss", "3", b, &shared).await;
        let uri = format!("/orders/{}", id(&sold));
        for step in ["confirm", "ship", "deliver"] {
            ok(&app, "boss", "POST", &format!("{uri}/{step}"), Some(json!({}))).await;
        }
        let pay = json!({"key": "1", "method": "cod", "amount_minor": 200_000});
        ok(&app, "boss", "POST", &format!("{uri}/payments"), Some(pay)).await;
        let part = ok(&app, "boss", "GET", &uri, None).await["lines"][0]["parts"][0]["id"].clone();
        let back = json!({"order_id": sold["id"], "key": "1", "reason": "defective", "lines": [{"part_id": part, "quantity": 1}]});
        let back = ok(&app, "boss", "POST", "/orders/returns", Some(back)).await;
        let before = ok(&app, "boss", "GET", &uri, None).await;
        audit_tenant(&app, &acme).await;

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        drain(&app).await;
        assert_eq!((audit_tenant(&app, &acme).await, audit_tenant(&app, &north).await), (1, 2));
        refused(&app, "boss", "GET", &uri, None, (404, "orders.order_not_found")).await;
        let after = ok(&app, "north", "GET", &uri, None).await;
        assert_eq!((&after["lines"], &after["payments"]), (&before["lines"], &before["payments"]));
        assert_eq!((&after["returns"], &after["amounts"]), (&before["returns"], &before["amounts"]));
        // Cả hai bên đều đặt tiếp được; số mới không trùng số cũ ở từng bên.
        let new = enter("north", "4", a, &pan).await;
        let other = enter("boss", "5", b, &shared).await;
        assert_eq!((&new["number"], &other["number"]), (&json!("DH261220-0004"), &json!("DH261220-0004")));
        // Nhận lại hàng ở khách mới: kho của nhánh đã đi cùng.
        let receive = format!("/orders/returns/{}/receive", id(&back));
        ok(&app, "north", "POST", &receive, Some(json!({}))).await;
        let stock = format!("/inventory/warehouses/{house}/stock/{pan}");
        let row = ok(&app, "north", "GET", &stock, None).await;
        assert_eq!((minor(&row, "on_hand"), minor(&row, "reserved")), (9, 4));

        modules_common::people_check::parted(&crate::people::People, (&acme, &north), boss().user_id()).await.unwrap();

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        drain(&app).await;
        assert_eq!(audit_tenant(&app, &acme).await, 5);
        // Hai đơn cùng số sau khi gộp: tìm theo số ra cả hai, không mất đơn nào.
        let (_, page) = call(&app, "boss", "GET", "/orders?number=DH261220-0004", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 2);
        // Đơn chưa ai trả lời vẫn tự hết hạn ở khách nhận, dù job của khách cũ không sang cùng.
        app.clock().advance(Duration::from_hours(73));
        drain(&app).await;
        for order in [&waiting, &new, &stays, &other] {
            let seen = ok(&app, "boss", "GET", &format!("/orders/{}", id(order)), None).await;
            assert_eq!(seen["status"], "cancelled");
        }
        let row = ok(&app, "boss", "GET", &stock, None).await;
        assert_eq!((minor(&row, "on_hand"), minor(&row, "reserved")), (9, 0));
        audit_tenant(&app, &acme).await;
        modules_common::people_check::joined(&crate::people::People, &acme, boss().user_id()).await.unwrap();
    })
    .await
    .unwrap();
}
