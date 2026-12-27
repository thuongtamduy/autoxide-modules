//! Những chỗ lần kiểm độc lập thứ hai đã phá hay thử phá: sổ điểm, rời / vào lại, nợ khác giá trị, gộp hồ sơ, tranh nhau, số cực lớn.

use super::*;

async fn first_rules(test: &TestDatabase, change: Value) -> Club {
    let club = open(test).await;
    ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(change))).await;
    club
}

async fn next_rules(club: &Club, day: &str, change: Value) {
    let mut body = rules(change);
    body["starts_on"] = json!(day);
    ok(club, "POST", "/loyalty/versions", "boss", Some(body)).await;
    club.morning_of(day).await;
}

async fn leave(club: &Club, id: Uuid) {
    let uri = format!("/{id}/membership");
    assert_eq!(call(club, "DELETE", &uri, "boss", None).await.0.as_u16(), 204);
}

async fn merge(club: &Club, to: Uuid, from: Uuid) {
    let body = json!({"source_id": from, "source_version": "*", "account_verified": true});
    let sent = club.post(&format!("{API}/{to}/merge")).token("boss").header("if-match", "*");
    let answer = sent.json(body).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

#[derive(Debug, Serialize, Deserialize)]
struct Again {}

impl Job for Again {
    const KIND: &'static str = crate::loyalty::daily::CATCH_UP;
}

/// Điểm của đơn cũ đã mất lúc rời. Vào lại, mua đơn mới, rồi trả hàng của đơn CŨ: điểm của đơn mới không được mất thêm.
#[tokio::test]
async fn roi_vao_lai_tra_don_cu() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"expiry_months": null})).await;
        let ada = club.member("Ada").await;
        let old = club.buys(ada, 1_000_000).await;
        leave(&club, ada).await;
        club.morning_of("2026-10-05").await;
        club.enrol(ada).await;
        club.buys(ada, 1_000_000).await;
        assert_eq!(club.points(ada).await, 100);
        club.returns(old, 0).await;
        club.audit().await;
        assert_eq!(club.points(ada).await, 100, "{:?}", ledger(&club, ada).await);
    })
    .await
    .unwrap();
}

/// Nợ 990 đ (99 điểm × 10 đ), rồi có 100 điểm × 1.000 đ = 100.000 đ: phải dùng được gần hết.
#[tokio::test]
async fn no_nho_khoa_diem_lon() {
    TestDatabase::run(async |test| {
        let club =
            first_rules(test, json!({"point_value_minor": 10, "earn_per_minor": 1_000})).await;
        let ada = club.member("Ada").await;
        let first = club.buys(ada, 99_000).await;
        club.places(ada, &[goods(1_000_000)], 99).await.unwrap();
        club.returns(first, 0).await;
        assert_eq!(club.points(ada).await, -99);
        next_rules(
            &club,
            "2026-08-21",
            json!({"point_value_minor": 1_000, "earn_per_minor": 50_000}),
        )
        .await;
        let mut seen = Vec::new();
        for _ in 0..3 {
            club.buys(ada, 1_500_000).await;
            let offer = club.price(ada, 0, &[goods(1_000_000)], true).await.unwrap().unwrap();
            seen.push((offer.balance, offer.usable, offer.usable_minor, offer.problem));
        }
        club.audit().await;
        // 3 × 30 điểm × 1.000 đ = 90.000 đ, nợ 990 đ.
        assert!(seen[2].2 >= 89_000, "{seen:?}");
    })
    .await
    .unwrap();
}

