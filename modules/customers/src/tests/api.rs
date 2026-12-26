//! Trait cho module khác (`orders` sau này): tra theo ID, ID đã gộp, tài khoản; nhóm kèm bảng giá; địa chỉ.

use super::*;
use crate::api::{AddressChoice, Customers};

#[tokio::test]
async fn module_khac_tra_khach() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .user("boss", 1, &ALL)
            .user("lan", 0x1a, &[])
            .tenant("other")
            .build()
            .await
            .unwrap();
        let (api, tenant) = (app.api::<dyn Customers>().unwrap(), app.default_tenant());
        let lan = text(
            &ok(&app, "PATCH", "/me", "lan", Some(json!({"name": "Lan", "phone": "0912345678"})))
                .await["id"],
        );
        let guest = customer(&app, "boss", json!({"name": "Khách"})).await;
        let list = Uuid::now_v7();
        let group = text(
            &ok(
                &app,
                "POST",
                "/groups",
                "boss",
                Some(json!({"name": "Sỉ", "price_list_id": list})),
            )
            .await["id"],
        );
        ok(&app, "POST", &format!("/groups/{group}/members"), "boss", Some(json!({"add": [lan]})))
            .await;
        ok(&app, "PATCH", &format!("/{guest}"), "boss", Some(json!({"status": "blocked"}))).await;
        let home = text(&ok(&app, "POST", "/me/addresses", "lan", Some(address("1"))).await["id"]);
        let work = text(&ok(&app, "POST", "/me/addresses", "lan", Some(address("2"))).await["id"]);
        let (lan, guest) = (uuid(&lan), uuid(&guest));

        let found = api.customers(&tenant, &[lan, guest, Uuid::now_v7()]).await.unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[&lan].group.as_ref().unwrap().price_list_id, Some(list));
        assert_eq!((found[&lan].blocked, found[&guest].blocked), (false, true));
        assert!(found[&guest].group.is_none() && found[&guest].user_id.is_none());
        let by_account = api.by_account(&tenant, Uuid::from_u128(0x1a)).await.unwrap();
        assert_eq!(by_account.as_ref(), Some(&found[&lan]));
        assert!(api.by_account(&tenant, Uuid::from_u128(9)).await.unwrap().is_none());

        let line = async |customer: Uuid, which: AddressChoice| {
            api.address(&tenant, customer, which).await.unwrap().map(|address| address.line)
        };
        assert_eq!(line(lan, AddressChoice::DefaultShipping).await.as_deref(), Some("1"));
        assert_eq!(line(lan, AddressChoice::DefaultBilling).await.as_deref(), Some("1"));
        assert_eq!(line(lan, AddressChoice::Id(uuid(&work))).await.as_deref(), Some("2"));
        // Địa chỉ của người khác thì không có, dù biết ID.
        assert_eq!(line(guest, AddressChoice::Id(uuid(&home))).await, None);
        assert_eq!(line(guest, AddressChoice::DefaultShipping).await, None);
        let shown = format!(
            "{:?} {:?}",
            found[&lan],
            api.address(&tenant, lan, AddressChoice::DefaultShipping).await.unwrap()
        );
        assert!(
            // Tìm trọn dãy số: ID ngẫu nhiên trong chuỗi in ra có thể tình cờ chứa "912".
            !shown.contains("Lan") && !shown.contains("912345678") && !shown.contains("Ba Dinh"),
            "{shown}"
        );

        // Khách thuê khác không thấy; quá nhiều ID thì từ chối.
        let other = app.tenant("other").await.unwrap();
        assert!(api.customers(&other, &[lan]).await.unwrap().is_empty());
        assert!(api.address(&other, lan, AddressChoice::DefaultShipping).await.unwrap().is_none());
        assert!(api.customers(&tenant, &vec![lan; 501]).await.is_err());

        // Hồ sơ của Lan gộp vào hồ sơ kia: ID cũ, tài khoản và địa chỉ dẫn tới hồ sơ còn lại.
        let body = json!({"source_id": lan, "source_version": "*", "account_verified": true});
        let merged = app
            .post(&format!("{API}/{guest}/merge"))
            .token("boss")
            .header("if-match", "*")
            .json(body);
        assert_eq!(merged.send().await.unwrap().status_code(), StatusCode::OK);
        let found = api.customers(&tenant, &[lan, guest]).await.unwrap();
        assert_eq!((found[&lan].id, &found[&lan]), (guest, &found[&guest]));
        assert_eq!(line(lan, AddressChoice::Id(uuid(&home))).await.as_deref(), Some("1"));
        assert_eq!(
            api.by_account(&tenant, Uuid::from_u128(0x1a)).await.unwrap().unwrap().id,
            guest
        );
    })
    .await
    .unwrap();
}
