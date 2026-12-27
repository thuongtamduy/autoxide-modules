//! Điểm khi khách và đơn ở hai khách thuê, rồi gộp về: những chỗ lần kiểm độc lập đã phá được. Đi bừa thì ở `points_moving.rs`.

use super::moving::earth;
use super::*;

/// Hồ sơ gộp ở bên giữ khách trong lúc đơn ở bên kia: gộp về rồi đơn có theo hồ sơ ở lại để lọc và xoá dữ liệu không.
#[tokio::test]
async fn gop_ho_so_luc_tach_don_con_ten_cu() {
    TestDatabase::run(async |test| {
        use autoxide_kernel::privacy::{Subject, SubjectData as _};
        let mut earth = earth(test).await;
        let old = earth.member("Ada", earth.tree.root, 1_000).await;
        let kept = earth.member("Ada B", earth.tree.root, 1_000).await;
        let order = earth.places(earth.tree.a, &old, 1, 200).await;
        drain(&earth.app).await;
        let (a, a1) = (earth.tree.a, earth.tree.a1);
        earth.split(a, "t0", "s0", &[a1]).await;
        ok(
            &earth.app,
            "acme",
            "POST",
            &format!("/customers/{kept}/merge"),
            Some(json!({"source_id": old, "source_version": "*"})),
        )
        .await;
        earth.settle(&id(&order), "t0", &["cancel"]).await;
        let root = earth.tree.root.as_uuid();
        earth.unite("t0", "acme", root).await;
        drain(&earth.app).await;
        pass(&earth.app, Duration::from_days(1)).await;
        assert_eq!(points(&earth.app, "acme", &kept).await, 2_000);
        let listed =
            ok(&earth.app, "acme", "GET", &format!("/orders?customer_id={kept}"), None).await;
        let acme = earth.app.tenant("acme").await.unwrap();
        crate::people::People.erase(&acme, &Subject::Contact(uuid(&kept))).await.unwrap();
        let left = row(&acme, &order).await.unwrap();
        assert_eq!((listed.as_array().unwrap().len(), left.buyer_phone), (1, None));
    })
    .await
    .unwrap();
}

/// Đơn hoàn tất đã lâu, dữ liệu người mua trên đơn đã xoá theo email, trả hàng trong lúc khách và đơn ở hai khách thuê; gộp về. `erased = false` để so.
#[tokio::test]
async fn don_da_bo_ten_tra_hang_luc_tach() {
    let mut seen = Vec::new();
    for erased in [false, true] {
        TestDatabase::run(async |test| {
            use autoxide_kernel::privacy::{Subject, SubjectData as _};
            let mut earth = earth(test).await;
            let ada = earth.member("Ada", earth.tree.root, 1_000).await;
            let order = earth.places(earth.tree.a, &ada, 1, 200).await;
            let done = ["confirm", "ship", "deliver", "pay", "complete"];
            earth.settle(&id(&order), "acme", &done).await;
            drain(&earth.app).await;
            let (a, a1) = (earth.tree.a, earth.tree.a1);
            earth.split(a, "t0", "s0", &[a1]).await;
            let north = earth.app.tenant("t0").await.unwrap();
            if erased {
                let who = Subject::Email("ada@example.com".into());
                crate::people::People.erase(&north, &who).await.unwrap();
            }
            pass(&earth.app, Duration::from_days(60)).await;
            earth.settle(&id(&order), "t0", &["return"]).await;
            drain(&earth.app).await;
            let root = earth.tree.root.as_uuid();
            earth.unite("t0", "acme", root).await;
            drain(&earth.app).await;
            for _ in 0..3 {
                pass(&earth.app, Duration::from_days(1)).await;
            }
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
        ok(&earth.app, "acme", "POST", "/customers/loyalty/versions", Some(body)).await;
        pass(&earth.app, Duration::from_days(1)).await;
        let ada = earth.member("Ada", earth.tree.a, 0).await;
        let done = ["confirm", "ship", "deliver", "pay", "complete"];
        let first = earth.places(earth.tree.a, &ada, 1, 0).await;
        let second = earth.places(earth.tree.a, &ada, 1, 0).await;
        for order in [&first, &second] {
            earth.settle(&id(order), "acme", &done).await;
        }
        drain(&earth.app).await;
        let both = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), "acme", &["reverse"]).await;
        drain(&earth.app).await;
        let one = points(&earth.app, "acme", &ada).await;
        pass(&earth.app, Duration::from_days(63)).await;
        let expired = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), "acme", &["pay"]).await;
        drain(&earth.app).await;
        let again = points(&earth.app, "acme", &ada).await;
        earth.settle(&id(&first), "acme", &["return"]).await;
        drain(&earth.app).await;
        let last = points(&earth.app, "acme", &ada).await;
        assert_eq!(last, 0, "{both} {one} {expired} {again}");
    })
    .await
    .unwrap();
}
