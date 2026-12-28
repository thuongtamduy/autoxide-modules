//! Gói của khách thuê bỏ module này: điểm và hạng không đem lại quyền lợi mới, việc của đơn đã đặt vẫn xong, và gói có lại thì sổ vẫn đúng.

use autoxide_testkit::FakePlans;

use super::*;
use crate::api::Customers;

#[tokio::test]
async fn goi_bo_module_roi_co_lai() {
    TestDatabase::run(async |test| {
        let plans = FakePlans::default();
        test.clock().set(at(OPENING));
        let app = builder(test).tenant("acme").plans(&plans).user_in("acme", "host", 7, &ALL);
        let mut club = Club::over(shop_of(app).await);
        club.clock().set(at(OPENING));
        let acme = club.tenant("acme").await.unwrap();
        club.go(&acme, "host");
        let rules = ok(&club, "POST", "/loyalty/versions", "host", Some(rules(json!({})))).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 100).await;
        let gold = &rules["tiers"][1]["tier_id"];
        let gold = json!({"tier_id": gold, "until": "2027-01-31", "note": "x"});
        ok(&club, "PUT", &format!("/{ada}/tier"), "host", Some(gold)).await;
        let customers = club.api::<dyn Customers>().unwrap();
        let known = async || customers.customers(&acme, &[ada]).await.unwrap()[&ada].clone();
        let list = Some(Uuid::from_u128(0x601d));
        let tiered = known().await;
        assert_eq!(tiered.reward_price_list_id(), list);
        let goods = [goods(1_000_000)];
        let looks =
            async |wanted: i64, preview: bool| club.price(ada, wanted, &goods, preview).await;
        assert_eq!(looks(0, true).await.unwrap().unwrap().balance, 100);
        // Hai đơn đã lấy điểm khi gói còn module: một đơn sẽ xong, một đơn sẽ bị huỷ.
        let done = club.places(ada, &goods, 10).await.unwrap();
        let cancelled = club.places(ada, &goods, 20).await.unwrap();
        // Một lần đặt đã xin giá mà chưa kịp lấy điểm.
        let promised = looks(30, false).await.unwrap();
        let eve = young_and_blocked(&club, &acme).await;
        let other = async || customers.customers(&acme, &[eve]).await.unwrap()[&eve].clone();
        let before = other().await;
        let group = before.group.as_ref().and_then(|group| group.price_list_id);
        assert!(before.blocked && group.is_some());
        assert_eq!(before.no_promotion_groups, ["beer"]);

        plans.set_modules(acme.id(), &["orders"]);
        assert!(looks(50, true).await.unwrap().is_none(), "không chào điểm");
        assert_eq!(looks(50, false).await.unwrap_err().code(), "customers.points_not_usable");
        let shown = known().await;
        assert_eq!((shown.tier.as_ref(), shown.price_list_id()), (None, None), "không giá hạng");
        assert_eq!(shown, crate::api::Customer { tier: None, ..tiered }, "chỉ mất hạng");
        assert_eq!(other().await, before, "nhóm, chặn bán, tuổi: như trước");
        let opened = club.opens(ada, &goods, promised).await.expect("điểm đã hứa thì vẫn lấy được");
        club.loyalty().drop_order(&acme, opened.id).await.unwrap();
        // Đơn mới không dùng điểm vẫn được ghi để tích.
        let fresh = club.places(ada, &[super::goods(100_000)], 0).await.unwrap();
        club.completes(fresh).await;
        club.completes(done).await;
        club.cancels(cancelled).await;

        plans.set_modules(acme.id(), &["customers", "orders"]);
        assert_eq!(known().await.reward_price_list_id(), list);
        // Đơn xong trong lúc đó vẫn tích điểm, hạng vàng gấp đôi: 999.000 đ (1.000 đ trả bằng điểm) × 2, làm tròn xuống một lần.
        assert_eq!(club.points(ada).await, 100 - 10 + 199 + 20);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Khách bị chặn, chưa đủ 18 tuổi, ở nhóm có bảng giá riêng.
async fn young_and_blocked(club: &Club, acme: &TenantContext) -> Uuid {
    let eve = customer(club, club.who, json!({"name": "Eve"})).await;
    let mut body = joins();
    body["birth_date"] = json!("2009-03-04");
    ok(club, "POST", &format!("/{eve}/membership"), club.who, Some(body)).await;
    let group = json!({"name": "Sỉ", "price_list_id": Uuid::from_u128(0x51), "org_id": root_of(acme.id()).as_uuid()});
    let group = text(&ok(club, "POST", "/groups", club.who, Some(group)).await["id"]);
    let add = json!({"add": [eve]});
    ok(club, "POST", &format!("/groups/{group}/members"), club.who, Some(add)).await;
    ok(club, "PATCH", &format!("/{eve}"), club.who, Some(json!({"status": "blocked"}))).await;
    uuid(&eve)
}
