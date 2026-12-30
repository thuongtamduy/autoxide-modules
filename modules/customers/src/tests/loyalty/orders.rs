//! Điểm và đơn: đổi, trả, tích, đòi lại; tin tới muộn, tới hai lần; hạn mức của luật; hết hạn.

use super::*;

#[tokio::test]
async fn doi_diem_roi_huy_thi_tra_lai() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 1_000).await;
        let offer = club.price(ada, 300, &[goods(100_000)], true).await.unwrap().unwrap();
        assert_eq!((offer.balance, offer.usable, offer.usable_minor), (1_000, 500, 50_000));
        assert_eq!(
            (offer.used, offer.used_minor, offer.lines.clone()),
            (300, 30_000, vec![(0, 30_000)])
        );
        assert_eq!((offer.label.as_str(), offer.problem), ("Hội bạn Ada", None));
        let order = club.places(ada, &[goods(100_000)], 300).await.unwrap();
        assert_eq!(club.points(ada).await, 700);
        club.told(order).await;
        club.cancels(order).await;
        club.cancels(order).await;
        assert_eq!(club.points(ada).await, 1_000);
        // Đã huỷ là hết: tin cũ tới muộn không lấy lại, không tích.
        club.completes(order).await;
        assert_eq!(club.points(ada).await, 1_000);
        assert_eq!(
            ledger(&club, ada).await,
            lines(&[("adjust", 1_000), ("spend", -300), ("refund", 300)])
        );
        club.audit().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tich_khi_hoan_tat_doi_lai_khi_tra_hang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let order = club.places(ada, &[goods(155_000), goods(49_999)], 0).await.unwrap();
        club.told(order).await;
        assert_eq!(club.points(ada).await, 0, "not completed yet");
        club.completes(order).await;
        club.completes(order).await;
        assert_eq!(club.points(ada).await, 20);
        club.returns(order, 1).await;
        assert_eq!(club.points(ada).await, 15);
        // Khoản tiền bị đảo: đơn không còn trả đủ, trả lại đủ thì được lại.
        club.turns(order, |mut purchase| {
            purchase.paid = false;
            purchase
        })
        .await;
        assert_eq!(club.points(ada).await, 0);
        club.turns(order, |mut purchase| {
            purchase.paid = true;
            purchase
        })
        .await;
        assert_eq!(club.points(ada).await, 15);
        club.returns(order, 0).await;
        assert_eq!(club.points(ada).await, 0);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Trả một phần đơn đã đổi điểm: đúng phần điểm của món đó quay về, và cộng mọi lần trả lại đúng bằng số đã dùng.
#[tokio::test]
async fn tra_hang_thi_diem_da_doi_ve_theo_mon() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 1_000).await;
        // Món đầu đang giảm nửa giá nên không còn chỗ: cả 300 điểm nằm ở món sau.
        let order =
            club.places(ada, &[(50_000, 100_000, vec![]), goods(100_000)], 300).await.unwrap();
        club.completes(order).await;
        // Trả 50.000 + 70.000: 12 điểm.
        assert_eq!(club.points(ada).await, 712);
        club.returns(order, 0).await;
        assert_eq!(club.points(ada).await, 707, "the first item was not paid with points");
        club.returns(order, 1).await;
        assert_eq!(club.points(ada).await, 1_000);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Tiêu điểm của một đơn rồi trả đơn đó: nợ, điểm sau bù nợ trước, và còn nợ thì chưa dùng được điểm.
#[tokio::test]
async fn no_diem_bu_bang_diem_sau() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let first = club.buys(ada, 1_000_000).await;
        club.places(ada, &[goods(100_000)], 100).await.unwrap();
        club.returns(first, 0).await;
        assert_eq!(club.points(ada).await, -100);
        let offer = club.price(ada, 0, &[goods(100_000)], true).await.unwrap().unwrap();
        assert_eq!((offer.balance, offer.usable, offer.problem), (-100, 0, Some("no_points")));
        club.buys(ada, 700_000).await;
        assert_eq!(club.points(ada).await, -30);
        club.buys(ada, 500_000).await;
        assert_eq!(club.points(ada).await, 20);
        assert_eq!(club.price(ada, 20, &[goods(100_000)], false).await.unwrap().unwrap().used, 20);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Luật: rượu không tích điểm, không trả bằng điểm; mọi khuyến mại cộng lại không quá nửa giá mỗi món.
