//! Lập cách giao, vùng, bảng phí, nơi gửi: đầu vào sai, phiên bản, quyền.

use super::*;

#[tokio::test]
async fn dau_vao_sai() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let org = root(&store).as_uuid();
        let services = "/shipping/services";
        for (service, expected) in [
            (json!({"kind": "drone", "name": "x"}), vec!["kind:choice"]),
            (json!({"kind": "own", "name": " "}), vec!["name:length"]),
            (json!({"kind": "own", "name": "x", "carrier": "fake", "live_fee": true}), vec!["carrier:only_carrier", "live_fee:only_carrier"]),
            (json!({"kind": "carrier", "name": "x", "carrier": "ghost"}), vec!["carrier:unknown"]),
            (json!({"kind": "carrier", "name": "x"}), vec!["carrier:unknown"]),
            (json!({"kind": "own", "name": "x", "inspection": "forbidden"}), vec!["inspection:choice"]),
            (json!({"kind": "own", "name": "x", "max_weight_grams": 0, "position": 10_001}), vec!["max_weight_grams:range", "position:range"]),
        ] {
            let body = json!({"org_id": org, "service": service});
            let answer = refused(&store, "boss", "POST", services, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), expected, "{service}");
        }
        for (areas, expected) in [
            (json!([]), "areas:length"),
            (json!([{"province_code": "99"}]), "areas:unknown"),
            (json!([{"province_code": "01", "commune_code": "26734"}]), "areas:unknown"),
        ] {
            let body = json!({"org_id": org, "zone": {"name": "x", "areas": areas}});
            let answer = refused(&store, "boss", "POST", "/shipping/zones", Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected]);
        }
        let uri = format!("{services}/{}/tariffs", store.own);
        for (rates, expected) in [
            (json!([]), vec!["rates:length"]),
            (json!([{"fee_minor": -1}]), vec!["rates.0.fee_minor:range"]),
            (json!([{"fee_minor": 1, "step_fee_minor": 5}]), vec!["rates.0.step_grams:required"]),
            (json!([{"fee_minor": 1, "min_days": 3, "max_days": 2}]), vec!["rates.0.max_days:days"]),
            (json!([{"fee_minor": 1, "min_days": 3}]), vec!["rates.0.max_days:days"]),
            (json!([{"fee_minor": 1}, {"fee_minor": 2}]), vec!["rates.1.zone_id:duplicate"]),
            (json!([{"fee_minor": 1}]), vec!["rates.0.max_days:required"]),
            (json!([{"fee_minor": 1, "min_days": 1, "max_days": 2, "zone_id": Uuid::now_v7()}]), vec!["rates.0.zone_id:not_found"]),
        ] {
            let body = Some(json!({"rates": rates}));
            let answer = refused(&store, "boss", "POST", &uri, body, (422, "validation_failed")).await;
            assert_eq!(problems(&answer), expected, "{rates}");
        }
        // Nhận tại cửa hàng thì không có địa chỉ để chia vùng.
        let zone = json!({"org_id": org, "zone": {"name": "HN", "areas": [{"province_code": "01"}]}});
        let zone = id(&ok(&store, "boss", "POST", "/shipping/zones", Some(zone)).await);
        let body = json!({"rates": [{"fee_minor": 1, "zone_id": zone}]});
        let uri = format!("{services}/{}/tariffs", store.pickup);
        let answer = refused(&store, "boss", "POST", &uri, Some(body), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["rates:pickup"]);
        let sender = json!({"sender": {"name": "", "phone": "abc", "province_code": "01", "commune_code": "26734", "line": "1"}});
        let uri = format!("/shipping/senders/{org}");
        let answer = refused(&store, "boss", "PUT", &uri, Some(sender), (422, "validation_failed")).await;
        assert!(problems(&answer).len() >= 2, "{answer}");
        // Câu hỏi thử phí cũng kiểm đầu vào.
        let body = json!({"goods": [{"variant_id": Uuid::now_v7(), "quantity": 0}], "goods_minor": -1});
        let answer = refused(&store, "reader", "POST", "/shipping/quote", Some(body), (422, "validation_failed")).await;
        assert_eq!(problems(&answer).len(), 2, "{answer}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sua_theo_phien_ban() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let uri = format!("/shipping/services/{}", store.own);
        let seen = ok(&store, "boss", "GET", &uri, None).await;
        let version = text(&seen["version"]);
        let body = |name: &str| Some(json!({"service": {"kind": "own", "name": name, "inspection": "try", "position": 5}}));
        store.app.clock().advance(Duration::from_secs(1));
        let (status, after) = call_at(&store, "boss", "PUT", &uri, &version, body("Mới")).await;
        assert!(status.is_success(), "{after}");
        assert_eq!((&after["data"]["name"], &after["data"]["inspection"]), (&json!("Mới"), &json!("try")));
        let (status, answer) = call_at(&store, "boss", "PUT", &uri, &version, body("Cũ")).await;
        assert_eq!((status.as_u16(), answer["code"].as_str()), (412, Some("precondition_failed")));
        let (status, _) = call_at(&store, "boss", "DELETE", &uri, &version, None).await;
        assert_eq!(status.as_u16(), 412);
        // Loại của cách giao không đổi được: kiện và bảng phí dựa vào nó.
        let kind = json!({"service": {"kind": "pickup", "name": "x"}});
        let answer = refused(&store, "boss", "PUT", &uri, Some(kind), (422, "validation_failed")).await;
        assert!(problems(&answer)[0].starts_with("kind:"), "{answer}");
        ok(&store, "boss", "DELETE", &uri, None).await;
        refused(&store, "boss", "GET", &uri, None, (404, "shipping.service_not_found")).await;
        let request = store.put(&uri.replace("/shipping", "/api/v1/shipping")).token("boss");
        assert_eq!(request.json(body("x").unwrap()).send().await.unwrap().status_code().as_u16(), 428);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn noi_gui_theo_nut() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let tree = Tree::plant(&store.default_tenant()).await;
        let uri = format!("/shipping/senders/{}", tree.a.as_uuid());
        let seen = ok(&store, "reader", "GET", &uri, None).await;
        assert_eq!((&seen["own"], &seen["effective"]["line"]), (&Value::Null, &json!("1 Kho")));
        let own = json!({"sender": {"name": "Kho A", "phone": "0900000002", "province_code": "79", "commune_code": "26734", "line": "2 A"}});
        let set = ok(&store, "boss", "PUT", &uri, Some(own)).await;
        assert_eq!((&set["own"]["line"], &set["effective"]["province_name"]), (&json!("2 A"), &json!("Thanh pho Ho Chi Minh")));
        let below = format!("/shipping/senders/{}", tree.a1.as_uuid());
        assert_eq!(ok(&store, "reader", "GET", &below, None).await["effective"]["line"], "2 A");
        ok(&store, "boss", "PUT", &uri, Some(json!({"sender": null}))).await;
        assert_eq!(ok(&store, "reader", "GET", &below, None).await["effective"]["line"], "1 Kho");
    })
    .await
    .unwrap();
}

