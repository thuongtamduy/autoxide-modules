//! Cách bán theo nút: nút gần nhất thắng, sửa có phiên bản, và website của một nút bán theo cài đặt của nút đó.

use super::*;

#[tokio::test]
async fn nut_gan_nhat_thang() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).build().await.unwrap();
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        let uri = |org: OrgId| format!("/orders/settings/{}", org.as_uuid());
        let read = async |org: OrgId| ok(&app, "boss", "GET", &uri(org), None).await;
        let fresh = read(tree.a1).await;
        assert_eq!(
            fresh["effective"],
            json!({"tax_method": "per_rate", "cod": true, "bank_transfer": false, "bank_instructions": null, "payment_hours": 24,
                "answer_hours": 72, "return_days": 0, "shipping_tax_category": "vat.standard_reducible"})
        );
        ok(&app, "boss", "PUT", &uri(tree.root), Some(json!({"bank_instructions": "GOC", "payment_hours": 12, "return_days": 7}))).await;
        ok(&app, "boss", "PUT", &uri(tree.a), Some(json!({"payment_hours": 48, "tax_method": "per_line"}))).await;
        let below = read(tree.a1).await["effective"].clone();
        assert_eq!((&below["payment_hours"], &below["return_days"]), (&json!(48), &json!(7)));
        assert_eq!((&below["tax_method"], &below["bank_transfer"]), (&json!("per_line"), &json!(true)));
        assert_eq!(read(tree.b).await["effective"]["payment_hours"], json!(12));
        // Thay trọn: thứ không gửi thì theo nút trên.
        ok(&app, "boss", "PUT", &uri(tree.a), Some(json!({"cod": false}))).await;
        let after = read(tree.a1).await["effective"].clone();
        assert_eq!((&after["cod"], &after["payment_hours"]), (&json!(false), &json!(12)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn phien_ban_va_gia_tri_sai() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).build().await.unwrap();
        let uri = format!("/orders/settings/{}", root(&app).as_uuid());
        let first = ok(&app, "boss", "GET", &uri, None).await;
        let version = text(&first["version"]);
        let put = async |version: &str| {
            call_at(&app, "boss", "PUT", &uri, version, Some(json!({"cod": true}))).await.0.as_u16()
        };
        // Chưa đặt gì cũng có phiên bản: hai người cùng đặt lần đầu thì người sau biết.
        assert_eq!((put(&version).await, put(&version).await), (200, 412));
        for (body, field) in [
            (json!({"tax_method": "x"}), "tax_method:choice"),
            (json!({"payment_hours": 0}), "payment_hours:range"),
            (json!({"answer_hours": 721}), "answer_hours:range"),
            (json!({"return_days": -1}), "return_days:range"),
            (json!({"shipping_tax_category": "vat.khong-co"}), "shipping_tax_category:unknown"),
        ] {
            let answer =
                refused(&app, "boss", "PUT", &uri, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [field]);
        }
    })
    .await
    .unwrap();
}

/// Website của nhánh A bán hàng, thu tiền, giao hàng theo nhánh A; đơn thuộc nhánh A; giỏ của mỗi website riêng.
#[tokio::test]
async fn website_cua_mot_nut() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).build().await.unwrap();
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}});
        let body = Some(json!({"value": sites.to_string()}));
        let (status, answer) = call(&app, "boss", "PUT", "/kernel/settings/content.sites", body).await;
        assert!(status.is_success(), "{answer}");
        let own = goods_at(&app, "CUA-A", 100_000, None, Some(tree.a), "service").await;
        let other = goods_at(&app, "CUA-B", 100_000, None, Some(tree.b), "service").await;
        let at_a = "/orders/cart/lines?site=a";
        let expected = (404, "orders.variant_not_found");
        let wrong = json!({"variant_id": other, "quantity": 1});
        refused(&app, "", "POST", at_a, Some(wrong), expected).await;
        let cart = ok(&app, "", "POST", at_a, Some(json!({"variant_id": own, "quantity": 1}))).await;
        let key = text(&cart["cart_key"]);
        // Khoá giỏ của website này không mở gì ở website kia.
        let there = ok(&app, "", "POST", "/orders/cart/view?site=b", Some(json!({"cart_key": key}))).await;
        assert_eq!(there["lines"], json!([]));
        ok(&app, "boss", "PUT", &format!("/orders/settings/{}", tree.b.as_uuid()), Some(json!({"cod": false}))).await;
        let body = json!({"cart_key": key, "checkout_key": "k", "expected_total_minor": 100_000, "name": "Ada Example", "phone": "0912345678", "payment_method": "cod"});
        let placed = ok(&app, "", "POST", "/orders/checkout?site=a", Some(body)).await;
        let uri = format!("/orders/{}", id(&placed["order"]));
        let seen = ok(&app, "boss", "GET", &uri, None).await;
        assert_eq!((&seen["org_id"], &seen["stock"]), (&json!(tree.a.as_uuid()), &json!("none")));
        let quote = ok(&app, "", "POST", "/orders/checkout/quote?site=b", Some(json!({}))).await;
        assert_eq!(quote["payment_methods"], json!([]));
        let expected = (404, "orders.site_not_found");
        refused(&app, "", "POST", "/orders/cart/view?site=la", Some(json!({})), expected).await;
        audit_tenant(&app, &app.default_tenant()).await;
    })
    .await
    .unwrap();
}
