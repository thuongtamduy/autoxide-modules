//! Thông báo cho người bật tắt được khuyến mại: sắp hết hạn, hết lượt, gần hết quỹ; mỗi việc một lần, đúng nút.

use super::*;

const ENDING: &str = "promotions.programs_ending";
const USED_UP: &str = "promotions.programs_used_up";

/// Tham số của các tin loại `kind`, như người với tới đúng nút `unit` nhận.
fn told(app: &TestApp, kind: &str, unit: OrgId) -> Vec<Value> {
    let sent = app.api::<FakeNotifier>().unwrap().sent();
    let own = sent.iter().filter(|one| one.kind == kind);
    own.filter_map(|one| {
        FakeNotifier::content_for(one, &[unit.as_uuid()]).map(|(params, _)| params)
    })
    .collect()
}

#[tokio::test]
async fn sap_het_han() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", BOSS, &everything()).build().await.unwrap();
        app.clock().set(at(OPENING));
        let kinds = app.api::<FakeNotifier>().unwrap().kinds();
        assert!(kinds.iter().any(|one| one == ENDING) && kinds.iter().any(|one| one == USED_UP));
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        settle_in(&app, tree.root.as_uuid(), json!({})).await;
        for (org, title) in [(tree.a, "Một"), (tree.a, "Hai"), (tree.b, "Ba")] {
            runs_at(&app, org.as_uuid(), json!({"title": title})).await;
        }
        // Chạy hai ngày thì lúc bật đã biết hạn: không nhắc.
        runs_at(
            &app,
            tree.a.as_uuid(),
            json!({"title": "Ngắn", "starts_at": "2026-08-29T17:00:00Z"}),
        )
        .await;
        // Hết hạn 0 giờ 01/9 giờ Việt Nam; nhắc trước 3 ngày.
        app.clock().set(at("2026-08-27T17:00:00Z"));
        pass(&app, Duration::from_hours(1)).await;
        assert_eq!(told(&app, ENDING, tree.a).len(), 0);
        for day in 1..=3 {
            pass(&app, Duration::from_hours(23)).await;
            let one = json!({"programs": 2});
            assert_eq!(told(&app, ENDING, tree.a), [one], "ngày {day}");
            assert_eq!(told(&app, ENDING, tree.b), [json!({"programs": 1})]);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_luot_va_het_quy() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000).await;
        let few = store.runs(json!({"max_uses": 2})).await;
        let news = || told(&store, USED_UP, root(&store)).len();
        let first = store.guest_buys(&[(&pan, 1)], json!({})).await;
        drain(&store).await;
        assert_eq!(news(), 0);
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        drain(&store).await;
        assert_eq!(news(), 1);
        // Trả một lượt rồi lại hết: không kể lần nữa.
        store.step(&first, "cancel").await;
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        drain(&store).await;
        assert_eq!((news(), counted(&store, &few).await.0), (1, 2));
        // Quỹ 21.000, đã cho 20.000: phần còn lại không đủ cho đơn nào nữa.
        store.runs(json!({"title": "Quỹ", "budget_minor": 21_000, "priority": 1})).await;
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        drain(&store).await;
        assert_eq!(news(), 1);
        store.guest_buys(&[(&pan, 1)], json!({})).await;
        drain(&store).await;
        assert_eq!(news(), 2);
        audit(&store).await;
    })
    .await
    .unwrap();
}
