//! Đúng giá ở ranh giới giờ, không phụ thuộc job; job chỉ ghi sổ.

use autoxide_kernel::time::Duration;

use super::*;

const TICK: Duration = Duration::from_micros(1);

#[tokio::test]
async fn tam_thoi_dung_gio_du_job_chua_chay() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        world.go(at(8, 5));
        let set = world
            .change(json!({
                "starts_at": at(9, 0), "ends_at": at(10, 0),
                "items": [{"variant_id": variant(&pan), "amount_minor": 70_000}],
            }))
            .await;
        assert_eq!(
            (&set[0]["before_minor"], &set[0]["plan"]["state"]),
            (&json!(100_000), &json!("scheduled"))
        );
        // Không chạy job lần nào: giá vẫn đúng tới micro giây. Giá gạch chờ sổ chốt.
        for (now, amount) in [
            (at(9, 0) - TICK, 100_000),
            (at(9, 0), 70_000),
            (at(10, 0) - TICK, 70_000),
            (at(10, 0), 100_000),
        ] {
            world.go(now);
            assert_eq!(world.pays(&pan, Some("b")).await, paid(amount, None), "{now}");
        }
        assert_eq!(world.history(&pan).await, [line("list", Some(100_000), at(8, 0))]);
        // Job chạy trễ cả hai mốc: ghi đúng lúc áp dụng, không đổi giá. Chạy lại: không ghi thêm.
        world.go(at(11, 0));
        world.work().await;
        world.work().await;
        let expected = [
            line("list", Some(100_000), at(8, 0)),
            line("temporary", Some(70_000), at(9, 0)),
            line("temporary", None, at(10, 0)),
        ];
        assert_eq!(world.history(&pan).await, expected);
        assert_eq!(world.pays(&pan, None).await, paid(100_000, None));
        let plans = ok(&world.app, "GET", "/price-plans?state=ended", None).await;
        assert_eq!(
            (plans.as_array().unwrap().len(), &plans[0]["before_minor"]),
            (1, &json!(100_000))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hen_gio_thanh_gia_niem_yet() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let uri = format!("/products/{}", id(&pan));
        let new = |amount: i64, hour: i8| {
            json!({"starts_at": at(hour, 0), "items": [{"variant_id": variant(&pan), "amount_minor": amount}]})
        };
        world.change(new(90_000, 9)).await;
        world.change(new(80_000, 10)).await;
        world.go(at(9, 0));
        assert_eq!(world.pays(&pan, Some("a1")).await.amount, 90_000);
        assert_eq!(ok(&world.app, "GET", &uri, None).await["version"], pan["version"]);
        world.work().await;
        // Sau khi ghi sổ: cùng giá, giá niêm yết và phiên bản của sản phẩm đổi theo.
        assert_eq!(world.pays(&pan, Some("a1")).await.amount, 90_000);
        let now = ok(&world.app, "GET", &uri, None).await;
        assert_eq!(now["variants"][0]["prices"][0]["amount_minor"], 90_000);
        assert_ne!(now["version"], pan["version"]);

        // Sửa tay sau mốc 10:00 mà job chưa kịp chạy: giá sửa tay thắng, và job chạy sau không đè lên nó.
        world.go(at(10, 30));
        assert_eq!(world.pays(&pan, None).await.amount, 80_000);
        let price = format!("{uri}/variants/{}/price", variant(&pan));
        ok(&world.app, "PUT", &price, Some(json!({"amount_minor": 95_000}))).await;
        assert_eq!(world.pays(&pan, None).await.amount, 95_000);
        world.work().await;
        assert_eq!(world.pays(&pan, None).await.amount, 95_000);
        let expected = [
            line("list", Some(100_000), at(8, 0)),
            line("list", Some(90_000), at(9, 0)),
            line("list", Some(80_000), at(10, 0)),
            line("list", Some(95_000), at(10, 30)),
        ];
        assert_eq!(world.history(&pan).await, expected);
        // Đã thành giá niêm yết rồi thì không dừng được.
        let plans = ok(&world.app, "GET", "/price-plans", None).await;
        let stop = json!({"ids": [plans[0]["id"]]});
        refused(&world.app, "POST", "/price-plans/stop", Some(stop), (409, "catalog.price_plan_over")).await;
    })
    .await
    .unwrap();
}