#[tokio::test]
async fn han_muc_cua_luat() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 10_000).await;
        let wine: Goods = (1_000_000, 1_000_000, vec!["label-07".to_owned()]);
        let only = club.price(ada, 100, std::slice::from_ref(&wine), true).await.unwrap().unwrap();
        assert_eq!((only.usable, only.problem), (0, Some("not_for_these_goods")));
        let refused = club.price(ada, 100, std::slice::from_ref(&wine), false).await.unwrap_err();
        assert_eq!(refused.code(), "customers.points_not_usable");
        // Món đang giảm 30%: điểm lấy thêm nhiều nhất 20% giá cũ. Trần cả đơn là nửa tiền hàng được khuyến mại.
        let mixed = [wine, (70_000, 100_000, vec![]), goods(100_000)];
        let offer = club.price(ada, 10_000, &mixed, true).await.unwrap().unwrap();
        assert_eq!((offer.usable_minor, offer.lines), (70_000, vec![(1, 20_000), (2, 50_000)]));
        let order = club.places(ada, &mixed, 700).await.unwrap();
        club.completes(order).await;
        // Chỉ 50.000 + 50.000 được tích điểm, không tính rượu.
        assert_eq!(club.points(ada).await, 10_000 - 700 + 10);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Lệnh bỏ có thể tới trước lệnh lấy của cùng một lần đặt; và máy chủ dừng giữa chừng thì điểm về sau một giờ.
