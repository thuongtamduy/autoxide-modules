//! Hạng: lên ngay khi đủ, xuống khi hết hạn giữ, nhân viên đặt, đổi quy tắc, và module khác đọc hạng.

use super::*;

async fn tier(club: &Club, id: Uuid) -> (Value, Value) {
    let seen = club.seen(id).await;
    (seen["tier"]["name"].clone(), seen["tier"]["until"].clone())
}

/// Lịch sử, cũ trước: (từ, tới, vì sao).
async fn history(club: &Club, id: Uuid) -> Vec<(Value, Value, String)> {
    let rows = ok(club, "GET", &format!("/{id}/tier-changes?order=asc"), "boss", None).await;
    let rows = rows.as_array().unwrap().clone();
    rows.iter()
        .map(|row| (row["from_name"].clone(), row["to_name"].clone(), text(&row["cause"])))
        .collect()
}

#[tokio::test]
async fn len_ngay_xuong_khi_het_han() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.buys(ada, 999_999).await;
        assert_eq!(tier(&club, ada).await.0, Value::Null);
        let last = club.buys(ada, 1).await;
        assert_eq!(tier(&club, ada).await, (json!("Bạc"), json!("2027-08-31")));
        // Trả hàng ngay sau đó: hạng đã hứa thì giữ tới hạn.
        club.returns(last, 0).await;
        assert_eq!(tier(&club, ada).await.0, "Bạc");
        // Giữa kỳ lên vàng; đơn sau tích gấp đôi.
        club.morning_of("2027-02-01").await;
        club.buys(ada, 4_500_000).await;
        assert_eq!(tier(&club, ada).await, (json!("Vàng"), json!("2028-02-29")));
        let before = club.points(ada).await;
        club.buys(ada, 100_000).await;
        assert_eq!(club.points(ada).await, before + 20);
        // Hết hạn giữ: kỳ gần nhất chỉ có 1 triệu.
        club.morning_of("2027-12-01").await;
        club.buys(ada, 1_000_000).await;
        club.morning_of("2028-02-29").await;
        assert_eq!(tier(&club, ada).await.0, "Vàng");
        club.morning_of("2028-03-01").await;
        assert_eq!(tier(&club, ada).await, (json!("Bạc"), json!("2029-03-31")));
        club.morning_of("2029-04-01").await;
        assert_eq!(tier(&club, ada).await.0, Value::Null);
        let expected = [
            (Value::Null, json!("Bạc"), "reached"),
            (json!("Bạc"), json!("Vàng"), "reached"),
            (json!("Vàng"), json!("Bạc"), "not_kept"),
            (json!("Bạc"), Value::Null, "not_kept"),
        ];
        let expected = expected.map(|(from, to, cause)| (from, to, cause.to_owned()));
        assert_eq!(history(&club, ada).await, expected);
        club.audit().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhan_vien_dat_hang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let all = ok(&club, "GET", "/public/loyalty", "", None).await;
        let (silver, gold) = (&all["tiers"][0]["tier_id"], &all["tiers"][1]["tier_id"]);
        let uri = format!("/{ada}/tier");
        for (body, problem) in [
            (json!({"tier_id": gold, "note": "x"}), "until:date"),
            (json!({"tier_id": gold, "until": "2026-08-19", "note": "x"}), "until:date"),
            (json!({"tier_id": gold, "until": "2026-09-30", "note": " "}), "note:length"),
            (
                json!({"tier_id": Uuid::from_u128(7), "until": "2026-09-30", "note": "x"}),
                "tier_id:not_found",
            ),
        ] {
            assert_eq!(refused(&club, "PUT", &uri, "boss", Some(body)).await.2, [problem]);
        }
        let give =
            json!({"tier_id": gold, "until": "2026-09-30", "note": "Khách quen của cửa hàng cũ"});
        let seen = ok(&club, "PUT", &uri, "boss", Some(give)).await;
        assert_eq!(
            (&seen["tier"]["name"], &seen["tier"]["until"]),
            (&json!("Vàng"), &json!("2026-09-30"))
        );
        club.morning_of("2026-10-01").await;
        assert_eq!(tier(&club, ada).await.0, Value::Null);
        // Bỏ hạng đã đặt thì xét lại ngay theo quy tắc; đặt thấp hơn mức đã đạt thì vẫn được hạng đã đạt.
        club.buys(ada, 5_000_000).await;
        for body in [
            json!({"tier_id": silver, "until": "2026-12-31", "note": "x"}),
            json!({"tier_id": null, "note": "x"}),
        ] {
            assert_eq!(ok(&club, "PUT", &uri, "boss", Some(body)).await["tier"]["name"], "Vàng");
        }
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Quy tắc mới nâng mức: hạng đang giữ còn nguyên tới hạn. Hạ mức: lên ngay hôm đó. Bỏ hẳn một hạng: người đang ở đó về hạng họ đạt.
#[tokio::test]
async fn doi_quy_tac_xet_lai() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
        club.buys(ada, 1_200_000).await;
        club.buys(bob, 500_000).await;
        let all = ok(&club, "GET", "/public/loyalty", "", None).await;
        let (silver, gold) = (&all["tiers"][0]["tier_id"], &all["tiers"][1]["tier_id"]);
        let next = async |day: &str, tiers: Value| {
            let body = rules(json!({"starts_on": day, "tiers": tiers}));
            ok(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
            club.morning_of(day).await;
        };
        next("2026-09-01", json!([{"tier_id": silver, "name": "Bạc", "threshold": 2_000_000}]))
            .await;
        assert_eq!(tier(&club, ada).await, (json!("Bạc"), json!("2027-08-31")));
        next(
            "2026-10-01",
            json!([{"tier_id": silver, "name": "Bạc", "threshold": 100_000},
            {"tier_id": gold, "name": "Vàng", "threshold": 1_000_000}]),
        )
        .await;
        assert_eq!(
            (tier(&club, ada).await.0, tier(&club, bob).await.0),
            (json!("Vàng"), json!("Bạc"))
        );
        next("2026-11-01", json!([{"name": "Xanh", "threshold": 600_000}])).await;
        assert_eq!(
            (tier(&club, ada).await.0, tier(&club, bob).await.0),
            (json!("Xanh"), Value::Null)
        );
        assert_eq!(history(&club, ada).await.last().unwrap().2, "removed");
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Xét theo điểm đã tích thay vì chi tiêu; điểm nhân viên cộng không tính.
#[tokio::test]
async fn xet_theo_diem() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let body =
            rules(json!({"tier_basis": "points", "tiers": [{"name": "Bạc", "threshold": 100}]}));
        ok(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 1_000).await;
        club.buys(ada, 990_000).await;
        assert_eq!(tier(&club, ada).await.0, Value::Null);
        assert_eq!(club.seen(ada).await["next_tier"]["missing"], 1);
        club.buys(ada, 10_000).await;
        assert_eq!(tier(&club, ada).await.0, "Bạc");
    })
    .await
    .unwrap();
}