/// Giá gạch chỉ là giá người mua đã trả thật ngay trước đợt giảm.
#[tokio::test]
async fn gia_gach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, pan) = (&world.app, world.product("Chảo").await);
        let sale = |product: &Value, amount: i64, start: Option<Timestamp>, end: Timestamp| {
            json!({"starts_at": start, "ends_at": end, "items": [{"variant_id": variant(product), "amount_minor": amount}]})
        };
        world.go(at(9, 0));
        world.change(sale(&pan, 70_000, None, at(10, 0))).await;
        assert_eq!(world.pays(&pan, Some("a")).await, paid(70_000, Some(100_000)));
        // Đổi giá niêm yết giữa đợt: giá gạch vẫn là giá trước đợt, không phải số vừa gõ.
        world.go(at(9, 30));
        let price = format!("/products/{}/variants/{}/price", id(&pan), variant(&pan));
        ok(app, "PUT", &price, Some(json!({"amount_minor": 500_000}))).await;
        assert_eq!(world.pays(&pan, Some("a")).await, paid(70_000, Some(100_000)));
        // Đợt sau nối ngay đợt trước: giá trước nó là giá đợt trước.
        world.change(sale(&pan, 60_000, Some(at(10, 0)), at(11, 0))).await;
        world.go(at(10, 0));
        world.work().await;
        assert_eq!(world.pays(&pan, Some("a")).await, paid(60_000, Some(70_000)));
        // Đợt "giảm" cao hơn giá đang bán: không gạch.
        world.go(at(12, 0));
        assert_eq!(world.pays(&pan, None).await, paid(500_000, None));
        world.change(sale(&pan, 600_000, None, at(13, 0))).await;
        assert_eq!(world.pays(&pan, None).await, paid(600_000, None));

        // Hàng còn nháp, hay vừa mở bán cùng lúc: giá cũ chưa ai trả.
        let draft = ok(app, "POST", "/products", Some(simple("Nồi", "NOI"))).await;
        world.change(sale(&draft, 70_000, None, at(14, 0))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&draft)), None).await;
        world.go(at(12, 1));
        assert_eq!(world.pays(&draft, None).await, paid(70_000, None));
        // Ngừng bán rồi mở lại sau khi đợt bắt đầu mà job chưa chạy: lúc đợt bắt đầu hàng không bán.
        let cup = world.product("Cốc").await;
        let uri = format!("/products/{}", id(&cup));
        world.change(sale(&cup, 70_000, Some(at(12, 30)), at(14, 0))).await;
        ok(app, "POST", &format!("{uri}/stop-selling"), None).await;
        world.go(at(12, 40));
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
        assert_eq!(world.pays(&cup, None).await, paid(70_000, None));

        // Gõ tay: không nhận.
        for (method, uri, body) in [
            ("PUT", price, json!({"amount_minor": 1, "compare_at_minor": 2})),
            ("POST", "/products".to_owned(), {
                let mut body = simple("Gõ", "GO");
                body["variants"][0]["price"]["compare_at_minor"] = json!(200_000);
                body
            }),
        ] {
            let answer = refused(app, method, &uri, Some(body), (422, "validation_failed")).await;
            assert_eq!(crate::tests::problems(&answer), ["price.compare_at_minor:not_allowed"]);
        }
    })
    .await
    .unwrap();
}

/// CDN không giữ trang quá lúc giá đổi, cả khi đợt giá chưa bắt đầu.
#[tokio::test]
async fn cache_cong_khai_dung_o_ranh_gioi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let kept = async |uri: &str| {
            let answer =
                world.app.get(&format!("/api/v1/catalog/public{uri}")).send().await.unwrap();
            let header = answer.header("cache-control").to_owned();
            let seconds = header.split("s-maxage=").nth(1).and_then(|rest| rest.split(',').next());
            seconds.map(|one| one.trim().parse::<u64>().unwrap())
        };
        let usual = kept("/products?locale=vi").await;
        world
            .change(json!({
                "starts_at": at(9, 0), "ends_at": at(10, 0),
                "items": [{"variant_id": variant(&pan), "amount_minor": 70_000}],
            }))
            .await;
        for (now, left) in
            [(at(9, 0) - Duration::from_secs(5), 5), (at(10, 0) - Duration::from_secs(3), 3)]
        {
            world.go(now);
            for uri in
                ["/products?locale=vi", "/products/chao?locale=vi", "/resolve?path=/san-pham/chao"]
            {
                assert_eq!(kept(uri).await, usual.map(|usual| usual.min(left)), "{now} {uri}");
            }
        }
        assert!(usual.is_some_and(|usual| usual > 5), "{usual:?}");
    })
    .await
    .unwrap();
}

/// Mốc hẹn rơi vào GIỮA một lệnh sửa giá: lệnh dùng một giờ duy nhất nên job chạy sau không đổi giá người mua trả.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moc_gio_roi_vao_giua_lenh_sua() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let price = format!("/products/{}/variants/{}/price", id(&pan), variant(&pan));
        for round in 0..40_i64 {
            let edge = at(9, 0) + Duration::from_mins(round * 5);
            world.go(edge - Duration::from_secs(60));
            let item = json!({"variant_id": variant(&pan), "amount_minor": 50_000 + round});
            world.change(json!({"starts_at": edge, "items": [item]})).await;
            world.go(edge - Duration::from_millis(1));
            let typed = Some(json!({"amount_minor": 120_000 + round}));
            let wait = std::time::Duration::from_micros(500 * u64::try_from(round).unwrap());
            let (put, ()) =
                tokio::join!(send(&world.app, "ada", "PUT", &price, "*", typed), async {
                    tokio::time::sleep(wait).await;
                    world.go(edge + Duration::from_millis(1));
                });
            assert!(put.0.is_success(), "{}", put.1);
            let before = world.pays(&pan, None).await.amount;
            world.work().await;
            assert_eq!(world.pays(&pan, None).await.amount, before, "vòng {round}");
            let lines = world.history(&pan).await;
            let times = lines.iter().map(|line| Timestamp::parse_rfc3339(&line.2).unwrap());
            let times: Vec<Timestamp> = times.collect();
            assert!(times.is_sorted(), "{times:?}");
        }
    })
    .await
    .unwrap();
}

