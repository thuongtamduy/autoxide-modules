//! Những chỗ lần kiểm độc lập thứ ba đã phá hay thử phá: cùng một tập đơn thì cùng một số dư, đi đường nào tới cũng vậy.

use super::*;

async fn first_rules(test: &TestDatabase, change: Value) -> Club {
    let club = open(test).await;
    ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(change))).await;
    club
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

async fn pays(club: &Club, id: Uuid, yes: bool) {
    club.turns(id, |mut one| {
        one.paid = yes;
        one
    })
    .await;
}

/// A bị đảo tiền, ngăn của nó hết hạn (còn điểm của B trong ngăn), A trả lại tiền, rồi A trả hàng hết. Không đơn nào còn sinh điểm dùng được: số dư phải là 0.
#[tokio::test]
async fn dao_tien_qua_han_roi_tra_hang() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"expiry_months": 1})).await;
        let ada = club.member("Ada").await;
        let a = club.buys(ada, 1_000_000).await;
        club.buys(ada, 1_000_000).await;
        club.morning_of("2026-09-30").await;
        pays(&club, a, false).await;
        assert_eq!(club.points(ada).await, 100);
        club.morning_of("2026-10-01").await;
        assert_eq!(club.points(ada).await, 0);
        // Ghi lại sau khi điểm đã hết hạn: như chưa từng bị đảo, nên cũng đã hết hạn.
        pays(&club, a, true).await;
        assert_eq!(club.points(ada).await, 0);
        club.returns(a, 0).await;
        club.audit().await;
        assert_eq!(club.points(ada).await, 0, "{:?}", ledger(&club, ada).await);
    })
    .await
    .unwrap();
}

/// Đơn cũ (đã rời) trả hàng, rồi đơn cũ khác huỷ: hai việc cùng của lần trước, thứ tự nào cũng phải ra một số dư, và không ăn vào điểm mới.
#[tokio::test]
async fn don_cu_tra_roi_huy() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"expiry_months": null})).await;
        let mut seen = Vec::new();
        for cancel_first in [true, false] {
            let ada = club.member("Ada").await;
            let a = club.buys(ada, 1_000_000).await;
            let x = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
            leave(&club, ada).await;
            club.clock().advance(Duration::from_mins(5));
            club.enrol(ada).await;
            club.buys(ada, 1_000_000).await;
            assert_eq!(club.points(ada).await, 100);
            if cancel_first {
                club.cancels(x).await;
                club.returns(a, 0).await;
            } else {
                club.returns(a, 0).await;
                club.cancels(x).await;
            }
            club.audit().await;
            seen.push((club.points(ada).await, ledger(&club, ada).await));
        }
        assert_eq!(seen[0].0, seen[1].0, "{seen:?}");
    })
    .await
    .unwrap();
}

/// Như trên với gộp hồ sơ: Bob rời, gộp vào Ada.
#[tokio::test]
async fn gop_nguoi_da_roi_tra_roi_huy() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"expiry_months": null})).await;
        let mut seen = Vec::new();
        for cancel_first in [true, false] {
            let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
            let a = club.buys(bob, 1_000_000).await;
            let x = club.places(bob, &[goods(1_000_000)], 100).await.unwrap();
            leave(&club, bob).await;
            club.buys(ada, 1_000_000).await;
            merge(&club, ada, bob).await;
            if cancel_first {
                club.cancels(x).await;
                club.returns(a, 0).await;
            } else {
                club.returns(a, 0).await;
                club.cancels(x).await;
            }
            club.audit().await;
            seen.push(club.points(ada).await);
        }
        assert_eq!(seen[0], seen[1], "{seen:?}");
    })
    .await
    .unwrap();
}

/// A, B hưởng 200, tiêu 100, hết hạn 100. A đảo tiền, B trả hàng, mua C, A trả lại tiền: phải bằng người mà A không hề bị đảo.
#[tokio::test]
async fn dao_tien_mua_moi_ghi_lai() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"expiry_months": 1})).await;
        let mut seen = Vec::new();
        for reversed in [false, true] {
            club.clock().set(at(OPENING));
            let ada = club.member("Ada").await;
            let a = club.buys(ada, 1_000_000).await;
            let b = club.buys(ada, 1_000_000).await;
            club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
            club.morning_of("2026-10-01").await;
            if reversed {
                pays(&club, a, false).await;
            }
            club.returns(b, 0).await;
            club.buys(ada, 1_000_000).await;
            if reversed {
                pays(&club, a, true).await;
            }
            club.audit().await;
            seen.push((club.points(ada).await, ledger(&club, ada).await));
        }
        assert_eq!(seen[0].0, seen[1].0, "{seen:?}");
    })
    .await
    .unwrap();
}

