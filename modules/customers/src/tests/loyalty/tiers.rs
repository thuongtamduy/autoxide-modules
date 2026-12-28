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
            (json!({"until": "2026-09-30", "note": "x"}), "tier_id:required"),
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

/// (hạng, giữ tới, số dòng lịch sử, các tin đã gửi).
async fn all_of(club: &Club, id: Uuid) -> (Value, Value, usize, Vec<String>) {
    settle(club).await;
    let (name, until) = tier(club, id).await;
    let sent = club.api::<FakeNotifier>().unwrap().sent();
    let sent = sent.into_iter().map(|one| one.kind.clone());
    let sent = sent.filter(|kind| kind.starts_with("customers.tier_")).collect();
    (name, until, history(club, id).await.len(), sent)
}

/// Hạng tự đạt còn trong hạn giữ thì không lệnh đặt tay nào làm mất, dù chi tiêu trong kỳ không còn đủ. Mỗi lệnh một dòng lịch sử, một tin; gửi lại thì không thêm gì.
#[tokio::test]
async fn hang_dat_tay_khong_xoa_hang_tu_dat() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let lan = ok(&club, "PATCH", "/me", "lan", Some(json!({"name": "Lan"}))).await;
        let lan = uuid(&text(&lan["id"]));
        club.enrol(lan).await;
        let order = club.buys(lan, 1_000_000).await;
        club.returns(order, 0).await;
        let all = ok(&club, "GET", "/public/loyalty", "", None).await;
        let (silver, gold) = (&all["tiers"][0]["tier_id"], &all["tiers"][1]["tier_id"]);
        let uri = format!("/{lan}/tier");
        let set = async |body: Value| {
            for _ in 0..2 {
                ok(&club, "PUT", &uri, "boss", Some(body.clone())).await;
            }
            all_of(&club, lan).await
        };
        let told = |kinds: &[&str]| -> Vec<String> {
            kinds.iter().map(|kind| format!("customers.tier_{kind}")).collect()
        };
        let own = (json!("Bạc"), json!("2027-08-31"));
        let gift = json!({"tier_id": gold, "until": "2026-09-30", "note": "Quà"});
        let after = (json!("Vàng"), json!("2026-09-30"), 2, told(&["up", "given"]));
        assert_eq!(set(gift.clone()).await, after);
        let undo = json!({"tier_id": null, "note": "Đặt nhầm"});
        let after = (own.0.clone(), own.1.clone(), 3, told(&["up", "given", "down"]));
        assert_eq!(set(undo.clone()).await, after);
        // Bỏ một hạng không có: không có gì để ghi, để báo.
        assert_eq!(set(undo).await, after);
        // Đặt đúng hạng đang đạt tới ngày gần hơn: hạn giữ không ngắn đi. Tới ngày xa hơn thì dài ra.
        let near = json!({"tier_id": silver, "until": "2026-09-30", "note": "x"});
        assert_eq!(set(near).await, (own.0.clone(), own.1.clone(), 4, after.3.clone()));
        let far = json!({"tier_id": silver, "until": "2028-01-31", "note": "x"});
        assert_eq!(set(far).await, (own.0.clone(), json!("2028-01-31"), 5, after.3));
        // Hạng đặt tay hết hạn: về hạng tự đạt.
        set(gift).await;
        club.morning_of("2026-10-01").await;
        assert_eq!(tier(&club, lan).await, own);
        assert_eq!(history(&club, lan).await.last().unwrap().2, "not_kept");
        // Hạng tự đạt vẫn hết hạn đúng ngày của nó, dù hạng đặt tay che nó tới sau đó.
        let long = json!({"tier_id": gold, "until": "2027-10-31", "note": "x"});
        set(long).await;
        club.morning_of("2027-09-01").await;
        assert_eq!(tier(&club, lan).await, (json!("Vàng"), json!("2027-10-31")));
        club.morning_of("2027-11-01").await;
        assert_eq!(tier(&club, lan).await.0, Value::Null);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Gộp hồ sơ: hạng đặt tay và hạng tự đạt của hai bên đều còn, mỗi thứ theo hạn của nó.
#[tokio::test]
async fn gop_giu_ca_hang_dat_tay_lan_hang_tu_dat() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (kept, gone) = (club.member("Ada").await, club.member("Ada").await);
        let order = club.buys(gone, 1_000_000).await;
        club.returns(order, 0).await;
        let all = ok(&club, "GET", "/public/loyalty", "", None).await;
        let gold = &all["tiers"][1]["tier_id"];
        let give = json!({"tier_id": gold, "until": "2026-09-30", "note": "x"});
        ok(&club, "PUT", &format!("/{kept}/tier"), "boss", Some(give)).await;
        let body = json!({"source_id": gone, "source_version": "*"});
        let uri = format!("{API}/{kept}/merge");
        let done = club.post(&uri).token("boss").header("if-match", "*").json(body);
        assert_eq!(done.send().await.unwrap().status_code(), StatusCode::OK);
        assert_eq!(tier(&club, kept).await, (json!("Vàng"), json!("2026-09-30")));
        club.morning_of("2026-10-01").await;
        assert_eq!(tier(&club, kept).await, (json!("Bạc"), json!("2027-08-31")));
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
