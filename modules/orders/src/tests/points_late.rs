//! Việc về điểm tới muộn: trả hàng của đơn đã bỏ tên người mua, tiền đảo khi điểm đã hết hạn, lần báo điểm hỏng rồi báo lại. Đi bừa thì ở `points_random.rs`.

use super::random::earth;
use super::*;

/// Đơn hoàn tất đã lâu, dữ liệu người mua trên đơn đã xoá theo email, rồi trả hàng. `erased = false` để so.
#[tokio::test]
async fn don_da_bo_ten_roi_tra_hang() {
    let mut seen = Vec::new();
    for erased in [false, true] {
        TestDatabase::run(async |test| {
            use autoxide_kernel::privacy::{Subject, SubjectData as _};
            let earth = earth(test).await;
            let ada = earth.member("Ada", earth.tree.root, 1_000).await;
            let order = earth.places(earth.tree.a, &ada, 1, 200).await;
            earth.settle(&id(&order), &["confirm", "ship", "deliver", "pay", "complete"]).await;
            drain(&earth.app).await;
            if erased {
                let who = Subject::Email("ada@example.com".into());
                crate::people::People.erase(&earth.acme().await, &who).await.unwrap();
            }
            pass(&earth.app, Duration::from_days(60)).await;
            earth.settle(&id(&order), &["return"]).await;
            drain(&earth.app).await;
            pass(&earth.app, Duration::from_days(1)).await;
            seen.push(points(&earth.app, "acme", &ada).await);
        })
        .await
        .unwrap();
    }
    assert_eq!(seen, [1_000, 1_000], "(không xoá, có xoá)");
}

/// Đảo khoản tiền, ngăn điểm hết hạn, ghi lại khoản tiền, rồi trả hàng: đơn đã trả hết mà điểm của nó còn dùng được.
#[tokio::test]
async fn dao_tien_qua_han_roi_tra() {
    TestDatabase::run(async |test| {
        let earth = earth(test).await;
        let tomorrow = (vietnam_day().parse::<autoxide_kernel::time::Date>().unwrap())
            .checked_add_days(1)
            .unwrap();
        let mut body = rules(&tomorrow.format("%Y-%m-%d").to_string());
        body["expiry_months"] = json!(1);
        body["worse_reason"] = json!("Bất khả kháng");
        ok(&earth.app, "acme", "POST", "/customers/loyalty/versions", Some(body)).await;
        pass(&earth.app, Duration::from_days(1)).await;
        let ada = earth.member("Ada", earth.tree.a, 0).await;
        let done = ["confirm", "ship", "deliver", "pay", "complete"];
        let first = earth.places(earth.tree.a, &ada, 1, 0).await;
        let second = earth.places(earth.tree.a, &ada, 1, 0).await;
        for order in [&first, &second] {
            earth.settle(&id(order), &done).await;
        }
        drain(&earth.app).await;
        let both = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), &["reverse"]).await;
        drain(&earth.app).await;
        let one = points(&earth.app, "acme", &ada).await;
        pass(&earth.app, Duration::from_days(63)).await;
        let expired = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), &["pay"]).await;
        drain(&earth.app).await;
        let again = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), &["return"]).await;
        drain(&earth.app).await;
        let last = points(&earth.app, "acme", &ada).await;
        assert_eq!(last, 0, "{both} {one} {expired} {again}");
    })
    .await
    .unwrap();
}

/// Lần báo điểm hỏng lúc hoàn tất rồi được báo lại, và hỏng lần nữa lúc trả hàng; khách và đơn cùng nút hay khác nút.
#[tokio::test]
async fn bao_lai_diem_sau_moi_lan_hong() {
    TestDatabase::run(async |test| {
        const TABLE: &str = "customers_points_order";
        let earth = earth(test).await;
        let (root, a) = (earth.tree.root, earth.tree.a);
        let mut cases = Vec::new();
        for (home, unit) in [(a, a), (root, a), (a, root), (root, root)] {
            let who = earth.member("Ada", home, 1_000).await;
            let order = id(&earth.places(unit, &who, 2, 100).await);
            cases.push((who, order));
        }
        drain(&earth.app).await;
        let acme = earth.acme().await;
        for (steps, back) in
            [(&["confirm", "ship", "deliver", "pay", "complete"][..], false), (&["return"], true)]
        {
            let mut before = Vec::new();
            for (who, _) in &cases {
                before.push(points(&earth.app, "acme", who).await);
            }
            kit::renames(&acme, TABLE, "away").await;
            for (_, order) in &cases {
                earth.settle(order, steps).await;
            }
            drain(&earth.app).await;
            kit::renames(&acme, "away", TABLE).await;
            for ((who, _), before) in cases.iter().zip(before) {
                assert_eq!(points(&earth.app, "acme", who).await, before, "chưa được báo");
            }
            pass(&earth.app, Duration::from_hours(2)).await;
            for (who, order) in &cases {
                let change = super::random::worth(&acme, order, 100).await;
                assert_ne!(change, 0);
                assert_eq!(points(&earth.app, "acme", who).await, 1_000 + change, "{back}");
            }
        }
        audit_tenant(&earth.app, &acme).await;
    })
    .await
    .unwrap();
}