/// Bob rời, mua một đơn khi không còn là hội viên, rồi hồ sơ gộp vào Ada (hội viên). Lượt đi hết mọi đơn không được tính đơn đó.
#[tokio::test]
async fn gop_nguoi_da_roi() {
    TestDatabase::run(async |test| {
        let mut bad = Vec::new();
        let club = club(test).await;
        for (at, into_left) in [false, true].into_iter().enumerate() {
            club.clock().set(at_day(20 + 2 * i64::try_from(at).unwrap()));
            let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
            leave(&club, bob).await;
            club.clock().set(at_day(21 + 2 * i64::try_from(at).unwrap()));
            club.buys(bob, 2_000_000).await;
            let (to, from) = if into_left { (bob, ada) } else { (ada, bob) };
            merge(&club, to, from).await;
            let before = club.points(to).await;
            run(&club.app, &club.here, &Again {}).await;
            club.audit().await;
            let after = club.points(to).await;
            if before != after {
                bad.push((into_left, before, after));
            }
        }
        assert!(bad.is_empty(), "{bad:?}");
    })
    .await
    .unwrap();
}

fn at_day(day: i64) -> Timestamp {
    at(OPENING) + Duration::from_days(day - 20)
}

/// Hai đơn A, B: hưởng 200, tiêu 100, hết hạn 100. Cùng kết cục (B trả hàng, A còn nguyên) mà khoản tiền của A có bị đảo rồi ghi lại giữa chừng hay không thì số dư phải như nhau.
#[tokio::test]
async fn dao_tien_giua_chung() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let mut seen = Vec::new();
        let mut set = Vec::new();
        for _ in 0..2 {
            let ada = club.member("Ada").await;
            let (a, b) = (club.buys(ada, 1_000_000).await, club.buys(ada, 1_000_000).await);
            club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
            set.push((ada, a, b));
        }
        club.morning_of("2027-09-01").await;
        for (at, (ada, a, b)) in set.into_iter().enumerate() {
            let paid = |yes: bool| {
                move |mut one: Purchase| {
                    one.paid = yes;
                    one
                }
            };
            if at == 1 {
                club.turns(a, paid(false)).await;
            }
            club.returns(b, 0).await;
            if at == 1 {
                club.turns(a, paid(true)).await;
            }
            club.audit().await;
            seen.push(club.points(ada).await);
        }
        assert_eq!(seen[0], seen[1]);
    })
    .await
    .unwrap();
}

/// Chương trình chỉ có hạng, không tích điểm (`earn_points` = 0, API nhận): có tham gia được không; và chương trình đã hết hạn thì gửi lại lệnh tham gia, nhập số dư kèm `enrol` ra gì.
#[tokio::test]
async fn chuong_trinh_khong_tich_diem() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"earn_points": 0})).await;
        let id = customer(&club, "boss", json!({"name": "Ada"})).await;
        let found = call(
            &club,
            "POST",
            &format!("/{id}/membership"),
            "boss",
            Some(json!({"agreed": true})),
        )
        .await;
        assert!(found.0.is_success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn da_het_han_gui_lai() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"ends_on": "2026-08-20"})).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 100).await;
        club.morning_of("2026-08-21").await;
        let again = call(&club, "POST", &format!("/{ada}/membership"), "boss", Some(json!({"agreed": true}))).await;
        let file = json!({"csv": format!("customer,points\n{ada},5"), "key": "f", "note": "x", "enrol": true});
        let import = call(&club, "POST", "/points/import", "boss", Some(file)).await;
        assert!(again.0.is_success() && import.0.is_success());
    })
    .await
    .unwrap();
}

/// Đơn đặt trước lúc rời, huỷ sau khi vào lại.
#[tokio::test]
async fn huy_sau_khi_vao_lai() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let mut seen = Vec::new();
        for back_first in [false, true] {
            let ada = club.member("Ada").await;
            club.gives(ada, 100).await;
            let order = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
            leave(&club, ada).await;
            if back_first {
                club.enrol(ada).await;
                club.cancels(order).await;
            } else {
                club.cancels(order).await;
                club.enrol(ada).await;
            }
            club.audit().await;
            seen.push(club.points(ada).await);
        }
        assert_eq!(seen[0], seen[1]);
    })
    .await
    .unwrap();
}

