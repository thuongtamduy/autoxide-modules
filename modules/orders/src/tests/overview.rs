//! Ô tìm kiếm chung và số liệu tổng quan, đúng phạm vi.

use autoxide_kernel::access::Scope;

use super::*;

async fn found(app: &TestApp, who: &str, q: &str) -> Vec<String> {
    let q = q.replace('+', "%2B").replace(' ', "%20");
    let (status, body) = call(app, who, "GET", &format!("/kernel/find?limit=20&q={q}"), None).await;
    assert!(status.is_success(), "{body}");
    assert_eq!(body["data"]["incomplete"], json!([]), "{body}");
    let groups = body["data"]["groups"].as_array().unwrap().iter();
    let own = groups.filter(|group| group["kind"] == "orders.order");
    let items = own.flat_map(|group| group["items"].as_array().unwrap().clone());
    items.map(|item| text(&item["title"])).collect()
}

/// (chờ xử lý, doanh số hôm nay, doanh số 7 ngày) như `who` thấy.
async fn figures(app: &TestApp, who: &str) -> (Option<i64>, i64, i64) {
    let (status, body) = call(app, who, "GET", "/kernel/figures?limit=100", None).await;
    assert!(status.is_success(), "{body}");
    let all = body["data"].as_array().unwrap().clone();
    let of = |wanted: &str| all.iter().find(|one| one["id"] == wanted).cloned();
    let money = |wanted: &str| {
        let Some(one) = of(wanted) else { return 0 };
        assert_eq!(one["available"], true, "{one}");
        let Some(first) =
            one["amounts"].as_array().or(one["money"].as_array()).and_then(|all| all.first())
        else {
            return 0;
        };
        first["amount_minor"]
            .as_i64()
            .or(first["minor"].as_i64())
            .unwrap_or_else(|| panic!("{one}"))
    };
    let waiting = of("orders.waiting").and_then(|one| one["count"].as_i64());
    (waiting, money("orders.sales_today"), money("orders.sales_week"))
}

#[tokio::test]
async fn tim_theo_so_don_va_lien_he_go_tron() {
    TestDatabase::run(async |test| {
        let store = store(test).await;
        let pan = store.goods("CHAO", 108_000, 9).await;
        let (order, _) = store.guest_buys(&[(&pan, 1)], json!({})).await;
        let number = text(&order["number"]);
        for q in [
            number.as_str(),
            "dh261220-0001",
            "ada@example.com",
            "ADA@example.com",
            "0912345678",
            "+84912345678",
        ] {
            let titles = found(&store, "boss", q).await;
            assert_eq!(titles.len(), 1, "{q}");
            assert!(titles[0].contains(&number), "{titles:?}");
        }
        for q in ["Ada", "ada@example", "example.com", "091234567", "DH261220", "12 Trang Tien"] {
            assert_eq!(found(&store, "boss", q).await, Vec::<String>::new(), "{q}");
        }
        assert_eq!(found(&store, "nobody", &number).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_lieu_dung_ngay_va_dung_pham_vi() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let read = [("orders.read", Scope::Subtree)];
        let app = people(builder(test)).member("north", 0x10, tree.a, &read).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let goods = goods_at(&app, "DV", 100_000, None, None, "service").await;
        let enter = async |key: &str, org: OrgId, count: i64| {
            let body = json!({"key": key, "org_id": org.as_uuid(), "name": "X Example", "phone": "0912345678", "lines": [{"variant_id": goods, "quantity": count}], "payment_method": "cod"});
            ok(&app, "boss", "POST", "/orders", Some(body)).await
        };
        // 23:59 ngày 13/12, 00:01 ngày 14/12, 23:59 ngày 19/12 và 00:01 ngày 20/12, giờ Việt Nam.
        for (key, moment, count) in [
            ("1", "2026-12-13T16:59:00Z", 1),
            ("2", "2026-12-13T17:01:00Z", 2),
            ("3", "2026-12-19T16:59:00Z", 4),
            ("4", "2026-12-19T17:01:00Z", 8),
        ] {
            app.clock().set(at(moment));
            enter(key, tree.a, count).await;
        }
        app.clock().set(at("2026-12-20T03:00:00Z"));
        let other = enter("5", tree.b, 16).await;
        let gone = enter("6", tree.a, 32).await;
        ok(&app, "boss", "POST", &format!("/orders/{}/cancel", id(&gone)), Some(json!({"reason": "other"}))).await;
        assert_eq!(figures(&app, "boss").await, (Some(5), 2_400_000, 3_000_000));
        assert_eq!(figures(&app, "north").await, (Some(4), 800_000, 1_400_000));
        assert_eq!(figures(&app, "nobody").await, (None, 0, 0));
        ok(&app, "boss", "POST", &format!("/orders/{}/confirm", id(&other)), None).await;
        assert_eq!(figures(&app, "boss").await.0, Some(4));
        audit_tenant(&app, &app.default_tenant()).await;
    })
    .await
    .unwrap();
}
