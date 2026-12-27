//! Tham gia, rời, vào lại; và phần của chính người mua.

use super::*;

#[tokio::test]
async fn nguoi_mua_tu_tham_gia_va_roi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let agreed = Some(json!({"agreed": true}));
        // Chưa có hồ sơ, chưa đồng ý.
        let none = refused(&club, "POST", "/me/membership", "lan", agreed.clone()).await;
        assert_eq!(none.1, "customers.profile_not_found");
        ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        assert_eq!(
            refused(&club, "GET", "/me/membership", "lan", None).await.1,
            "customers.not_taking_part"
        );
        let no =
            refused(&club, "POST", "/me/membership", "lan", Some(json!({"agreed": false}))).await;
        assert_eq!((no.0, no.2), (422, vec!["agreed:required".to_owned()]));
        let joined = ok(&club, "POST", "/me/membership", "lan", agreed.clone()).await;
        assert_eq!((&joined["points"], &joined["program"]), (&json!(0), &json!("Hội bạn Ada")));
        assert_eq!(
            (&joined["tier"], &joined["next_tier"]["missing"]),
            (&Value::Null, &json!(1_000_000))
        );
        // Vào lần nữa: không đổi gì.
        let again = ok(&club, "POST", "/me/membership", "lan", agreed.clone()).await;
        assert_eq!(again["joined_at"], joined["joined_at"]);
        let lan = uuid(&text(&joined["customer_id"]));
        club.gives(lan, 40).await;
        club.buys(lan, 1_500_000).await;
        let seen = ok(&club, "GET", "/me/membership", "lan", None).await;
        assert_eq!((&seen["points"], &seen["tier"]["name"]), (&json!(190), &json!("Bạc")));
        assert_eq!(seen["next_tier"]["missing"], json!(3_500_000));
        // Sổ của họ không có lời của nhân viên.
        let own = ok(&club, "GET", "/me/points", "lan", None).await;
        assert_eq!(own.as_array().unwrap().len(), 2);
        for hidden in ["note", "reason", "created_by"] {
            assert!(own[1].get(hidden).is_none(), "{own}");
        }
        // Người khác, API key, nhân viên không tham gia hộ được qua đường này.
        assert_eq!(refused(&club, "GET", "/me/membership", "minh", None).await.0, 404);
        // Rời: mất điểm, mất hạng; đơn đang đi dở không tích nữa.
        let open = club.places(lan, &[goods(500_000)], 0).await.unwrap();
        let (status, _) = call(&club, "DELETE", "/me/membership", "lan", None).await;
        assert_eq!(status.as_u16(), 204);
        assert_eq!(
            refused(&club, "GET", "/me/membership", "lan", None).await.1,
            "customers.not_taking_part"
        );
        let (status, answer) = call(&club, "DELETE", "/me/membership", "lan", None).await;
        assert_eq!((status.as_u16(), &answer["code"]), (404, &json!("customers.not_taking_part")));
        club.completes(open).await;
        let rejoined = ok(&club, "POST", "/me/membership", "lan", agreed).await;
        assert_eq!(rejoined["points"], 0);
        // Chi tiêu trong kỳ vẫn là của họ: đơn đã hoàn tất trước khi rời đủ hạng bạc.
        assert_eq!(rejoined["tier"]["name"], "Bạc");
        club.told(open).await;
        assert_eq!(club.points(lan).await, 0);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Rời rồi vào lại không xoá được nợ, và trả hàng sau khi rời không đòi điểm đã mất lần nữa.
#[tokio::test]
async fn roi_roi_vao_lai() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let first = club.buys(ada, 1_000_000).await;
        // Tiêu hết 100 điểm rồi trả món đã sinh ra chúng: nợ 100.
        club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        club.returns(first, 0).await;
        assert_eq!(club.points(ada).await, -100);
        let leave = async || {
            let (status, answer) =
                call(&club, "DELETE", &format!("/{ada}/membership"), "boss", None).await;
            assert_eq!(status.as_u16(), 204, "{answer}");
        };
        leave().await;
        assert_eq!(club.enrol(ada).await["points"], -100);
        club.gives(ada, 150).await;
        assert_eq!(club.points(ada).await, 50);
        // Đơn đã tích 100 điểm, rời làm mất cả; trả hàng sau đó thì không còn gì để đòi.
        let second = club.buys(ada, 1_000_000).await;
        assert_eq!(club.points(ada).await, 150);
        leave().await;
        club.returns(second, 0).await;
        assert_eq!(club.enrol(ada).await["points"], 0);
        club.audit().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhan_khi_dang_co_chuong_trinh() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let ada = customer(&club, "boss", json!({"name": "Ada"})).await;
        let uri = format!("/{ada}/membership");
        let agreed = Some(json!({"agreed": true}));
        let none = refused(&club, "POST", &uri, "boss", agreed.clone()).await;
        assert_eq!((none.0, none.1.as_str()), (409, "customers.no_loyalty_program"));
        let body = Some(rules(json!({"ends_on": "2026-08-31"})));
        ok(&club, "POST", "/loyalty/versions", "boss", body).await;
        club.enrol(uuid(&ada)).await;
        let late = club.places(uuid(&ada), &[goods(100_000)], 0).await.unwrap();
        // Hết ngày cuối: không nhận người mới, đơn mới không tích; đơn cũ vẫn tích, điểm cũ vẫn dùng được.
        club.morning_of("2026-09-01").await;
        club.completes(late).await;
        assert_eq!(club.points(uuid(&ada)).await, 10);
        club.buys(uuid(&ada), 100_000).await;
        assert_eq!(club.points(uuid(&ada)).await, 10);
        assert!(club.places(uuid(&ada), &[goods(100_000)], 10).await.is_ok());
        let bob = customer(&club, "boss", json!({"name": "Bob"})).await;
        let late = refused(&club, "POST", &format!("/{bob}/membership"), "boss", agreed).await;
        assert_eq!(late.1, "customers.no_loyalty_program");
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Số giấy tờ tuỳ thân: tắt sẵn; bật rồi thì giữ, hiện bốn ký tự cuối, và mất khi rời.
#[tokio::test]
async fn so_giay_to() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = customer(&club, "boss", json!({"name": "Ada"})).await;
        let uri = format!("/{ada}/membership");
        let with = |number: &str| Some(json!({"agreed": true, "identity_number": number}));
        let off = refused(&club, "POST", &uri, "boss", with("001090000123")).await;
        assert_eq!(off.2, ["identity_number:not_collected"]);
        let setting = "/api/v1/kernel/settings/customers.collect_identity_number";
        let on =
            club.put(setting).token("owner").json(json!({"value": "true"})).send().await.unwrap();
        assert!(on.status_code().is_success());
        assert_eq!(
            refused(&club, "POST", &uri, "boss", with("12 34")).await.2,
            ["identity_number:format"]
        );
        let seen = ok(&club, "POST", &uri, "boss", with("001 090-000123")).await;
        assert_eq!(seen["identity_number_end"], "0123");
        assert!(!seen.to_string().contains("001090000123"));
        let (status, _) = call(&club, "DELETE", &uri, "boss", None).await;
        assert_eq!(status.as_u16(), 204);
        let read = club.default_tenant();
        let kept = read.db().read_latest().find::<Member>().one().await.unwrap().unwrap();
        assert_eq!(kept.identity_number, None);
    })
    .await
    .unwrap();
}