async fn at_once<T: Send + 'static>(
    club: &Club,
    works: Vec<std::pin::Pin<Box<dyn Future<Output = T> + Send>>>,
) -> Vec<T> {
    let tasks: Vec<_> = works
        .into_iter()
        .map(|work| {
            let clock = club.clock().clone();
            tokio::spawn(async move { clock.run(work).await })
        })
        .collect();
    let mut found = Vec::new();
    for task in tasks {
        found.push(task.await.unwrap());
    }
    found
}

/// Mọi thứ cùng lúc trên hai hồ sơ đang gộp: đặt, bỏ, báo tin, điều chỉnh cùng khoá, nhập cùng file, rời. Xong thì soát sổ, và không lệnh nào ra 500.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tat_ca_cung_luc() {
    TestDatabase::run(async |test| {
        let club = Arc::new(club(test).await);
        for round in 0..6 {
            let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
            club.gives(ada, 500).await;
            club.gives(bob, 500).await;
            let done = club.places(bob, &[goods(1_000_000)], 100).await.unwrap();
            club.orders.set(&club.here, club.orders.get(done).completed(Timestamp::now(), true));
            let gone = club.places(ada, &[goods(1_000_000)], 200).await.unwrap();
            club.orders.set(&club.here, club.orders.get(gone).cancelled());
            let mut works: Vec<std::pin::Pin<Box<dyn Future<Output = String> + Send>>> = Vec::new();
            for turn in 0..2 {
                for order in [done, gone] {
                    let club = club.clone();
                    works.push(Box::pin(async move {
                        format!("{:?}", club.loyalty().order_changed(&club.here, order).await.map_err(|e| e.code().to_owned()))
                    }));
                }
                for who in [ada, bob] {
                    let club = club.clone();
                    works.push(Box::pin(async move {
                        let body = json!({"key": format!("same-{round}"), "points": 7, "reason": "goodwill", "note": "x"});
                        let answer = call(&club, "POST", &format!("/{who}/points"), "boss", Some(body)).await;
                        format!("adjust {} {}", answer.0.as_u16(), answer.1["code"])
                    }));
                }
                let again = club.clone();
                works.push(Box::pin(async move {
                    let csv = format!("customer,points\n{ada},11\n{bob},13");
                    let body = json!({"csv": csv, "key": format!("f{round}"), "note": "x"});
                    let answer = call(&again, "POST", "/points/import", "boss", Some(body)).await;
                    format!("import {} {}", answer.0.as_u16(), answer.1["code"])
                }));
                let buying = club.clone();
                works.push(Box::pin(async move {
                    let made = buying.places(bob, &[goods(100_000)], 400).await;
                    format!("place {:?}", made.map(|_| ()).map_err(|e| e.code().to_owned()))
                }));
                if turn == 0 {
                    let club = club.clone();
                    works.push(Box::pin(async move {
                        let body = json!({"source_id": bob, "source_version": "*"});
                        let sent = club.post(&format!("{API}/{ada}/merge")).token("boss").header("if-match", "*");
                        let answer = sent.json(body).send().await.unwrap();
                        format!("merge {}", answer.status_code().as_u16())
                    }));
                }
            }
            let found = at_once(&club, works).await;
            assert!(!found.iter().any(|one| one.contains(" 500") || one.contains("internal")), "{found:?}");
            club.told(done).await;
            club.told(gone).await;
            club.audit().await;
        }
    })
    .await
    .unwrap();
}