/// Điểm trả về vì đơn huỷ được gia hạn 30 ngày rồi hết hạn; đơn đã sinh ra nó trả hàng: "điểm đã hết hạn thì không đòi lại".
#[tokio::test]
async fn diem_gia_han_het_han_roi_doi() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"expiry_months": 1})).await;
        let ada = club.member("Ada").await;
        club.morning_of("2026-08-31").await;
        let a = club.buys(ada, 1_000_000).await;
        club.morning_of("2026-09-25").await;
        let x = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        club.cancels(x).await;
        assert_eq!(club.points(ada).await, 100);
        club.morning_of("2026-10-26").await;
        assert_eq!(club.points(ada).await, 0);
        club.returns(a, 0).await;
        club.audit().await;
        assert_eq!(club.points(ada).await, 0, "{:?}", ledger(&club, ada).await);
    })
    .await
    .unwrap();
}

/// Nợ 10 điểm × 1.000 đ = 10.000 đ; quy tắc mới 1 điểm = 10 đ. Mỗi lần có 1 điểm (10 đ) xoá được bao nhiêu nợ?
#[tokio::test]
async fn tra_no_tung_diem_le() {
    TestDatabase::run(async |test| {
        let club = first_rules(
            test,
            json!({"point_value_minor": 1_000, "earn_per_minor": 100_000, "expiry_months": null}),
        )
        .await;
        let ada = club.member("Ada").await;
        let a = club.buys(ada, 1_000_000).await;
        club.places(ada, &[goods(1_000_000)], 10).await.unwrap();
        club.returns(a, 0).await;
        assert_eq!(club.points(ada).await, -10);
        let mut body = rules(json!({"point_value_minor": 10, "earn_per_minor": 1_000}));
        body["starts_on"] = json!("2026-08-21");
        ok(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
        club.morning_of("2026-08-21").await;
        for _ in 0..10 {
            club.buys(ada, 1_000).await;
        }
        club.audit().await;
        let balance = club.points(ada).await;
        assert!(balance < 0, "10 điểm × 10 đ = 100 đ đã xoá hết 10.000 đ nợ: {balance}");
    })
    .await
    .unwrap();
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// Đi bừa với MỘT giá trị điểm, không cộng tay, không rời: huỷ mọi đơn thì số dư phải là 0. Dương: điểm không của đơn nào. Âm: nợ vô cớ.
async fn zero(test: &TestDatabase, seeds: std::ops::Range<u64>, leaving: bool, expiring: bool) {
    let months = if expiring { json!(1) } else { json!(null) };
    let club = first_rules(test, json!({"expiry_months": months, "tiers": []})).await;
    let mut bad = Vec::new();
    let mut day = club.day();
    for seed in seeds {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for _ in 0..5 {
            dice.roll(2);
        }
        let mut ada = club.member("Ada").await;
        let mut orders: Vec<Uuid> = Vec::new();
        let mut story = Vec::new();
        for _ in 0..14 {
            let order = if orders.is_empty() {
                None
            } else {
                let at = dice.roll(u64::try_from(orders.len()).unwrap());
                Some(orders[usize::try_from(at).unwrap()])
            };
            let number = |id: Uuid| orders.iter().position(|one| *one == id).unwrap();
            match (dice.roll(12), order) {
                (0..=2, _) => {
                    let id = club.buys(ada, 1_000_000).await;
                    story.push(format!("mua {}", orders.len()));
                    orders.push(id);
                }
                (3 | 4, _) => {
                    let lines = [goods(1_000_000)];
                    let most = club.price(ada, 0, &lines, true).await.unwrap();
                    let most = most.map_or(0, |one| one.usable);
                    let id = club.places(ada, &lines, most).await.unwrap();
                    club.told(id).await;
                    story.push(format!("dat {} bang {most}", orders.len()));
                    orders.push(id);
                }
                (5, Some(id)) => {
                    story.push(format!("huy {}", number(id)));
                    club.cancels(id).await;
                }
                (6 | 7, Some(id)) => {
                    story.push(format!("tra {}", number(id)));
                    club.returns(id, 0).await;
                }
                (8 | 9, Some(id)) => {
                    let paid = club.orders.get(id).paid;
                    story.push(format!("tien {} {}", number(id), !paid));
                    pays(&club, id, !paid).await;
                }
                (10, _) if expiring => {
                    let days = 5 + i64::try_from(dice.roll(35)).unwrap();
                    day = day.checked_add_days(days).unwrap();
                    story.push(format!("{days} ngay sau"));
                    club.morning_of(&day.format("%Y-%m-%d").to_string()).await;
                }
                (11, _) if leaving => {
                    if dice.roll(2) == 0 {
                        story.push("roi, vao lai".into());
                        leave(&club, ada).await;
                        club.enrol(ada).await;
                    } else {
                        let bob = club.member("Bob").await;
                        orders.push(club.buys(bob, 1_000_000).await);
                        story.push(format!("Bob mua {}", orders.len() - 1));
                        if dice.roll(2) == 0 {
                            story.push("Bob roi".into());
                            leave(&club, bob).await;
                        }
                        if dice.roll(2) == 0 {
                            story.push("gop Bob vao Ada".into());
                            merge(&club, ada, bob).await;
                        } else {
                            story.push("gop Ada vao Bob".into());
                            merge(&club, bob, ada).await;
                            ada = bob;
                        }
                    }
                }
                _ => {}
            }
        }
        for id in &orders {
            club.cancels(*id).await;
        }
        let points = club.points(ada).await;
        if points != 0 {
            bad.push(format!("seed {seed}: {points} sau [{}]", story.join("; ")));
        }
    }
    club.audit().await;
    assert!(bad.is_empty(), "{} ca sai:\n{}", bad.len(), bad.join("\n"));
}

#[tokio::test]
async fn khong_het_han_khong_roi() {
    TestDatabase::run(async |test| zero(test, 1..60, false, false).await).await.unwrap();
}

#[tokio::test]
async fn het_han() {
    TestDatabase::run(async |test| zero(test, 60..260, false, true).await).await.unwrap();
}

#[tokio::test]
async fn roi_gop() {
    TestDatabase::run(async |test| zero(test, 1..60, true, false).await).await.unwrap();
}

type Work = std::pin::Pin<Box<dyn Future<Output = String> + Send>>;

/// Hai hồ sơ: gộp, rời, vào lại, xoá, đặt cùng một đơn hai lần kèm lệnh bỏ, tin về đơn, việc đầu ngày: cùng lúc. Soát sổ, không lệnh nào ra 500.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moi_thu_cung_luc() {
    TestDatabase::run(async |test| {
        let club = Arc::new(club(test).await);
        let mut seen = BTreeMap::<String, usize>::new();
        for round in 0..40_u64 {
            let (ada, bob) = (club.member("Ada").await, club.member("Bob").await);
            club.gives(ada, 300).await;
            club.gives(bob, 300).await;
            let done = club.places(bob, &[goods(1_000_000)], 100).await.unwrap();
            club.orders.set(&club.here, club.orders.get(done).completed(Timestamp::now(), true));
            let gone = club.places(bob, &[goods(1_000_000)], 100).await.unwrap();
            club.orders.set(&club.here, club.orders.get(gone).cancelled());
            // Một lần đặt chưa gửi lệnh lấy điểm.
            let offer = club.price(bob, 100, &[goods(500_000)], false).await.unwrap().unwrap();
            let part = PurchasePart::new(Uuid::now_v7(), 490_000, Some(Vec::new()));
            let fresh = Purchase::new(Uuid::now_v7(), unit(&club.here), bob, VND, Timestamp::now());
            let fresh = fresh.with_parts(vec![part.paid_with_points(offer.used_minor, 0)]);
            if round == 5 {
                let spent = PointsSpent { points: 100, amount_minor: 10_000 };
                club.loyalty().open_order(&club.here, &fresh, Some(spent)).await.unwrap();
            }
            let mut works: Vec<Work> = Vec::new();
            for _ in 0..2 {
                for order in [done, gone] {
                    let club = club.clone();
                    works.push(Box::pin(async move {
                        let told = club.loyalty().order_changed(&club.here, order).await;
                        format!("told {:?}", told.map_err(|e| e.code().to_owned()))
                    }));
                }
                let (club, fresh) = (club.clone(), fresh.clone());
                works.push(Box::pin(async move {
                    let spent = PointsSpent { points: 100, amount_minor: 10_000 };
                    let made = club.loyalty().open_order(&club.here, &fresh, Some(spent)).await;
                    format!("open {:?}", made.map_err(|e| e.code().to_owned()))
                }));
            }
            if round % 2 == 0 {
                let (club, id) = (club.clone(), fresh.id);
                works.push(Box::pin(async move {
                    let made = club.loyalty().drop_order(&club.here, id).await;
                    format!("drop {:?}", made.map_err(|e| e.code().to_owned()))
                }));
            }
            let calls: Vec<(&str, String, Option<Value>)> = vec![
                ("DELETE", format!("/{bob}/membership"), None),
                ("POST", format!("/{bob}/membership"), Some(joins())),
                ("DELETE", format!("/{ada}/membership"), None),
                ("POST", format!("/{ada}/membership"), Some(joins())),
            ];
            for (method, uri, body) in calls {
                let club = club.clone();
                works.push(Box::pin(async move {
                    let answer = call(&club, method, &uri, "boss", body).await;
                    format!("{method} membership {} {}", answer.0.as_u16(), answer.1["code"])
                }));
            }
            let merging = club.clone();
            works.push(Box::pin(async move {
                let body = json!({"source_id": bob, "source_version": "*"});
                let sent = merging.post(&format!("{API}/{ada}/merge")).token("boss");
                let answer = sent.header("if-match", "*").json(body).send().await.unwrap();
                format!("merge {}", answer.status_code().as_u16())
            }));
            if round % 4 == 3 {
                let club = club.clone();
                works.push(Box::pin(async move {
                    let sent = club.delete(&format!("{API}/{ada}")).token("boss");
                    let answer = sent.header("if-match", "*").send().await.unwrap();
                    format!("delete {}", answer.status_code().as_u16())
                }));
            }
            if round % 3 == 0 {
                let club = club.clone();
                works.push(Box::pin(async move {
                    let done =
                        club.app.api::<dyn Loyalty>().unwrap().check_orders(&club.here).await;
                    format!("check {:?}", done.map_err(|e| e.code().to_owned()))
                }));
            }
            let turn = usize::try_from(round).unwrap() % works.len();
            works.rotate_left(turn);
            let mut dice = Dice(0x9e37_79b9_7f4a_7c15 ^ (round + 1));
            let tasks: Vec<_> = works
                .into_iter()
                .map(|work| {
                    let clock = club.clock().clone();
                    let wait = std::time::Duration::from_millis(dice.roll(60));
                    tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        clock.run(work).await
                    })
                })
                .collect();
            for task in tasks {
                *seen.entry(task.await.unwrap()).or_default() += 1;
            }
            club.told(done).await;
            club.told(gone).await;
            settle(&club.app).await;
            club.audit().await;
        }
        let bad: Vec<_> =
            seen.keys().filter(|one| one.contains(" 500") || one.contains("internal")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    })
    .await
    .unwrap();
}

