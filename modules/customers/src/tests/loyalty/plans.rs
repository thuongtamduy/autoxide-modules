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
        assert_eq!(known().await.reward_price_list_id(), list);
        let goods = [goods(1_000_000)];
        let looks =
            async |wanted: i64, preview: bool| club.price(ada, wanted, &goods, preview).await;
        assert_eq!(looks(0, true).await.unwrap().unwrap().balance, 100);
        // Hai đơn đã lấy điểm khi gói còn module: một đơn sẽ xong, một đơn sẽ bị huỷ.
        let done = club.places(ada, &goods, 10).await.unwrap();
        let cancelled = club.places(ada, &goods, 20).await.unwrap();

        plans.set_modules(acme.id(), &["orders"]);
        assert!(looks(50, true).await.unwrap().is_none(), "không chào điểm");
        assert_eq!(looks(50, false).await.unwrap_err().code(), "customers.points_not_usable");
        let shown = known().await;
        assert_eq!((shown.tier.as_ref(), shown.price_list_id()), (None, None), "không giá hạng");
        club.completes(done).await;
        club.cancels(cancelled).await;

        plans.set_modules(acme.id(), &["customers", "orders"]);
        assert_eq!(known().await.reward_price_list_id(), list);
        // Đơn xong trong lúc đó vẫn tích điểm, hạng vàng gấp đôi: 999.000 đ (1.000 đ trả bằng điểm) × 2, làm tròn xuống một lần.
        assert_eq!(club.points(ada).await, 100 - 10 + 199);
        club.audit().await;
    })
    .await
    .unwrap();
}
