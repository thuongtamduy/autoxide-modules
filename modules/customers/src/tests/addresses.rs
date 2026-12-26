//! Sổ địa chỉ: kiểm tỉnh / xã qua module `address`, một mặc định cho mỗi việc, trần số địa chỉ, phiên bản riêng.

use super::*;
use crate::addresses::ADDRESSES_MAX;
use crate::entity::Address;

#[tokio::test]
async fn them_sua_doi_mac_dinh_xoa() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = customer(&app, "boss", json!({"name": "Ada"})).await;
        let before = ok(&app, "GET", &format!("/{ada}"), "boss", None).await["version"].clone();
        let uri = format!("/{ada}/addresses");
        let first = ok(&app, "POST", &uri, "boss", Some(address("1 A"))).await;
        assert_eq!((&first["province_name"], &first["commune_name"]), (&json!("Thanh pho Ha Noi"), &json!("Phuong Ba Dinh")));
        assert_eq!((&first["country"], &first["recipient_phone"]), (&json!("VN"), &json!("+84912000111")));
        assert_eq!((&first["default_shipping"], &first["default_billing"]), (&json!(true), &json!(true)));
        let second = ok(&app, "POST", &uri, "boss", Some(address("2 B"))).await;
        assert_eq!((&second["default_shipping"], &second["default_billing"]), (&json!(false), &json!(false)));

        // Địa chỉ kia nhận cờ thì địa chỉ này mất cờ và đổi phiên bản.
        let of = |row: &Value| format!("{uri}/{}", text(&row["id"]));
        let taken = ok(&app, "PATCH", &of(&second), "boss", Some(json!({"default_shipping": true}))).await;
        assert_eq!((&taken["default_shipping"], &taken["default_billing"]), (&json!(true), &json!(false)));
        let lost = ok(&app, "GET", &of(&first), "boss", None).await;
        assert_eq!((&lost["default_shipping"], &lost["default_billing"]), (&json!(false), &json!(true)));
        assert_ne!(lost["version"], first["version"]);
        let old = text(&first["version"]);
        let late = call_at(&app, "PATCH", &of(&first), "boss", Some(json!({"recipient_name": "X"})), Some(&old)).await;
        assert_eq!(late.0, StatusCode::PRECONDITION_FAILED);

        // Đổi nơi giao là đổi cả khối.
        let half = refused(&app, "PATCH", &of(&second), "boss", Some(json!({"commune_code": "26734"}))).await;
        assert_eq!(half.2, ["province_code:required", "line:required"]);
        let moved = json!({"province_code": "79", "commune_code": "26734", "line": "9 C", "recipient_phone": ""});
        let moved = ok(&app, "PATCH", &of(&second), "boss", Some(moved)).await;
        assert_eq!((&moved["commune_name"], &moved["recipient_phone"]), (&json!("Phuong Sai Gon"), &Value::Null));

        let (status, _) = call(&app, "DELETE", &of(&second), "boss", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let left = ok(&app, "GET", &uri, "boss", None).await;
        assert_eq!(left.as_array().unwrap().len(), 1);
        assert_eq!(left[0]["default_shipping"], json!(false), "no default is chosen for the customer");
        assert_eq!(ok(&app, "GET", &format!("/{ada}"), "boss", None).await["version"], before);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dia_chi_sai() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = customer(&app, "boss", json!({"name": "Ada"})).await;
        let bob = customer(&app, "boss", json!({"name": "Bob"})).await;
        let uri = format!("/{ada}/addresses");
        let mut wrong = address("1 A");
        wrong["commune_code"] = json!("26734");
        assert_eq!(
            refused(&app, "POST", &uri, "boss", Some(wrong)).await.2,
            ["commune_code:address.commune_not_in_province"]
        );
        let mut old = address("  ");
        old["commune_code"] = json!("00001");
        old["recipient_phone"] = json!("123");
        let expected =
            ["recipient_phone:phone", "line:length", "commune_code:address.unit_expired"];
        assert_eq!(refused(&app, "POST", &uri, "boss", Some(old)).await.2, expected);
        // Địa chỉ của khách này không mở được qua khách kia.
        let made = text(&ok(&app, "POST", &uri, "boss", Some(address("1 A"))).await["id"]);
        for method in ["GET", "DELETE"] {
            let other =
                refused(&app, method, &format!("/{bob}/addresses/{made}"), "boss", None).await;
            assert_eq!(other.1, "customers.address_not_found");
        }
        // Địa chỉ cũ ở xã đã hết hiệu lực vẫn sửa được phần khác.
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write
            .update::<Address>()
            .set(Address::COMMUNE_CODE, "00001".to_owned())
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        ok(
            &app,
            "PATCH",
            &format!("{uri}/{made}"),
            "boss",
            Some(json!({"recipient_name": "Bà Ada"})),
        )
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn toi_da_nam_muoi_dia_chi() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        ok(&app, "POST", "/me/addresses", "lan", Some(address("0"))).await;
        let first = rows::<Address>(&app).await.remove(0);
        let more = (1..ADDRESSES_MAX).map(|_| Address {
            id: Uuid::now_v7(),
            default_shipping: false,
            default_billing: false,
            ..first.clone()
        });
        let write = app.default_tenant().db().begin_write().await.unwrap();
        write.insert_many(more).exec().await.unwrap();
        write.commit().await.unwrap();
        let full = refused(&app, "POST", "/me/addresses", "lan", Some(address("x"))).await;
        assert_eq!((full.0, full.1.as_str()), (409, "customers.too_many_addresses"));
    })
    .await
    .unwrap();
}