/// Số cực lớn, âm, chữ lạ, ngày cực xa: không 500.
#[tokio::test]
async fn so_cuc_lon() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let big = i64::MAX;
        let mut bad = Vec::new();
        let changes = [
            json!({"earn_points": big}), json!({"earn_points": -1}), json!({"earn_per_minor": big}), json!({"earn_per_minor": 0}),
            json!({"point_value_minor": big}), json!({"starts_on": "9999-12-31"}), json!({"starts_on": "-009999-01-01"}), json!({"starts_on": "0000-01-01"}),
            json!({"ends_on": "9999-12-31", "earn_points": 1_000_000, "point_value_minor": 1_000_000_000, "earn_per_minor": 1}),
            json!({"min_redeem_points": big}), json!({"max_redeem_percent": i32::MIN}), json!({"max_redeem_percent": big}), json!({"expiry_months": i32::MAX}),
            json!({"tier_months": i32::MIN}), json!({"tier_keep_months": -1}), json!({"currency": "đđđ"}), json!({"currency": ""}), json!({"name": "\u{0}"}),
            json!({"name": "\u{202e}abc"}), json!({"terms": "a".repeat(30_000)}), json!({"tiers": [{"name": "x", "threshold": big}]}),
            json!({"tiers": [{"name": "x", "threshold": -1}]}), json!({"tiers": [{"name": "x", "threshold": 0, "earn_percent": i32::MAX}]}),
        ];
        for change in changes {
            let answer = call(&club, "POST", "/loyalty/versions", "boss", Some(rules(change.clone()))).await;
            if answer.0.as_u16() >= 500 {
                bad.push((change.to_string(), answer.1));
            }
        }
        assert_eq!(ok(&club, "GET", "/loyalty/versions", "boss", None).await, json!([]));
        // Chương trình lớn nhất mà API nhận.
        let most = json!({"earn_points": 1, "earn_per_minor": 2_000_000_000, "point_value_minor": 1_000_000_000, "expiry_months": null, "tiers": []});
        ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(most))).await;
        let far = json!({"starts_on": "9000-12-31", "ends_on": "9999-12-31", "expiry_months": 120, "tier_months": 120});
        ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(far))).await;
        let ada = club.member("Ada").await;
        for points in [big, i64::MIN, -100_000_000, 100_000_001, 0] {
            let body = json!({"key": "k", "points": points, "reason": "goodwill", "note": "x"});
            let answer = call(&club, "POST", &format!("/{ada}/points"), "boss", Some(body)).await;
            assert!((400..500).contains(&answer.0.as_u16()), "{points} {}", answer.1);
        }
        for _ in 0..101 {
            club.gives(ada, 100_000_000).await;
        }
        // 1,01 × 10^10 điểm × 10^9 = 10^19 > i64.
        club.seen(ada).await;
        let lines = [goods(999_999_999_999_999)];
        for wanted in [0, 1, big] {
            for preview in [true, false] {
                let offer = club.price(ada, wanted, &lines, preview).await;
                if let Err(error) = &offer && error.code() != "customers.points_not_usable" {
                    bad.push((format!("price {wanted}"), json!(error.code())));
                }
            }
        }
        let order = club.places(ada, &lines, 499_999).await.unwrap();
        club.completes(order).await;
        club.cancels(order).await;
        for uri in ["/loyalty/report", "/loyalty/versions", &format!("/{ada}/membership"), &format!("/{ada}/points?limit=5")] {
            let answer = call(&club, "GET", uri, "boss", None).await;
            if !answer.0.is_success() {
                bad.push((uri.to_owned(), answer.1));
            }
        }
        for (tier, until) in [(json!(null), json!("9999-12-31")), (json!(Uuid::nil()), json!("9999-12-31")), (json!(Uuid::nil()), json!("2030-01-01"))] {
            let answer = call(&club, "PUT", &format!("/{ada}/tier"), "boss", Some(json!({"tier_id": tier, "until": until, "note": "x"}))).await;
            if answer.0.as_u16() >= 500 { bad.push(("tier".into(), answer.1)); }
        }
        for csv in ["", "customer,points", "customer,points\n\u{0},1", "customer,points\nx,99999999999999999999", "customer,points\n\"x,1", "customer,points\n0912000000,-5", "points,customer\n1,đ@example.com"] {
            let answer = call(&club, "POST", "/points/import", "boss", Some(json!({"csv": csv, "key": "k", "note": "x"}))).await;
            if answer.0.as_u16() >= 500 { bad.push((csv.to_owned(), answer.1)); }
        }
        club.audit().await;
        assert!(bad.is_empty(), "{bad:#?}");
    })
    .await
    .unwrap();
}

