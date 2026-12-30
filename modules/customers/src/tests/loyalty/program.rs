//! Quy tắc của chương trình: soạn cho ngày sau, tới ngày thì không đổi được; hạn mức của luật; phần công khai.

use super::*;

#[tokio::test]
async fn lap_sua_xoa_truoc_ngay() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let none = refused(&club, "GET", "/public/loyalty", "", None).await;
        assert_eq!((none.0, none.1.as_str()), (404, "customers.no_public_loyalty"));
        let first = ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
        assert_eq!((&first["started"], &first["currency"]), (&json!(true), &json!("VND")));
        assert_eq!(
            (&first["tiers"][0]["rank"], &first["tiers"][1]["rank"]),
            (&json!(1), &json!(2))
        );
        assert_eq!(first["seller_phone"], "+84912000000");
        let uri = |version: &Value| format!("/loyalty/versions/{}", text(&version["id"]));
        // Đang chạy: không sửa, không xoá.
        for method in ["PUT", "DELETE"] {
            let body = (method == "PUT").then(|| rules(json!({"starts_on": "2026-09-01"})));
            let (status, answer) =
                call_at(&club, method, &uri(&first), "boss", body, Some(&text(&first["version"])))
                    .await;
            let code = answer["code"].as_str().unwrap();
            assert_eq!((status.as_u16(), code), (409, "customers.loyalty_version_started"));
        }
        // Hôm nay đã có quy tắc; ngày sau thì được, mỗi ngày một bản.
        let today =
            refused(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
        assert_eq!(today.2, ["starts_on:date"]);
        let gold = &first["tiers"][1]["tier_id"];
        let next = json!({"starts_on": "2026-09-01", "point_value_minor": 50, "tiers": [
            {"tier_id": gold, "name": "Vàng", "threshold": 3_000_000}]});
        let planned =
            ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(next.clone()))).await;
        assert_eq!((&planned["started"], &planned["tiers"][0]["tier_id"]), (&json!(false), gold));
        let twice =
            refused(&club, "POST", "/loyalty/versions", "boss", Some(rules(next.clone()))).await;
        assert_eq!(twice.1, "customers.loyalty_day_taken");
        // Sửa đúng phiên bản đã đọc, giữ được hạng cũ.
        let mut changed = next;
        changed["name"] = json!("Tên mới");
        let version = text(&planned["version"]);
        let body = Some(rules(changed));
        let (status, after) =
            call_at(&club, "PUT", &uri(&planned), "boss", body.clone(), Some(&version)).await;
        assert_eq!((status.as_u16(), &after["data"]["name"]), (200, &json!("Tên mới")));
        assert_eq!(after["data"]["tiers"][0]["tier_id"], *gold);
        let (status, _) = call_at(&club, "PUT", &uri(&planned), "boss", body, Some(&version)).await;
        assert_eq!(status.as_u16(), 412);
        // Website vẫn thấy quy tắc hôm nay, tới ngày thì thấy bản mới.
        let shown = ok(&club, "GET", "/public/loyalty", "", None).await;
        assert_eq!(
            (&shown["name"], &shown["point_value_minor"]),
            (&json!("Hội bạn Ada"), &json!(100))
        );
        assert!(shown["tiers"][0].get("price_list_id").is_none(), "{shown}");
        club.morning_of("2026-09-01").await;
        assert_eq!(ok(&club, "GET", "/public/loyalty", "", None).await["name"], "Tên mới");
        let all = ok(&club, "GET", "/loyalty/versions", "boss", None).await;
        assert_eq!(names(&all), ["Tên mới", "Hội bạn Ada"]);
        // Bỏ một bản chưa tới ngày.
        let body = Some(rules(json!({"starts_on": "2026-10-01"})));
        let gone = ok(&club, "POST", "/loyalty/versions", "boss", body).await;
        let (status, _) =
            call_at(&club, "DELETE", &uri(&gone), "boss", None, Some(&text(&gone["version"])))
                .await;
        assert_eq!(status.as_u16(), 204);
        assert_eq!(refused(&club, "GET", &uri(&gone), "boss", None).await.0, 404);
    })
    .await
    .unwrap();
}