/// Đặt hôm nay, mai huỷ, đặt lại: hạn chỉ dời được ba lần, rồi điểm hết hạn như của mọi người. Giữ đơn qua đêm không phải cách để điểm sống mãi.
#[tokio::test]
async fn dat_huy_qua_ngay_khong_giu_diem_song_mai() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"expiry_months": 1})).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 100).await;
        club.morning_of("2026-09-29").await;
        let mut seen = Vec::new();
        for day in ["2026-09-30", "2026-10-01", "2026-10-02", "2026-10-03", "2026-10-04"] {
            if club.points(ada).await == 0 {
                break;
            }
            let order = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
            club.morning_of(day).await;
            club.cancels(order).await;
            seen.push((day, club.points(ada).await));
        }
        // Dời sang 01/10, 02/10, 03/10; lần thứ tư thì hạn 03/10 đã qua là hết.
        let expected = [100, 100, 100, 100, 0];
        assert_eq!(
            seen.iter().map(|(_, points)| *points).collect::<Vec<_>>(),
            expected,
            "{seen:?}"
        );
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Đặt rồi tự huỷ không kéo dài được điểm; đơn giữ điểm qua hạn thì trả lại đúng số ngày điểm còn lúc đặt.
#[tokio::test]
async fn dat_roi_huy_khong_keo_dai_diem() {
    TestDatabase::run(async |test| {
        let club = first_rules(test, json!({"expiry_months": 1})).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 100).await;
        let until = async || text(&club.seen(ada).await["expiring_on"]);
        club.morning_of("2026-09-28").await;
        for _ in 0..3 {
            let order = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
            club.cancels(order).await;
            assert_eq!(until().await, "2026-09-30");
        }
        let order = club.places(ada, &[goods(1_000_000)], 100).await.unwrap();
        club.morning_of("2026-10-20").await;
        club.cancels(order).await;
        assert_eq!((club.points(ada).await, until().await.as_str()), (100, "2026-10-22"));
        club.morning_of("2026-10-23").await;
        assert_eq!(club.points(ada).await, 0);
        club.audit().await;
    })
    .await
    .unwrap();
}
