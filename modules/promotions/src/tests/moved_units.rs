//! Dời một nút sang chỗ khác trong cây khi đang có đơn dở: lượt đã lấy vẫn trả được, chương trình và giới hạn thì theo chỗ mới.
use super::*;

struct World {
    app: TestApp,
    tree: Tree,
    /// Dịch vụ của nút gốc: nút nào cũng bán được, không cần kho.
    goods: String,
}

async fn world(test: &TestDatabase) -> World {
    let app = people(builder(test)).build().await.unwrap();
    app.clock().set(at(OPENING));
    let tree = Tree::planned().plant(&app.default_tenant()).await;
    settle_in(&app, tree.root.as_uuid(), json!({"max_codes": 5})).await;
    let (_, goods) = goods_at(&app, "DV", 100_000, None, json!({"kind": "service"})).await;
    World { app, tree, goods }
}

impl World {
    async fn sells(&self, key: &str, org: OrgId, codes: &[&str]) -> (u16, Value) {
        let body = json!({"key": key, "org_id": org.as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": self.goods, "quantity": 1}], "payment_method": "cod", "discount_codes": codes});
        let (status, answer) = call(&self.app, "boss", "POST", "/orders", Some(body)).await;
        if !status.is_success() {
            return (status.as_u16(), answer);
        }
        (200, get(&self.app, &format!("/orders/{}", id(&answer["data"]))).await)
    }

    async fn step(&self, order: &str, what: &str) {
        let body = if what == "cancel" { json!({"reason": "other"}) } else { json!({}) };
        ok(&self.app, "boss", "POST", &format!("/orders/{order}/{what}"), Some(body)).await;
    }

    async fn moves(&self, unit: OrgId, under: OrgId) {
        let tenant = self.app.default_tenant();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), unit, under, 8).await.unwrap();
        write.commit().await.unwrap();
    }

    /// Chương trình mở bằng mã `code`, ở nút `org`.
    async fn coded(&self, org: OrgId, code: &str, change: Value) -> String {
        let mut own = json!({"trigger": "code"});
        merge(&mut own, change);
        let program = runs_at(&self.app, org.as_uuid(), own).await;
        let body = json!({"program_id": program, "code": code, "terms": {}});
        ok(&self.app, "boss", "POST", "/promotions/codes", Some(body)).await;
        program
    }
}

/// A1 có đơn dùng chương trình của A, rồi dời sang B: huỷ vẫn trả lượt; chương trình của A thôi áp dụng ở A1.
#[tokio::test]
async fn huy_sau_khi_doi_nut() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = world.coded(tree.a, "NHANH", json!({"max_uses": 2})).await;
        let mut orders = Vec::new();
        for key in ["1", "2"] {
            let (_, order) = world.sells(key, tree.a1, &["NHANH"]).await;
            assert_eq!(minor(&order["amounts"], "discount_minor"), 10_000);
            orders.push(id(&order));
        }
        world.moves(tree.a1, tree.b).await;
        for (order, left) in orders.iter().zip([1, 0]) {
            world.step(order, "cancel").await;
            drain(app).await;
            assert_eq!(audit_tenant(&app.default_tenant()).await, left);
        }
        assert_eq!(counted(app, &program).await, (0, 0));
        let (status, answer) = world.sells("3", tree.a1, &["NHANH"]).await;
        assert_eq!((status, &answer["code"]), (409, &json!("promotions.code_not_usable")));
    })
    .await
    .unwrap();
}

/// Gốc, A, A1 đều có chương trình; đơn ở A1 dùng cả ba; huỷ, giao trước và sau khi dời A1: số đếm cuối cùng bằng số đơn còn sống.
#[tokio::test]
async fn ba_tang_chuong_trinh() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let mut programs = Vec::new();
        for (org, name) in [(tree.root, "GOC"), (tree.a, "NHANH"), (tree.a1, "TIEM")] {
            let off = json!({"kind": "amount", "percent": null, "amount_minor": 1_000});
            let change = json!({"title": name, "benefit": off, "max_uses": 40});
            programs.push(world.coded(org, name, change).await);
        }
        let mut orders = Vec::new();
        for n in 0..6 {
            let (_, order) =
                world.sells(&format!("n{n}"), tree.a1, &["GOC", "NHANH", "TIEM"]).await;
            assert_eq!(minor(&order["amounts"], "discount_minor"), 3_000, "{order}");
            orders.push(id(&order));
        }
        let deliver = ["confirm", "ship", "deliver"];
        world.step(&orders[0], "cancel").await; // event chưa giao lúc dời
        for what in deliver {
            world.step(&orders[1], what).await;
        }
        world.moves(tree.a1, tree.b).await;
        world.step(&orders[2], "cancel").await;
        for what in deliver {
            world.step(&orders[3], what).await;
        }
        drain(app).await;
        pass(app, Duration::from_days(1)).await;
        world.step(&orders[4], "cancel").await;
        drain(app).await;
        // Sống: 1, 3 (đã giao), 5 (đang giữ).
        for program in &programs {
            assert_eq!(counted(app, program).await, (3, 3_000));
            let report = get(app, &format!("/promotions/programs/{program}/report")).await;
            assert_eq!((minor(&report, "held"), minor(&report, "used")), (1, 2), "{report}");
        }
        assert_eq!(audit_tenant(&app.default_tenant()).await, 9);
    })
    .await
    .unwrap();
}

/// Trần của A1 (50%) đặt khi nó còn dưới A (10%): dời đi thì nút dưới A1 theo chỗ mới, nút gần nhất thắng.
#[tokio::test]
async fn gioi_han_sau_khi_doi_nut() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        settle_in(app, tree.a.as_uuid(), json!({"max_percent": "10"})).await;
        settle_in(app, tree.b.as_uuid(), json!({"max_percent": "20"})).await;
        let most = async || {
            let seen = get(app, &format!("/promotions/settings/{}", tree.a1.as_uuid())).await;
            text(&seen["effective"]["max_percent"])
        };
        let program = json!({"benefit": {"kind": "percent", "percent": "30"}});
        runs_at(app, tree.a1.as_uuid(), program).await;
        for (unit, key, limit, off) in
            [(None, "1", "10", 10_000), (Some(tree.b), "2", "20", 20_000)]
        {
            if let Some(under) = unit {
                world.moves(tree.a1, under).await;
            }
            let (_, order) = world.sells(key, tree.a1, &[]).await;
            assert_eq!(
                (most().await.as_str(), minor(&order["amounts"], "discount_minor")),
                (limit, off)
            );
        }
        settle_in(app, tree.a1.as_uuid(), json!({"max_percent": "50"})).await;
        let (_, order) = world.sells("3", tree.a1, &[]).await;
        assert_eq!(
            (most().await.as_str(), minor(&order["amounts"], "discount_minor")),
            ("50", 30_000)
        );
    })
    .await
    .unwrap();
}