/// Module khác đọc hạng qua `api::Customers`: tên, thứ bậc, bảng giá; bảng giá của nhóm thắng bảng giá của hạng.
#[tokio::test]
async fn module_khac_doc_hang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let customers = club.api::<dyn crate::api::Customers>().unwrap();
        let tenant = club.default_tenant();
        let read =
            async || customers.customers(&tenant, &[ada]).await.unwrap().remove(&ada).unwrap();
        assert_eq!(read().await.tier, None);
        club.buys(ada, 5_000_000).await;
        let seen = read().await;
        let gold = seen.tier.clone().unwrap();
        assert_eq!((gold.name.as_str(), gold.rank), ("Vàng", 2));
        assert_eq!(seen.price_list_id(), Some(Uuid::from_u128(0x601d)));
        let list = Uuid::from_u128(0x9999);
        for (price_list, expected) in [(None, Uuid::from_u128(0x601d)), (Some(list), list)] {
            let body = json!({"name": format!("Nhóm {expected}"), "price_list_id": price_list});
            let group = text(&ok(&club, "POST", "/groups", "boss", Some(body)).await["id"]);
            ok(
                &club,
                "POST",
                &format!("/groups/{group}/members"),
                "boss",
                Some(json!({"add": [ada]})),
            )
            .await;
            assert_eq!(read().await.price_list_id(), Some(expected));
        }
    })
    .await
    .unwrap();
}
