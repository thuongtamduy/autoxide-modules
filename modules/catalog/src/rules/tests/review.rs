//! Quy tắc tuổi cần xem lại: `GET /rules?review=true`, và số liệu tổng quan đếm đúng những dòng đó.

use std::collections::BTreeSet;

use super::*;

async fn listed(world: &World, who: &str) -> BTreeSet<String> {
    let found = ok_as(&world.app, who, "GET", "/rules?review=true", None).await;
    let found: BTreeSet<String> = found.as_array().unwrap().iter().map(id).collect();
    let figures = "/api/v1/kernel/figures?limit=100";
    let answer = world.app.get(figures).token(who).header("accept-language", "vi").send().await;
    let body: Value = answer.unwrap().json();
    let mut all = body["data"].as_array().unwrap().iter();
    let one = all.find(|one| one["id"] == "catalog.rules_to_review").unwrap();
    assert_eq!(one["label"], "Quy tắc tuổi từ 18 chưa nói về tiền mặt");
    assert_eq!(one["count"], json!(found.len()), "{who}");
    found
}

#[tokio::test]
async fn quy_tac_tuoi_can_xem_lai() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let none = BTreeSet::new();
        assert_eq!(listed(&world, "ada").await, none);
        let drinks = world.grouped("Đồ uống", &["label-02"]).await;
        let wine = category(app, "Vang", Some(&drinks)).await;
        let age = |category: &str, org: Option<Uuid>, years: i32, more: Value| {
            let mut body = json!({"kind": "min_age", "years": years, "reason": "x", "category_id": category, "org_id": org});
            body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            body
        };
        // Dưới 18, đã hết hạn, chưa tới ngày: không nêu.
        world.rule(age(&wine, None, 16, json!({}))).await;
        world.rule(age(&wine, None, 18, json!({"effective_from": "2026-01-01", "effective_to": "2027-01-31"}))).await;
        world.rule(age(&wine, None, 18, json!({"effective_from": "2027-02-02"}))).await;
        assert_eq!(listed(&world, "ada").await, none);
        // Vang xếp nhầm nhóm thực phẩm, cửa hàng chỉ tự đòi tuổi.
        let (a, b) = (world.tree.a.as_uuid(), world.tree.b.as_uuid());
        let (north, south) = (
            id(&world.rule(age(&wine, Some(a), 18, json!({}))).await),
            id(&world.rule(age(&wine, Some(b), 20, json!({}))).await),
        );
        let both: BTreeSet<String> = [north.clone(), south.clone()].into();
        assert_eq!(listed(&world, "ada").await, both);
        let client = app.mcp("ada").await.unwrap();
        let ask = autoxide_testkit::tool("catalog.list_rules", json!({"review": true, "limit": 50}));
        let told = client.call_tool(ask).await.unwrap().structured_content.unwrap();
        client.cancel().await.unwrap();
        assert_eq!(told["data"].as_array().unwrap().iter().map(id).collect::<BTreeSet<_>>(), both);
        assert_eq!(listed(&world, "south").await, [south.clone()].into(), "nút khác không thấy");
        // Quy tắc của nhánh khác, của danh mục khác không phủ; của nút trên và danh mục trên thì phủ.
        let cash = |category: &str, org: Uuid| json!({"kind": "no_cash", "reason": "x", "category_id": category, "org_id": org});
        let tea = category(app, "Trà", Some(&drinks)).await;
        world.rule(cash(&tea, world.tree.root.as_uuid())).await;
        let at_a = world.rule(cash(&drinks, a)).await;
        assert_eq!(listed(&world, "ada").await, [south.clone()].into());
        ok(app, "DELETE", &format!("/rules/{}", id(&at_a)), None).await;
        assert_eq!(listed(&world, "ada").await, both);
        // Xếp đúng nhóm rượu thì luật lo cả tiền mặt.
        world.group(&wine, &["label-07"]).await;
        assert_eq!(listed(&world, "ada").await, none);
        // Quy tắc cho mọi hàng: chỉ quy tắc cho mọi hàng mới phủ.
        let mut every = age(&wine, None, 18, json!({}));
        every["category_id"] = Value::Null;
        every["org_id"] = json!(a);
        let every = id(&world.rule(every).await);
        assert_eq!(listed(&world, "ada").await, [every].into());
        let mut cash = cash(&wine, a);
        cash["category_id"] = Value::Null;
        world.rule(cash).await;
        assert_eq!(listed(&world, "ada").await, none);
    })
    .await
    .unwrap();
}
