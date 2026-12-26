//! Nhóm (mỗi khách một, quyết bảng giá), nhãn (nhiều), đưa vào / ra hàng loạt.

use super::*;
use crate::labels::LABELS_MAX;

async fn group(app: &TestApp, name: &str, price_list: Option<Uuid>) -> Value {
    ok(app, "POST", "/groups", "boss", Some(json!({"name": name, "price_list_id": price_list})))
        .await
}

#[tokio::test]
async fn nhom_quyet_bang_gia() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let list = Uuid::now_v7();
        let si = group(&app, "Sỉ", Some(list)).await;
        let vip = group(&app, "Khách quen", None).await;
        assert_eq!(si["price_list_id"], json!(list));
        assert_eq!(names(&ok(&app, "GET", "/groups", "boss", None).await), ["Khách quen", "Sỉ"]);
        assert_eq!(
            refused(&app, "POST", "/groups", "boss", Some(json!({"name": "SỈ"}))).await.1,
            "customers.group_name_taken"
        );
        let (si, vip) = (text(&si["id"]), text(&vip["id"]));
        let [ada, bob] = [
            customer(&app, "boss", json!({"name": "Ada"})).await,
            customer(&app, "boss", json!({"name": "Bob"})).await,
        ];
        let before = ok(&app, "GET", &format!("/{ada}"), "boss", None).await["version"].clone();
        let members = format!("/groups/{si}/members");
        let done = ok(&app, "POST", &members, "boss", Some(json!({"add": [ada, bob]}))).await;
        assert_eq!(done, json!({"added": 2, "removed": 0}));
        let again =
            ok(&app, "POST", &members, "boss", Some(json!({"add": [ada], "remove": []}))).await;
        assert_eq!(again, json!({"added": 0, "removed": 0}));
        let seen = ok(&app, "GET", &format!("/{ada}"), "boss", None).await;
        assert_eq!(seen["group_id"], json!(si));
        assert_ne!(seen["version"], before);
        // Vào nhóm khác là rời nhóm cũ; gỡ khỏi nhóm không ở thì không đổi gì.
        ok(&app, "POST", &format!("/groups/{vip}/members"), "boss", Some(json!({"add": [ada]})))
            .await;
        let none = ok(&app, "POST", &members, "boss", Some(json!({"remove": [ada]}))).await;
        assert_eq!(none, json!({"added": 0, "removed": 0}));
        assert_eq!(
            names(&ok(&app, "GET", &format!("?group_id={vip}"), "boss", None).await),
            ["Ada"]
        );

        let used = refused(&app, "DELETE", &format!("/groups/{si}"), "boss", None).await;
        assert_eq!((used.0, used.1.as_str()), (409, "customers.group_in_use"));
        ok(&app, "POST", &members, "boss", Some(json!({"remove": [bob]}))).await;
        let cleared = ok(
            &app,
            "PATCH",
            &format!("/groups/{si}"),
            "boss",
            Some(json!({"remove_price_list": true})),
        )
        .await;
        assert_eq!(cleared["price_list_id"], Value::Null);
        let both = json!({"remove_price_list": true, "price_list_id": list});
        assert_eq!(
            refused(&app, "PATCH", &format!("/groups/{si}"), "boss", Some(both)).await.2,
            ["remove_price_list:exclusive"]
        );
        assert_eq!(
            call(&app, "DELETE", &format!("/groups/{si}"), "boss", None).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            refused(&app, "POST", &members, "boss", Some(json!({}))).await.1,
            "customers.group_not_found"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn mot_id_sai_thi_khong_doi_ai() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let ada = customer(&app, "boss", json!({"name": "Ada"})).await;
        let nobody = Uuid::now_v7();
        for kind in ["groups", "labels"] {
            let id = text(&ok(&app, "POST", &format!("/{kind}"), "boss", Some(json!({"name": "A"}))).await["id"]);
            let uri = format!("/{kind}/{id}/members");
            let wrong = json!({"add": [ada, nobody], "remove": [nobody]});
            assert_eq!(refused(&app, "POST", &uri, "boss", Some(wrong)).await.2, ["remove:exclusive"]);
            let wrong = json!({"add": [ada, nobody]});
            assert_eq!(refused(&app, "POST", &uri, "boss", Some(wrong)).await.2, ["add[1]:not_found"]);
            let many: Vec<Uuid> = (0..501).map(|_| Uuid::now_v7()).collect();
            assert_eq!(refused(&app, "POST", &uri, "boss", Some(json!({ "remove": many }))).await.2, ["remove:length"]);
        }
        let seen = ok(&app, "GET", &format!("/{ada}"), "boss", None).await;
        assert_eq!((&seen["group_id"], &seen["label_ids"]), (&Value::Null, &json!([])));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_gan_nhieu_go_va_xoa() {
    TestDatabase::run(async |test| {
        let app = shop(test).await;
        let [ada, bob] = [
            customer(&app, "boss", json!({"name": "Ada"})).await,
            customer(&app, "boss", json!({"name": "Bob"})).await,
        ];
        let mut ids = Vec::new();
        for name in ["VIP", "Sỉ"] {
            let id = text(
                &ok(&app, "POST", "/labels", "boss", Some(json!({ "name": name }))).await["id"],
            );
            // Nêu một người hai lần cũng chỉ gắn một lần.
            let done = ok(
                &app,
                "POST",
                &format!("/labels/{id}/members"),
                "boss",
                Some(json!({"add": [ada, bob, ada]})),
            )
            .await;
            assert_eq!(done, json!({"added": 2, "removed": 0}));
            ids.push(id);
        }
        assert_eq!(
            refused(&app, "POST", "/labels", "boss", Some(json!({"name": "vip"}))).await.1,
            "customers.label_name_taken"
        );
        let seen = ok(&app, "GET", &format!("/{ada}"), "boss", None).await;
        assert_eq!(seen["label_ids"], json!(ids));
        assert_eq!(
            names(&ok(&app, "GET", &format!("?label_id={}", ids[0]), "boss", None).await),
            ["Bob", "Ada"]
        );
        ok(
            &app,
            "POST",
            &format!("/labels/{}/members", ids[0]),
            "boss",
            Some(json!({"remove": [bob]})),
        )
        .await;
        assert_eq!(
            names(&ok(&app, "GET", &format!("?label_id={}", ids[0]), "boss", None).await),
            ["Ada"]
        );
        ok(&app, "PATCH", &format!("/labels/{}", ids[1]), "boss", Some(json!({"name": "Mua sỉ"})))
            .await;
        assert_eq!(names(&ok(&app, "GET", "/labels", "boss", None).await), ["Mua sỉ", "VIP"]);
        assert_eq!(
            call(&app, "DELETE", &format!("/labels/{}", ids[1]), "boss", None).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            ok(&app, "GET", &format!("/{ada}"), "boss", None).await["label_ids"],
            json!([ids[0]])
        );

        let write = app.default_tenant().db().begin_write().await.unwrap();
        let first = crate::entity::CustomerLabel {
            tenant_id: autoxide_kernel::db::TenantKey::new(app.default_tenant().id()),
            customer_id: uuid(&bob),
            label_id: Uuid::nil(),
        };
        let full = (0..LABELS_MAX)
            .map(|_| crate::entity::CustomerLabel { label_id: Uuid::now_v7(), ..first.clone() });
        write.insert_many(full).exec().await.unwrap();
        write.commit().await.unwrap();
        let full = refused(
            &app,
            "POST",
            &format!("/labels/{}/members", ids[0]),
            "boss",
            Some(json!({"add": [bob]})),
        )
        .await;
        assert_eq!((full.0, full.1.as_str()), (409, "customers.too_many_labels"));
    })
    .await
    .unwrap();
}