/// Giá vừa lên theo lịch mà job chưa chạy: ai còn cầm phiên bản cũ nhận 412, đọc lại thì thấy giá mới.
#[tokio::test]
async fn phien_ban_cu_khi_job_tre() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Chảo").await;
        let item = json!({"variant_id": variant(&pan), "amount_minor": 80_000});
        world.change(json!({"starts_at": at(9, 0), "items": [item]})).await;
        world.go(at(9, 1));
        let uri = format!("/products/{}", id(&pan));
        let price = format!("{uri}/variants/{}/price", variant(&pan));
        let old = pan["version"].as_str().unwrap();
        let typed = Some(json!({"amount_minor": 99_000}));
        let (status, _) = send(&world.app, "ada", "PUT", &price, old, typed.clone()).await;
        assert_eq!(status.as_u16(), 412);
        let now = ok(&world.app, "GET", &uri, None).await;
        assert_eq!(now["variants"][0]["prices"][0]["amount_minor"], 80_000);
        let version = now["version"].as_str().unwrap();
        let (status, _) = send(&world.app, "ada", "PUT", &price, version, typed).await;
        assert_eq!(status.as_u16(), 200);
    })
    .await
    .unwrap();
}

/// Bỏ giá niêm yết khi còn giá hẹn: tới giờ thì giá hẹn bị huỷ, sổ không ghi giá chưa từng có.
#[tokio::test]
async fn gia_hen_khi_da_bo_gia_niem_yet() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let draft = ok(app, "POST", "/products", Some(simple("Nồi", "NOI"))).await;
        let item = json!({"variant_id": variant(&draft), "amount_minor": 80_000});
        world.change(json!({"starts_at": at(9, 0), "items": [item]})).await;
        let price = format!("/products/{}/variants/{}/price", id(&draft), variant(&draft));
        ok(app, "DELETE", &price, None).await;
        world.go(at(9, 1));
        world.work().await;
        let expected = [line("list", Some(100_000), at(8, 0)), line("list", None, at(8, 0))];
        assert_eq!(world.history(&draft).await, expected);
        let plans = ok(app, "GET", "/price-plans", None).await;
        assert_eq!(plans[0]["state"], "cancelled");
    })
    .await
    .unwrap();
}

/// Giá gạch không dựng lên được: nâng giá một phút trước đợt, hay hiện giá mà nơi bán đó chưa từng thu.
#[tokio::test]
async fn gia_gach_khong_dung_len_duoc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (cup, pan) = (world.product("Cốc").await, world.product("Chảo").await);
        let sale = |product: &Value, amount: i64, from: Option<Timestamp>, to: Timestamp| {
            json!({"starts_at": from, "ends_at": to, "items": [{"variant_id": variant(product), "amount_minor": amount}]})
        };
        world.change(sale(&cup, 900_000, Some(at(8, 30)), at(8, 31))).await;
        world.change(sale(&cup, 99_000, Some(at(8, 31)), at(12, 0))).await;
        let item = json!({"variant_id": variant(&pan), "amount_minor": 60_000});
        let own = json!({"org_id": world.tree.a1.as_uuid(), "items": [item]});
        let own = world.change(own).await;
        world.go(at(9, 0));
        world.work().await;
        assert_eq!(world.pays(&cup, None).await, paid(99_000, None));
        // Giá niêm yết đổi trong lúc giá tạm che nó: chưa ai trả số mới, nên không gạch được.
        let hat = world.product("Mũ").await;
        world.change(sale(&hat, 120_000, None, at(10, 0))).await;
        let item = json!({"variant_id": variant(&hat), "amount_minor": 110_000});
        world.go(at(9, 1));
        world.change(json!({"items": [item]})).await;
        world.change(sale(&hat, 99_000, Some(at(10, 0)), at(11, 0))).await;
        world.go(at(10, 0));
        world.work().await;
        assert_eq!(world.pays(&hat, None).await, paid(99_000, None));
        world.go(at(10, 1));
        // A1 đang bán 60.000 lúc cả khách giảm còn 70.000; rồi A1 bỏ giá riêng: ở đó 70.000 là tăng, không phải giảm.
        world.change(sale(&pan, 70_000, None, at(12, 0))).await;
        world.go(at(10, 30));
        ok(&world.app, "POST", "/price-plans/stop", Some(json!({"ids": [own[0]["plan"]["id"]]}))).await;
        assert_eq!(world.pays(&pan, Some("a1")).await, paid(70_000, None));
        assert_eq!(world.pays(&pan, Some("a")).await, paid(70_000, Some(100_000)));
    })
    .await
    .unwrap();
}