/// Hạng theo điểm, hạng nhân viên đặt, gộp: giữ hạng cao hơn; không xuống trước hạn.
#[tokio::test]
async fn hang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let made = ok(&club, "GET", "/loyalty/versions", "boss", None).await;
        let tier = |at: usize| made[0]["tiers"][at]["tier_id"].clone();
        let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
        let gold = json!({"tier_id": tier(1), "until": "2026-12-31", "note": "x"});
        ok(&club, "PUT", &format!("/{bob}/tier"), "boss", Some(gold)).await;
        let order = club.buys(ada, 1_000_000).await;
        merge(&club, ada, bob).await;
        let seen = club.seen(ada).await;
        assert_eq!(
            (&seen["tier"]["tier_id"], &seen["tier"]["until"]),
            (&tier(1), &json!("2026-12-31")),
            "{seen}"
        );
        club.returns(order, 0).await;
        for (day, at) in [("2026-12-31", Some(1)), ("2027-01-01", None)] {
            club.morning_of(day).await;
            let seen = club.seen(ada).await;
            assert_eq!(seen["tier"]["tier_id"], at.map_or(Value::Null, tier), "{day} {seen}");
        }
    })
    .await
    .unwrap();
}

/// Như p1 mà không cần vào lại: Bob rời, hồ sơ Bob gộp vào Ada, rồi hàng của đơn cũ của Bob trả về. Điểm của Ada không được mất.
#[tokio::test]
async fn gop_nguoi_da_roi_roi_tra_hang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
        club.buys(ada, 1_000_000).await;
        let old = club.buys(bob, 1_000_000).await;
        leave(&club, bob).await;
        merge(&club, ada, bob).await;
        assert_eq!(club.points(ada).await, 100);
        club.returns(old, 0).await;
        club.audit().await;
        assert_eq!(club.points(ada).await, 100, "{:?}", ledger(&club, ada).await);
    })
    .await
    .unwrap();
}

/// Như p2 với mức đổi thường gặp: 100 đ → 1.000 đ mỗi điểm, nợ 9 điểm cũ (900 đ).
#[tokio::test]
async fn no_chin_diem_cu() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let first = club.buys(ada, 90_000).await;
        club.places(ada, &[goods(1_000_000)], 9).await.unwrap();
        club.returns(first, 0).await;
        next_rules(
            &club,
            "2026-08-21",
            json!({"point_value_minor": 1_000, "earn_per_minor": 100_000}),
        )
        .await;
        club.buys(ada, 2_000_000).await;
        let offer = club.price(ada, 0, &[goods(1_000_000)], true).await.unwrap().unwrap();
        // 20 điểm × 1.000 đ, nợ 900 đ.
        assert!(offer.usable_minor >= 19_000, "{offer:?}");
    })
    .await
    .unwrap();
}

/// Hai món nợ nhỏ khác giá trị: cộng lại đủ một điểm mới mà không món nào tự đủ, nên không món nào được bù.
#[tokio::test]
async fn hai_mon_no_nho() {
    TestDatabase::run(async |test| {
        let club =
            first_rules(test, json!({"point_value_minor": 10, "earn_per_minor": 1_000})).await;
        let ada = club.member("Ada").await;
        let first = club.buys(ada, 90_000).await;
        club.places(ada, &[goods(1_000_000)], 90).await.unwrap();
        next_rules(
            &club,
            "2026-08-21",
            json!({"point_value_minor": 100, "earn_per_minor": 10_000}),
        )
        .await;
        let second = club.buys(ada, 90_000).await;
        club.places(ada, &[goods(1_000_000)], 9).await.unwrap();
        next_rules(
            &club,
            "2026-08-22",
            json!({"point_value_minor": 1_000, "earn_per_minor": 100_000}),
        )
        .await;
        club.returns(first, 0).await;
        club.returns(second, 0).await;
        club.gives(ada, 50).await;
        let offer = club.price(ada, 0, &[goods(1_000_000)], true).await.unwrap().unwrap();
        club.audit().await;
        // 50.000 đ điểm, nợ 900 đ + 900 đ.
        assert!(offer.usable_minor >= 48_000, "{offer:?}");
    })
    .await
    .unwrap();
}