/// Bỏ bộ duy nhất rồi soạn lại đúng ngày đó: như chưa từng có chương trình.
#[tokio::test]
async fn bo_bo_duy_nhat_roi_soan_lai() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let planned = json!({"starts_on": "2026-09-01"});
        for _ in 0..2 {
            let body = Some(rules(planned.clone()));
            let made = ok(&club, "POST", "/loyalty/versions", "boss", body).await;
            let uri = format!("/loyalty/versions/{}", text(&made["id"]));
            let version = text(&made["version"]);
            let (status, _) = call_at(&club, "DELETE", &uri, "boss", None, Some(&version)).await;
            assert_eq!(status.as_u16(), 204);
        }
        // Chưa có bộ nào thì bộ đầu tiên được bắt đầu ngay hôm nay.
        let first = ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
        assert_eq!(first["started"], true);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gia_tri_sai_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let unknown = Uuid::from_u128(5);
        for (change, problems) in [
            (json!({"starts_on": "2026-08-19"}), vec!["starts_on:date"]),
            (json!({"ends_on": "2026-08-19"}), vec!["ends_on:date"]),
            (
                json!({"seller_name": " ", "seller_phone": ""}),
                vec!["seller_name:length", "seller_phone:required"],
            ),
            (json!({"currency": "DONG"}), vec!["currency:choice"]),
            (
                json!({"earn_points": -1, "earn_per_minor": 0}),
                vec!["earn_points:range", "earn_per_minor:range"],
            ),
            (json!({"max_redeem_percent": 101}), vec!["max_redeem_percent:range"]),
            (json!({"expiry_months": 0}), vec!["expiry_months:range"]),
            (json!({"tier_basis": "visits"}), vec!["tier_basis:choice"]),
            // Hạng sau phải cao hơn hạng trước, tên khác nhau, hạng nối tiếp phải có thật.
            (
                json!({"tiers": [{"name": "A", "threshold": 5}, {"name": "a", "threshold": 5}]}),
                vec!["tiers.1.threshold:order", "tiers.1.name:repeated"],
            ),
            (
                json!({"tiers": [{"name": "A", "threshold": 5, "tier_id": unknown}]}),
                vec!["tiers.0.tier_id:not_found"],
            ),
            (
                json!({"tiers": [{"name": "A", "threshold": 5, "earn_percent": 99}]}),
                vec!["tiers.0.earn_percent:range"],
            ),
        ] {
            let found =
                refused(&club, "POST", "/loyalty/versions", "boss", Some(rules(change.clone())))
                    .await;
            assert_eq!(
                (found.0, found.2),
                (422, problems.iter().map(|one| (*one).to_owned()).collect()),
                "{change}"
            );
        }
    })
    .await
    .unwrap();
}

/// TT 39/2025/TT-BCT Điều 3 khoản 2: cả chương trình không trả lại quá một nửa tiền hàng, ở hạng tích nhanh nhất.
#[tokio::test]
async fn khong_tra_lai_qua_mot_nua() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        // 100 điểm × 50 đ mỗi 10.000 đ là đúng 50%.
        let at_most = |percent: i32, value: i64| {
            rules(json!({"earn_points": 100, "point_value_minor": value,
                "tiers": [{"name": "A", "threshold": 1, "earn_percent": percent}]}))
        };
        for (percent, value) in [(100, 51), (101, 50), (200, 26)] {
            let body = Some(at_most(percent, value));
            let found = refused(&club, "POST", "/loyalty/versions", "boss", body).await;
            assert_eq!(found.2, ["earn_points:law"], "{percent} {value}");
        }
        ok(&club, "POST", "/loyalty/versions", "boss", Some(at_most(200, 25))).await;
    })
    .await
    .unwrap();
}

/// Đổi quy tắc không chạm tới điểm đã có, và đơn đã đặt tính theo quy tắc của ngày đặt.
#[tokio::test]
async fn diem_da_co_giu_gia_tri_va_han() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 100).await;
        let before = club.places(ada, &[goods(1_000_000)], 0).await.unwrap();
        let next = json!({"starts_on": "2026-09-01", "point_value_minor": 10, "earn_points": 5, "expiry_months": 1});
        ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(next))).await;
        club.morning_of("2026-09-02").await;
        club.completes(before).await;
        club.buys(ada, 100_000).await;
        // 100 điểm cũ và 100 điểm của đơn cũ: 100 đ mỗi điểm, hết tháng 8, 9 năm sau; 50 điểm mới: 10 đ, hết tháng 10.
        let seen = club.seen(ada).await;
        assert_eq!((&seen["points"], &seen["worth_minor"]), (&json!(250), &json!(20_500)));
        assert_eq!((&seen["expiring_points"], &seen["expiring_on"]), (&json!(50), &json!("2026-10-31")));
        // Điểm sắp hết hạn dùng trước.
        let offer = club.price(ada, 60, &[goods(1_000_000)], false).await.unwrap().unwrap();
        assert_eq!((offer.used, offer.used_minor), (60, 50 * 10 + 10 * 100));
        club.audit().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bao_cao_ca_chuong_trinh() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
        club.buys(ada, 2_000_000).await;
        club.gives(bob, 1_000).await;
        let paid = club.places(bob, &[goods(100_000)], 500).await.unwrap();
        club.completes(paid).await;
        let report = ok(&club, "GET", "/loyalty/report", "boss", None).await;
        assert_eq!((&report["members"], &report["points"]), (&json!(2), &json!(200 + 500 + 5)));
        assert_eq!(
            (&report["counted_minor"], &report["redeemed_minor"]),
            (&json!(2_050_000), &json!(50_000))
        );
        assert_eq!(
            (&report["redeemed_percent"], &report["allowed_percent"]),
            (&json!("2.38"), &json!("50.00"))
        );
        let mut tiers: Vec<_> = report["tiers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| (one["name"].clone(), one["members"].clone()))
            .collect();
        tiers.sort_by_key(|one| one.0.to_string());
        assert_eq!(tiers, [(json!("Bạc"), json!(1)), (Value::Null, json!(1))]);
    })
    .await
    .unwrap();
}