#[tokio::test]
async fn lan_dat_dut_giua_chung() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let tenant = club.default_tenant();
        let ada = club.member("Ada").await;
        club.gives(ada, 500).await;
        let (loyalty, id) = (club.loyalty(), Uuid::now_v7());
        loyalty.drop_order(&tenant, id).await.unwrap();
        loyalty.drop_order(&tenant, id).await.unwrap();
        let purchase = Purchase::new(id, unit(&tenant), ada, VND, Timestamp::now());
        let spent = Some(PointsSpent { points: 100, amount_minor: 10_000 });
        let late = loyalty.open_order(&tenant, &purchase, spent).await.unwrap_err();
        assert_eq!(late.code(), "customers.points_changed");
        assert_eq!(club.points(ada).await, 500);
        // Đã lấy, `orders` không bao giờ biết đơn này.
        let lost = Uuid::now_v7();
        let purchase = Purchase { id: lost, ..purchase };
        loyalty.open_order(&tenant, &purchase, spent).await.unwrap();
        loyalty.open_order(&tenant, &purchase, spent).await.unwrap();
        assert_eq!(club.points(ada).await, 400);
        club.reconcile().await;
        assert_eq!(club.points(ada).await, 400, "it may still be under way");
        club.clock().advance(Duration::from_mins(61));
        club.reconcile().await;
        assert_eq!(club.points(ada).await, 500);
        // Đã bỏ thì lệnh lấy tới sau bị từ chối.
        assert!(loyalty.open_order(&tenant, &purchase, spent).await.is_err());
        // Sai số tiền: không lấy gì.
        let wrong = Purchase { id: Uuid::now_v7(), ..purchase };
        let spent = Some(PointsSpent { points: 100, amount_minor: 9_999 });
        assert!(loyalty.open_order(&tenant, &wrong, spent).await.is_err());
        // Đơn thành thật dù điểm đã trả: lấy lại, thành nợ cũng lấy.
        club.gives(ada, -450).await;
        let real = Purchase::new(lost, unit(&tenant), ada, VND, Timestamp::now());
        club.orders.set(&tenant, real);
        club.told(lost).await;
        assert_eq!(club.points(ada).await, -50);
        club.audit().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_han_cuoi_thang() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let first = club.buys(ada, 1_000_000).await;
        let spent = club.places(ada, &[goods(100_000)], 30).await.unwrap();
        let seen = club.seen(ada).await;
        assert_eq!((&seen["points"], &seen["expiring_on"]), (&json!(70), &json!("2027-08-31")));
        club.morning_of("2027-08-31").await;
        assert_eq!(club.points(ada).await, 70, "the last day still counts");
        // Qua ngày: chưa chạy việc đầu ngày thì cũng không dùng được nữa.
        club.clock().set(at("2027-08-31T17:01:00Z"));
        assert_eq!(club.points(ada).await, 0);
        assert!(club.price(ada, 10, &[goods(100_000)], false).await.is_err());
        club.start_day().await;
        assert_eq!(ledger(&club, ada).await.last().unwrap(), &("expire".to_owned(), -70));
        // Trả món đã sinh ra 100 điểm: 70 đã hết hạn thì thôi, 30 đã tiêu thì nợ.
        club.returns(first, 0).await;
        assert_eq!(club.points(ada).await, -30);
        // Đơn đã tiêu 30 điểm bị huỷ sau khi điểm hết hạn: điểm về, dùng được thêm 30 ngày; bù hết nợ.
        club.cancels(spent).await;
        assert_eq!(club.points(ada).await, 0);
        club.gives(ada, 50).await;
        let next = club.places(ada, &[goods(100_000)], 50).await.unwrap();
        club.morning_of("2028-10-02").await;
        club.cancels(next).await;
        let seen = club.seen(ada).await;
        assert_eq!((&seen["points"], &seen["expiring_on"]), (&json!(50), &json!("2028-11-01")));
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Đơn trả bớt rồi trả đủ tiền sau khi điểm đã hết hạn: điểm đã hết hạn không sống lại.
#[tokio::test]
async fn diem_het_han_khong_song_lai() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let order = club.buys(ada, 1_000_000).await;
        club.morning_of("2027-09-01").await;
        for paid in [false, true, false, true] {
            club.turns(order, |mut purchase| {
                purchase.paid = paid;
                purchase
            })
            .await;
            assert_eq!(club.points(ada).await, 0, "paid: {paid}");
            club.audit().await;
        }
    })
    .await
    .unwrap();
}

/// Như trên, nhưng một phần điểm của đơn đã được tiêu trước khi phần còn lại hết hạn: qua mấy lần đảo tiền vẫn chỉ đòi đúng phần đã tiêu.
#[tokio::test]
async fn dao_tien_nhieu_lan_sau_khi_het_han() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        let order = club.buys(ada, 1_000_000).await;
        club.places(ada, &[goods(100_000)], 30).await.unwrap();
        club.morning_of("2027-09-01").await;
        for (paid, expected) in [(false, -30), (true, 0), (false, -30), (true, 0)] {
            club.turns(order, |mut purchase| {
                purchase.paid = paid;
                purchase
            })
            .await;
            assert_eq!(club.points(ada).await, expected, "paid: {paid}");
            club.audit().await;
        }
    })
    .await
    .unwrap();
}

