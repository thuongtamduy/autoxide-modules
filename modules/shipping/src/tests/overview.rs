//! Ô tìm kiếm chung, số liệu tổng quan, thống kê giao hàng.

use autoxide_kernel::access::{Grant, Principal, Scope};

use super::*;

async fn found(app: &TestApp, who: &str, q: &str) -> Vec<String> {
    let q = q.replace(' ', "%20");
    let (status, body) = call(app, who, "GET", &format!("/kernel/find?limit=20&q={q}"), None).await;
    assert!(status.is_success(), "{body}");
    let groups = body["data"]["groups"].as_array().unwrap().iter();
    let own = groups.filter(|group| group["kind"] == "shipping.parcel");
    let items = own.flat_map(|group| group["items"].as_array().unwrap().clone());
    items.map(|item| text(&item["title"])).collect()
}

async fn figures(app: &TestApp, who: &str) -> Vec<Option<i64>> {
    let (status, body) = call(app, who, "GET", "/kernel/figures?limit=100", None).await;
    assert!(status.is_success(), "{body}");
    let all = body["data"].as_array().unwrap();
    ["to_send", "failed", "returned", "problems", "cash_odd", "updates_undecided"]
        .into_iter()
        .map(|name| all.iter().find(|one| one["id"] == format!("shipping.{name}")))
        .map(|one| one.and_then(|one| one["count"].as_i64()))
        .collect()
}

#[tokio::test]
async fn tim_va_dem() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let (order, one) = store.packed(&store.fake, &pan).await;
        let (_, two) = store.packed(&store.own, &pan).await;
        let (_, three) = store.packed(&store.fake, &pan).await;
        store.packed(&store.own, &pan).await;
        let number = text(&one["number"]);
        for q in ["FK000001", "fk 000001", &text(&order["number"]), &text(&order["number"]).to_lowercase()] {
            assert_eq!(found(&store, "reader", q).await, [number.as_str()], "{q}");
        }
        for q in ["FK00000", "Ada", "FK%"] {
            assert_eq!(found(&store, "reader", &q.replace('%', "%25")).await, Vec::<String>::new(), "{q}");
        }
        assert_eq!(found(&store, "nobody", "FK000001").await, Vec::<String>::new());
        assert_eq!(figures(&store, "reader").await, [Some(4), Some(0), Some(0), Some(0), Some(0), Some(0)]);
        store.say(&two, json!({"status": "failed", "reason": "other"})).await;
        store.app.clock().set(at("2026-12-21T08:00:00Z"));
        store.tells(json!([{"id": "1", "code": three["tracking_code"], "status": "returned", "at": "2026-12-21T07:00:00Z"}])).await;
        ok(&store, "boss", "POST", &format!("/orders/{}/payments", id(&order)), Some(json!({"key": "1", "method": "cod", "amount_minor": 5}))).await;
        drain(&store).await;
        assert_eq!(figures(&store, "reader").await, [Some(2), Some(1), Some(1), Some(1), Some(0), Some(0)]);
        assert_eq!(figures(&store, "nobody").await, [None; 6]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thong_ke() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 100_000, 30).await;
        let empty = ok(&store, "reader", "GET", "/shipping/stats", None).await;
        assert_eq!(
            (
                &empty["from"],
                &empty["to"],
                &empty["undelivered_basis_points"],
                &empty["average_delivery_minutes"]
            ),
            (&json!("2026-11-21"), &json!("2026-12-20"), &Value::Null, &Value::Null)
        );
        // Ba kiện giao sau 1, 2, 3 giờ, một lần hụt; một kiện về; một kiện tới lấy (không tính giờ); một kiện chưa đi.
        for hours in 1..=3 {
            let (_, parcel) = store.packed(&store.own, &pan).await;
            store.say(&parcel, json!({"status": "picked_up"})).await;
            if hours == 3 {
                store.say(&parcel, json!({"status": "failed", "reason": "other"})).await;
            }
            store.app.clock().advance(Duration::from_hours(hours));
            store.say(&parcel, json!({"status": "delivered"})).await;
        }
        let (_, back) = store.packed(&store.own, &pan).await;
        store.say(&back, json!({"status": "returned", "restock": true})).await;
        let (_, fetched) = store.packed(&store.pickup, &pan).await;
        store.say(&fetched, json!({"status": "ready"})).await;
        store.app.clock().advance(Duration::from_hours(2));
        store.say(&fetched, json!({"status": "delivered"})).await;
        store.packed(&store.own, &pan).await;
        let stats = ok(&store, "reader", "GET", "/shipping/stats", None).await;
        let count = |name: &str| {
            let all = stats["by_status"].as_array().unwrap();
            all.iter().find(|one| one["status"] == name).map(|one| minor(one, "count"))
        };
        assert_eq!(
            (count("delivered"), count("returned"), count("waiting"), count("lost")),
            (Some(4), Some(1), Some(1), None)
        );
        assert_eq!(
            (
                minor(&stats, "delivered"),
                minor(&stats, "undelivered"),
                minor(&stats, "failed_attempts")
            ),
            (4, 1, 1)
        );
        assert_eq!(
            (minor(&stats, "undelivered_basis_points"), minor(&stats, "average_delivery_minutes")),
            (2000, 120)
        );
        let none =
            ok(&store, "reader", "GET", "/shipping/stats?from=2026-12-01&to=2026-12-19", None)
                .await;
        assert_eq!(none["by_status"], json!([]));
        let none = ok(
            &store,
            "reader",
            "GET",
            &format!("/shipping/stats?org_id={}", Uuid::now_v7()),
            None,
        )
        .await;
        assert_eq!(none["delivered"], 0);
        for query in ["from=2026-12-21&to=2026-12-20", "from=2024-01-01&to=2026-12-20"] {
            refused(
                &store,
                "reader",
                "GET",
                &format!("/shipping/stats?{query}"),
                None,
                (422, "validation_failed"),
            )
            .await;
        }
    })
    .await
    .unwrap();
}

/// Người ở nhánh chỉ tìm thấy, chỉ đếm kiện của nhánh mình.
#[tokio::test]
async fn dung_pham_vi() {
    TestDatabase::run(async |test| {
        let app = people(builder(test));
        let store = stock_up(app.build().await.unwrap()).await;
        let tree = Tree::plant(&store.default_tenant()).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let order =
            order_at(&store, "boss", "a", tree.a.as_uuid(), &store.fake, &[(&pan, 1)]).await;
        store.pack(&order).await;
        store.packed(&store.own, &pan).await;
        let member = |org: OrgId| {
            let grant = ("shipping.read".to_owned(), Grant::new(org, Scope::Subtree));
            Principal::with_grants(Uuid::from_u128(0x77), [grant])
        };
        for (org, count) in [(tree.a, 1), (tree.a1, 0), (tree.b, 0), (tree.root, 2)] {
            store.users().set("branch", member(org));
            assert_eq!(figures(&store, "branch").await[0], Some(count));
            let seen = found(&store, "branch", "FK000001").await.len();
            assert_eq!(seen, usize::from([tree.a, tree.root].contains(&org)));
        }
    })
    .await
    .unwrap();
}