/// Rời, vào lại, gộp, huỷ, hoàn tất cùng lúc; và nhiều người cùng soạn quy tắc cho một ngày.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn roi_vao_gop_cung_luc() {
    TestDatabase::run(async |test| {
        let club = Arc::new(club(test).await);
        for round in 0..8 {
            let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
            club.gives(bob, 300).await;
            let done = club.places(bob, &[goods(1_000_000)], 100).await.unwrap();
            let gone = club.places(bob, &[goods(1_000_000)], 100).await.unwrap();
            club.orders.set(&club.here, club.orders.get(done).completed(Timestamp::now(), true));
            club.orders.set(&club.here, club.orders.get(gone).cancelled());
            let mut works: Vec<std::pin::Pin<Box<dyn Future<Output = String> + Send>>> = Vec::new();
            for order in [done, gone, done, gone] {
                let club = club.clone();
                works.push(Box::pin(async move {
                    club.told(order).await;
                    String::new()
                }));
            }
            for (method, uri, body) in [
                ("DELETE", format!("/{bob}/membership"), None),
                ("POST", format!("/{bob}/membership"), Some(json!({"agreed": true}))),
                (
                    "POST",
                    format!("/{ada}/merge"),
                    Some(json!({"source_id": bob, "source_version": "*"})),
                ),
                (
                    "POST",
                    "/loyalty/versions".to_owned(),
                    Some(rules(json!({"starts_on": format!("2026-09-{:02}", round + 1)}))),
                ),
                (
                    "POST",
                    "/loyalty/versions".to_owned(),
                    Some(rules(json!({"starts_on": format!("2026-09-{:02}", round + 1)}))),
                ),
            ] {
                let club = club.clone();
                works.push(Box::pin(async move {
                    let request =
                        club.request(Method::from_name(method).unwrap(), &format!("{API}{uri}"));
                    let request = request.token("boss").header("if-match", "*");
                    let answer = match body {
                        Some(body) => request.json(body),
                        None => request,
                    }
                    .send()
                    .await
                    .unwrap();
                    format!("{method} {uri} {} {}", answer.status_code().as_u16(), answer.text())
                }));
            }
            let found = at_once(&club, works).await;
            assert!(!found.iter().any(|one| one.contains(" 500 ")), "{found:?}");
            let made = found.iter().filter(|one| one.contains("versions 201")).count();
            assert_eq!(made, 1, "{found:?}");
            for order in [gone, done] {
                club.told(order).await;
            }
            club.audit().await;
        }
    })
    .await
    .unwrap();
}

/// Người lạ tự gõ số điện thoại và email của Bob vào hồ sơ của mình; cửa hàng nhập số dư thẻ cũ theo chúng: điểm của Bob không được vào túi người lạ, và người nhập phải biết.
#[tokio::test]
async fn nhap_so_du_khong_tin_dia_chi_tu_go() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let typed = json!({"name": "X", "phone": "0912 000 777", "email": "bob@example.com"});
        ok(&club, "PATCH", "/me", "lan", Some(typed)).await;
        for named in ["0912000777", "bob@example.com"] {
            for dry in [true, false] {
                let csv = format!("customer,points\n{named},50000");
                let body =
                    json!({"csv": csv, "key": "k", "note": "x", "enrol": true, "dry_run": dry});
                let found = refused(&club, "POST", "/points/import", "boss", Some(body)).await;
                assert_eq!(found.2, ["lines.2.customer:not_checked"], "{named}");
            }
        }
        assert_eq!(refused(&club, "GET", "/me/membership", "lan", None).await.0, 404);
    })
    .await
    .unwrap();
}
