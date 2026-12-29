//! Hai người đổi giá, đổi hàng loạt chồng lên sửa tay, job chạy hai lần cùng lúc: không mất lượt nào, sổ không ghi trùng.

use std::collections::BTreeMap;

use super::*;

/// Chạy cùng lúc hai lệnh `POST` của `ada`; trả mã HTTP đã sắp.
async fn race(world: &World, one: (&str, Value), two: (&str, Value)) -> [u16; 2] {
    let run = async |(uri, body): (&str, Value)| {
        send(&world.app, "ada", "POST", uri, "*", Some(body)).await.0.as_u16()
    };
    let (one, two) = tokio::join!(run(one), run(two));
    let mut codes = [one, two];
    codes.sort_unstable();
    codes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cong_tien_cung_luc_khong_mat_luot() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (one, two) = (world.product("Một").await, world.product("Hai").await);
        let price = format!("/products/{}/variants/{}/price", id(&one), variant(&one));
        let mut expected = 100_000;
        for round in 0..6 {
            // Hai lô cùng cộng vào hai món, gửi ngược thứ tự: không kẹt khoá, không mất lượt.
            let add = |items: [&Value; 2]| {
                let items =
                    items.map(|one| json!({"variant_id": variant(one), "change_minor": 1_000}));
                ("/price-changes", json!({"items": items}))
            };
            assert_eq!(
                race(&world, add([&one, &two]), add([&two, &one])).await,
                [200, 200],
                "{round}"
            );
            expected += 2_000;
            for product in [&one, &two] {
                assert_eq!(world.pays(product, None).await.amount, expected, "{round}");
            }
        }
        for round in 0..6 {
            // Lô cộng tiền chồng lên sửa tay: hoặc cộng vào giá vừa sửa, hoặc bị sửa đè. Không có kết quả thứ ba.
            let before = world.pays(&one, None).await.amount;
            let typed = json!({"amount_minor": 300_000 + round});
            let add = json!({"items": [{"variant_id": variant(&one), "change_minor": 7}]});
            let (typed, added) = tokio::join!(
                send(&world.app, "ada", "PUT", &price, "*", Some(typed)),
                send(&world.app, "ada", "POST", "/price-changes", "*", Some(add)),
            );
            assert!(typed.0.is_success() && added.0.is_success(), "{typed:?} {added:?}");
            let read = added.1["data"]["changes"][0]["before_minor"].as_i64().unwrap();
            let now = world.pays(&one, None).await.amount;
            assert!(
                (read == before && now == 300_000 + round)
                    || (read == 300_000 + round && now == read + 7),
                "đọc {read}, trước {before}, nay {now}"
            );
            // Sổ nối nhau: dòng cuối là giá đang bán.
            assert_eq!(world.history(&one).await.last().unwrap().1, Some(now));
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_dat_cung_dung() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let org = world.tree.a.as_uuid();
        for round in 0..6 {
            let hour = 9 + round;
            // Hai đợt chồng giờ: đúng một đợt được.
            let sale = |amount: i64| {
                let item = json!({"variant_id": variant(&pan), "amount_minor": amount});
                ("/price-changes", json!({"org_id": org, "starts_at": at(hour, 0), "ends_at": at(hour, 30), "items": [item]}))
            };
            assert_eq!(race(&world, sale(70_000), sale(60_000)).await, [200, 409]);
            let plans = ok(&world.app, "GET", "/price-plans?state=scheduled", None).await;
            assert_eq!(plans.as_array().unwrap().len(), 1);
            // Hai người cùng dừng nó: một người được, người kia biết là đã dừng.
            let stop = ("/price-plans/stop", json!({"ids": [plans[0]["id"]]}));
            assert_eq!(race(&world, stop.clone(), stop).await, [200, 409]);
            // Hai người cùng đặt giá riêng của cửa hàng: cả hai được, chỉ một giá còn hiệu lực.
            let own = |amount: i64| {
                let item = json!({"variant_id": variant(&pan), "amount_minor": amount});
                ("/price-changes", json!({"org_id": org, "items": [item]}))
            };
            assert_eq!(race(&world, own(91_000 + i64::from(round)), own(92_000)).await, [200, 200]);
            let active = ok(&world.app, "GET", "/price-plans?state=active", None).await;
            assert_eq!(active.as_array().unwrap().len(), 1, "{active}");
            let now = world.pays(&pan, Some("a")).await.amount;
            assert_eq!(active[0]["amount_minor"], now);
        }
    })
    .await
    .unwrap();
}

/// Nhiều worker cùng ghi sổ, cùng lúc người dùng sửa giá: mỗi mốc ghi đúng một dòng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn job_chay_hai_lan() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let service = service();
        let tenant = world.app.default_tenant();
        for round in 0..6 {
            let hour = 9 + round;
            let item =
                json!({"variant_id": variant(&pan), "amount_minor": 50_000 + i64::from(round)});
            world
                .change(json!({"starts_at": at(hour, 0), "ends_at": at(hour, 10), "items": [item]}))
                .await;
            let item =
                json!({"variant_id": variant(&pan), "amount_minor": 90_000 + i64::from(round)});
            world.change(json!({"starts_at": at(hour, 5), "items": [item]})).await;
            let before = world.history(&pan).await.len();
            world.go(at(hour, 20));
            let add = json!({"items": [{"variant_id": variant(&pan), "change_minor": 1}]});
            let (one, two, added) = tokio::join!(
                async { service.settle_due(&tenant, 10, &mut BTreeMap::new()).await },
                async { service.settle_due(&tenant, 10, &mut BTreeMap::new()).await },
                send(&world.app, "ada", "POST", "/price-changes", "*", Some(add)),
            );
            one.unwrap();
            two.unwrap();
            assert!(added.0.is_success(), "{}", added.1);
            let amount = 90_000 + i64::from(round);
            let expected = [
                line("temporary", Some(50_000 + i64::from(round)), at(hour, 0)),
                line("list", Some(amount), at(hour, 5)),
                line("temporary", None, at(hour, 10)),
                line("list", Some(amount + 1), at(hour, 20)),
            ];
            assert_eq!(world.history(&pan).await[before..], expected, "{round}");
            assert_eq!(world.pays(&pan, None).await.amount, amount + 1);
            // Job thật chạy sau cũng không ghi thêm.
            world.work().await;
            assert_eq!(world.history(&pan).await.len(), before + 4);
        }
    })
    .await
    .unwrap();
}