/// Đơn của người không tham gia, khách không có thật, tiền tệ khác: không ghi gì, và không cản việc đặt hàng.
#[tokio::test]
async fn nguoi_ngoai_khong_ghi_gi() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let bob = uuid(&customer(&club, "boss", json!({"name": "Bob"})).await);
        for who in [bob, Uuid::now_v7()] {
            assert_eq!(club.price(who, 5, &[goods(100_000)], true).await.unwrap(), None);
            assert!(club.price(who, 5, &[goods(100_000)], false).await.is_err());
            club.buys(who, 1_000_000).await;
        }
        let tenant = club.default_tenant();
        assert_eq!(tenant.db().read_latest().find::<PointsOrder>().count().await.unwrap(), 0);
        // Tham gia sau lúc đặt: đơn cũ không tính.
        let before = club.places(bob, &[goods(1_000_000)], 0).await.unwrap();
        club.enrol(bob).await;
        club.completes(before).await;
        assert_eq!(club.points(bob).await, 0);
        let ada = club.member("Ada").await;
        club.gives(ada, 100).await;
        let abroad = [PointsLine::new(1_000, 1_000, vec![])];
        let query =
            PointsQuery::new(ada, Currency::parse("USD").unwrap(), 0, &abroad).looking(true);
        let offer = club.loyalty().price_points(&tenant, query).await.unwrap().unwrap();
        assert_eq!((offer.usable, offer.problem), (0, Some("turned_off")));
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Số điểm tối thiểu của một đơn, và tắt hẳn việc đổi điểm.
#[tokio::test]
async fn toi_thieu_va_tat_doi_diem() {
    TestDatabase::run(async |test| {
        let club = open(test).await;
        let body = rules(json!({"min_redeem_points": 50}));
        ok(&club, "POST", "/loyalty/versions", "boss", Some(body)).await;
        let off = rules(json!({"starts_on": "2026-09-01", "max_redeem_percent": 0}));
        ok(&club, "POST", "/loyalty/versions", "boss", Some(off)).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 200).await;
        let few = club.price(ada, 49, &[goods(100_000)], true).await.unwrap().unwrap();
        assert_eq!((few.used, few.usable, few.problem), (0, 200, Some("below_minimum")));
        assert!(club.price(ada, 49, &[goods(100_000)], false).await.is_err());
        // Đơn nhỏ chỉ nhận được 49 điểm: không dùng được điểm nào.
        let small = club.price(ada, 0, &[goods(9_900)], true).await.unwrap().unwrap();
        assert_eq!((small.usable, small.problem), (0, Some("below_minimum")));
        club.places(ada, &[goods(100_000)], 50).await.unwrap();
        club.morning_of("2026-09-01").await;
        let off = club.price(ada, 0, &[goods(100_000)], true).await.unwrap().unwrap();
        assert_eq!((off.usable, off.problem), (0, Some("turned_off")));
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Đơn đặt lúc module này bị tắt thì chưa có trong sổ: `orders` báo là mọi đơn được khớp lại. Đơn từ trước khi người mua tham gia thì không tính.
#[tokio::test]
async fn don_dat_luc_module_tat() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = uuid(&customer(&club, "boss", json!({"name": "Ada"})).await);
        let unseen = |amount: i64| {
            let order = Purchase::new(Uuid::now_v7(), unit(&club.here), ada, VND, Timestamp::now());
            let part = PurchasePart::new(Uuid::now_v7(), amount, Some(Vec::new()));
            order.with_parts(vec![part]).completed(Timestamp::now(), true)
        };
        club.orders.set(&club.here, unseen(5_000_000));
        club.clock().advance(Duration::from_mins(1));
        club.enrol(ada).await;
        club.clock().advance(Duration::from_mins(1));
        club.orders.set(&club.here, unseen(1_000_000));
        club.start_day().await;
        assert_eq!(club.points(ada).await, 0, "không ai báo thì sổ không biết đơn này");
        for _ in 0..2 {
            club.loyalty().check_orders(&club.here).await.unwrap();
            settle(&club).await;
            assert_eq!(club.points(ada).await, 100);
        }
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Đơn đã có thật mà `orders` không trả lời về nó nữa: điểm đã dùng giữ nguyên, không trả lại.
#[tokio::test]
async fn khong_thay_don_thi_giu_nguyen() {
    TestDatabase::run(async |test| {
        let club = club(test).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 200).await;
        let order = club.places(ada, &[goods(100_000)], 50).await.unwrap();
        club.told(order).await;
        club.orders.forgets(order);
        for day in ["2026-08-22", "2026-08-25"] {
            club.morning_of(day).await;
            club.reconcile().await;
            club.told(order).await;
            assert_eq!(club.points(ada).await, 150);
        }
        club.audit().await;
    })
    .await
    .unwrap();
}
