//! Loại trừ hàng nằm trong combo, theo mọi cách nêu; và ngày đầu, ngày cuối của các đợt tập trung.
use super::*;

pub(super) async fn set_of(
    store: &Store,
    sku: &str,
    price: i64,
    parts: &[&str],
) -> (String, String) {
    let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": sku}], "variants": [{"sku": sku, "price": {"amount_minor": price}}]});
    let made = ok(store, "boss", "POST", "/catalog/products", Some(body)).await;
    let set = id(&made["variants"][0]);
    let uri = format!("/catalog/products/{}", id(&made));
    let parts: Vec<Value> =
        parts.iter().map(|one| json!({"variant_id": one, "quantity": 1})).collect();
    ok(
        store,
        "boss",
        "PUT",
        &format!("{uri}/variants/{set}/components"),
        Some(json!({"components": parts})),
    )
    .await;
    ok(store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
    (id(&made), set)
}

#[tokio::test]
async fn every_way_to_exclude() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let category = async |name: &str, parent: Option<&str>| {
            let body =
                json!({"parent_id": parent, "translations": [{"locale": "vi", "name": name}]});
            id(&ok(&store, "boss", "POST", "/catalog/categories", Some(body)).await)
        };
        let top = category("Do uong", None).await;
        let mid = category("Bia", Some(&top)).await;
        let low = category("Bia manh", Some(&mid)).await;
        let brand =
            id(&ok(&store, "boss", "POST", "/catalog/brands", Some(json!({"name": "Vi Du"})))
                .await);
        let (beer, beer_v) = store
            .goods_with("BEER", 100_000, json!({"category_ids": [low], "brand_id": brand}))
            .await;
        let cup = store.goods("CUP", 100_000).await;
        let dish = store.goods("DISH", 100_000).await;
        let (_, set) = set_of(&store, "SET", 180_000, &[&beer_v, &cup]).await;
        let (_, clean) = set_of(&store, "CLEAN", 180_000, &[&dish, &cup]).await;
        for (kind, target) in [
            ("product", &beer),
            ("variant", &beer_v),
            ("category", &low),
            ("category", &mid),
            ("category", &top),
            ("brand", &brand),
        ] {
            let made = store.runs(json!({"exclude": [{"kind": kind, "id": target}]})).await;
            let page = ok(
                &store,
                "",
                "GET",
                &format!("/promotions/public/prices?variant_ids={set},{clean},{beer_v}"),
                None,
            )
            .await;
            let price = |id: &str| {
                minor(
                    page.as_array().unwrap().iter().find(|one| one["variant_id"] == id).unwrap(),
                    "price_minor",
                )
            };
            assert_eq!(
                (price(&set), price(&clean), price(&beer_v)),
                (180_000, 162_000, 100_000),
                "{kind} {page}"
            );
            let tried = store.tries(&[(&set, 1), (&clean, 1), (&beer_v, 1)], json!({})).await;
            assert_eq!(minor(&tried, "discount_minor"), 18_000, "{kind} {tried}");
            let cart = store.guest_cart(&[(&set, 1), (&clean, 1), (&beer_v, 1)]).await;
            let quote =
                store.quote("", Some(&cart), json!({"shipping_method": store.pickup})).await;
            assert_eq!(minor(&quote, "total_minor"), 460_000 - 18_000, "{kind} {quote}");
            ok(
                &store,
                "boss",
                "POST",
                &format!("/promotions/programs/{made}/end"),
                Some(json!({"reason": "other"})),
            )
            .await;
        }
    })
    .await
    .unwrap();
}

/// Có combo trong giỏ: mã có thật mà chương trình của nó có loại trừ tốn đúng số câu hỏi database như mã không có.
#[tokio::test]
async fn statements_with_sets() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let (beer, beer_v) = store.goods_with("BEER", 100_000, json!({})).await;
        let cup = store.goods("CUP", 100_000).await;
        let (_, set) = set_of(&store, "SET", 180_000, &[&beer_v, &cup]).await;
        let far = |change: Value| {
            let mut own = json!({"ends_at": "2027-07-31T17:00:00Z", "exclude": [{"kind": "product", "id": beer}]});
            merge(&mut own, change);
            own
        };
        store.runs_with_code("BIGMIN", far(json!({"min_amount_minor": 9_000_000})), json!({})).await;
        store.runs_with_code("NOGOODS", far(json!({})), json!({})).await;
        store.runs_with_code("SHIPBIG", far(json!({"min_amount_minor": 9_000_000, "benefit": {"kind": "shipping_percent", "percent": "50"}})), json!({})).await;
        store.runs_with_code("SHIPNONE", far(json!({"benefit": {"kind": "shipping_percent", "percent": "50"}})), json!({})).await;
        let cart = store.guest_cart(&[(&set, 1)]).await;
        store.quote("", Some(&cart), typed(&["WARM"])).await;
        let mut seen = Vec::new();
        for code in ["MISSING", "BIGMIN", "NOGOODS", "SHIPBIG", "SHIPNONE"] {
            store.clock().advance(Duration::from_mins(61));
            let (quote, sql) = store.statements(store.quote("", Some(&cart), typed(&[code]))).await;
            let count = sql.iter().filter(|one| !one.contains("kernel_tenant_settings")).count();
            seen.push((count, quote.to_string().replace(code, "X")));
        }
        assert!(seen.iter().all(|one| *one == seen[0]), "{seen:#?}");
    })
    .await
    .unwrap();
}

/// Ngày ở Việt Nam tại hai đầu các đợt (1/12 tới 5/1, 7/1 tới 5/2); chương trình tạm dừng rồi bật lại.
#[tokio::test]
async fn period_edges() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        store.goods("A", 100_000).await;
        for (starts, ends, blocked) in [
            ("2026-11-30T17:00:00Z", "2027-01-05T17:00:00Z", false),
            ("2026-11-30T16:59:59Z", "2027-01-05T17:00:00Z", true),
            ("2026-11-30T17:00:00Z", "2027-01-05T17:00:01Z", true),
            ("2027-01-06T17:00:00Z", "2027-02-05T17:00:00Z", false),
            ("2027-01-06T16:59:59Z", "2027-02-05T17:00:00Z", true),
            ("2026-12-10T00:00:00Z", "2027-01-20T00:00:00Z", true),
        ] {
            let made = store.drafts(json!({"starts_at": starts, "ends_at": ends, "benefit": {"kind": "amount", "percent": null, "amount_minor": 80_000}})).await;
            let uri = format!("/promotions/programs/{made}");
            ok(&store, "boss", "PUT", &format!("{uri}/legal"), Some(json!({"exemption": "concentrated_period"}))).await;
            let (status, answer) = call(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
            assert_eq!(status.is_success(), !blocked, "{starts} {ends} {answer}");
            if !blocked {
                ok(&store, "boss", "POST", &format!("{uri}/pause"), Some(json!({"reason": "mistake"}))).await;
                ok(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
            } else {
                assert_eq!(problems(&answer), ["program:outside_periods"]);
                // Dropping the claim is always a way out.
                ok(&store, "boss", "PUT", &format!("{uri}/legal"), Some(json!({}))).await;
                ok(&store, "boss", "POST", &format!("{uri}/activate"), None).await;
            }
        }
    })
    .await
    .unwrap();
}