/// Ai làm được gì: mỗi lệnh đúng một quyền.
#[tokio::test]
async fn quyen() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (_, parcel) = store.packed(&store.own, &pan).await;
        let (own, parcel) = (&store.own, id(&parcel));
        let org = root(&store).as_uuid();
        let cash = id(&store.cash_of(&json!({"id": parcel})).await);
        let read = [
            "/shipping/services".to_owned(),
            format!("/shipping/services/{own}"),
            format!("/shipping/services/{own}/tariffs"),
            "/shipping/zones".to_owned(),
            format!("/shipping/senders/{org}"),
            "/shipping/parcels".to_owned(),
            format!("/shipping/parcels/{parcel}"),
            format!("/shipping/parcels/{parcel}/history"),
            "/shipping/collections".to_owned(),
            format!("/shipping/collections/{cash}"),
            "/shipping/updates".to_owned(),
            "/shipping/stats".to_owned(),
        ];
        for uri in &read {
            let (status, answer) = call(&store, "reader", "GET", uri, None).await;
            assert!(status.is_success(), "{uri}: {answer}");
            for who in ["nobody", "lan"] {
                refused(&store, who, "GET", uri, None, (403, "permission_denied")).await;
            }
        }
        let write = [
            ("POST", "/shipping/parcels".to_owned(), json!({"order_id": Uuid::now_v7()})),
            ("PATCH", format!("/shipping/parcels/{parcel}"), json!({"note": "x"})),
            ("POST", format!("/shipping/parcels/{parcel}/status"), json!({"status": "picked_up"})),
            ("POST", format!("/shipping/parcels/{parcel}/cancel"), json!({})),
            ("POST", format!("/shipping/parcels/{parcel}/book"), Value::Null),
            ("POST", format!("/shipping/parcels/{parcel}/retry"), Value::Null),
        ];
        let manage = [
            ("POST", "/shipping/services".to_owned(), service_body(org, "x", "own")),
            (
                "PUT",
                format!("/shipping/services/{own}"),
                json!({"service": {"kind": "own", "name": "x"}}),
            ),
            ("DELETE", format!("/shipping/services/{own}"), Value::Null),
            ("PUT", format!("/shipping/services/{own}/units/{org}"), json!({"active": false})),
            ("POST", format!("/shipping/services/{own}/tariffs"), flat(1)),
            ("DELETE", format!("/shipping/services/{own}/tariffs/{own}"), Value::Null),
            (
                "POST",
                "/shipping/zones".to_owned(),
                json!({"zone": {"name": "x", "areas": [{"province_code": "01"}]}}),
            ),
            ("PUT", format!("/shipping/senders/{org}"), json!({"sender": null})),
            ("GET", "/shipping/carriers".to_owned(), Value::Null),
        ];
        let money = [
            ("POST", format!("/shipping/collections/{cash}/record"), json!({"collected_minor": 1})),
            ("POST", format!("/shipping/collections/{cash}/check"), json!({"note": "x"})),
            ("GET", format!("/shipping/parcels/{parcel}/label"), Value::Null),
        ];
        let body = |value: &Value| (!value.is_null()).then(|| value.clone());
        for (method, uri, value) in &write {
            refused(&store, "reader", method, uri, body(value), (403, "permission_denied")).await;
        }
        for (method, uri, value) in manage.iter().chain(&money) {
            refused(&store, "clerk", method, uri, body(value), (403, "permission_denied")).await;
        }
        assert_eq!(store.seen(&json!({"id": parcel})).await["status"], "waiting");
        // Người ghi kiện không ghi được tiền, cũng không ghi lùi quá xa: hai quyền riêng.
        let uri = format!("/shipping/parcels/{parcel}/status");
        let with_cash = json!({"status": "delivered", "collected_minor": 130_000});
        refused(&store, "clerk", "POST", &uri, Some(with_cash), (403, "permission_denied")).await;
        store.app.clock().advance(Duration::from_days(9));
        let old = json!({"status": "delivered", "at": "2026-12-20T05:00:00Z"});
        refused(&store, "clerk", "POST", &uri, Some(old), (403, "permission_denied")).await;
        let near = json!({"status": "delivered", "at": "2026-12-23T05:00:00Z"});
        ok(&store, "clerk", "POST", &uri, Some(near)).await;
    })
    .await
    .unwrap();
}
