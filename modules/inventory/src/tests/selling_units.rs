//! Nơi bán thấy hàng nào khi giữ tay và hỏi tồn: hàng của mình và của nút trên; nút gốc bán cho cả khách nên thấy hàng của mọi chi nhánh.

use autoxide_kernel::access::Scope;

use super::*;

async fn make(app: &TestApp, kind: &str, sku: &str, org: OrgId, inside: Value) -> String {
    let body = json!({"kind": kind, "org_id": org.as_uuid(), "translations": [{"locale": "vi", "name": sku}], "variants": [{"sku": sku, "price": {"amount_minor": 5}}]});
    let (status, made) = call(app, "ada", "POST", "/catalog/products", "*", Some(body)).await;
    assert!(status.is_success(), "{made}");
    let (product, variant) = (id(&made["data"]), id(&made["data"]["variants"][0]));
    if !inside.is_null() {
        let uri = format!("/catalog/products/{product}/variants/{variant}/components");
        let (status, answer) =
            call(app, "ada", "PUT", &uri, "*", Some(json!({"components": inside}))).await;
        assert!(status.is_success(), "{answer}");
    }
    let uri = format!("/catalog/products/{product}/put-on-sale");
    let (status, answer) = call(app, "ada", "POST", &uri, "*", None).await;
    assert!(status.is_success(), "{answer}");
    variant
}

/// Bán ở nút gốc (cả khách) hàng của chi nhánh, từ kho chi nhánh mở cho mọi nơi: website và `orders` bán được thì hỏi tồn và giữ tay cũng phải được.
#[tokio::test]
async fn nut_goc_ban_hang_chi_nhanh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tree = Tree::planned().plant(&app.default_tenant()).await;
        let shop = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid(), "serves": "everyone"})).await;
        let local = goods_at(&app, "RIENG", Some(tree.a), json!({})).await;
        post(&app, receipt(&shop, &local, 5)).await;
        hold(&app, "orders:1", &[of(&local, 1)]).await;
        let seen = ok(&app, "ada", "GET", &format!("/availability?variant_ids={local}"), None).await;
        let body = json!({"key": "quay", "org_id": tree.root.as_uuid(), "lines": [{"variant_id": local, "quantity": 1}]});
        let (status, answer) = call(&app, "ada", "POST", "/inventory/holds", "*", Some(body)).await;
        assert_eq!((seen.as_array().unwrap().len(), status.as_u16()), (1, 201), "{seen} {answer}");
    }).await.unwrap();
}

/// A1 giữ tay (combo, dịch vụ, hàng thường) của A, rồi A1 dời sang B. Bớt đơn, hay gọi lại đúng lệnh đổi, phải được: đều là món đơn đang có.
#[tokio::test]
async fn doi_don_co_combo_sau_khi_doi_nut() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let house = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        let up = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let pan = goods_at(&app, "CHAO", Some(tree.a), json!({})).await;
        let set =
            make(&app, "bundle", "BO", tree.a, json!([{"variant_id": pan, "quantity": 2}])).await;
        let care = make(&app, "service", "GOI", tree.a, Value::Null).await;
        post(&app, receipt(&house, &pan, 50)).await;
        post(&app, receipt(&up, &pan, 1)).await;
        let lines = |one: &str, n: i64, more: bool| {
            let mut lines = vec![json!({"variant_id": one, "quantity": n})];
            if more {
                lines.push(json!({"variant_id": care, "quantity": 1}))
            }
            json!(lines)
        };
        let mut holds = Vec::new();
        for (key, one, more) in
            [("thuong", &pan, false), ("combo", &set, false), ("dich-vu", &pan, true)]
        {
            let body =
                json!({"key": key, "org_id": tree.a1.as_uuid(), "lines": lines(one, 3, more)});
            holds.push((key, one, more, id(&ok(&app, "ada", "POST", "/holds", Some(body)).await)));
        }
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        let mut answers = Vec::new();
        for (key, one, more, hold) in &holds {
            for n in [3, 2] {
                let (status, answer) = call(
                    &app,
                    "ada",
                    "PUT",
                    &format!("/inventory/holds/{hold}/lines"),
                    "*",
                    Some(json!({"lines": lines(one, n, *more)})),
                )
                .await;
                answers.push((*key, n, status.as_u16(), answer["code"].clone()));
            }
        }
        audit(&app).await;
        assert!(answers.iter().all(|one| one.2 == 200), "{answers:#?}");
    })
    .await
    .unwrap();
}

/// Người của nhánh hỏi tồn: số câu truy vấn không theo số món.
#[tokio::test]
async fn so_cau_hoi_ton_khong_theo_so_mon() {
    TestDatabase::run(async |test| {
        let all: Vec<(&str, Scope)> = ["inventory.read", "inventory.write"].map(|name| (name, Scope::Subtree)).to_vec();
        let tree = Tree::planned();
        let app = builder(test).member("north", 0x1, tree.a, &all).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let mut ids = Vec::new();
        for n in 0..30 {
            let draft = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Nháp"}], "variants": [{"sku": format!("N{n}")}]});
            let (_, draft) = call(&app, "ada", "POST", "/catalog/products", "*", Some(draft)).await;
            ids.push(id(&draft["data"]["variants"][0]));
        }
        let mut counts = Vec::new();
        for n in [2, 30] {
            let uri = format!("/inventory/availability?org_id={}&variant_ids={}", tree.a.as_uuid(), ids[..n].join(","));
            let ((status, answer), statements) = app.statements(call(&app, "north", "GET", &uri, "*", None)).await;
            assert_eq!((status.as_u16(), &answer["data"]), (200, &json!([])));
            counts.push(statements.len());
        }
        assert_eq!(counts[0], counts[1], "{counts:?}");
    }).await.unwrap();
}

/// Gọi lại lệnh giữ, và người chỉ có quyền ở nhánh: hàng chung bán được, hàng nháp của gốc thì không, hàng nháp của mình thì được; combo của gốc được.
#[tokio::test]
async fn nguoi_cua_nhanh_ban_hang_chung() {
    TestDatabase::run(async |test| {
        let all: Vec<(&str, Scope)> = ["inventory.read", "inventory.write"].map(|name| (name, Scope::Subtree)).to_vec();
        let tree = Tree::planned();
        let app = builder(test).member("north", 0x1, tree.a, &all).build().await.unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let house = warehouse(&app, "A", json!({"org_id": tree.a.as_uuid()})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&house, &pan, 50)).await;
        let set = make(&app, "bundle", "BO", tree.root, json!([{"variant_id": pan, "quantity": 2}])).await;
        let care = make(&app, "service", "GOI", tree.root, Value::Null).await;
        for (n, one) in [&pan, &set, &care].into_iter().enumerate() {
            for org in [json!(tree.a.as_uuid()), Value::Null] {
                let body = json!({"key": format!("k{n}"), "org_id": org, "lines": [{"variant_id": one, "quantity": 1}]});
                ok(&app, "north", "POST", "/holds", Some(body)).await;
            }
            let uri = format!("/availability?org_id={}&variant_ids={one}", tree.a.as_uuid());
            assert_eq!(ok(&app, "north", "GET", &uri, None).await.as_array().unwrap().len(), 1);
        }
        audit(&app).await;
    }).await.unwrap();
}

/// Đơn đang giữ một combo; sau khi dời nút khách chỉ lấy món trong combo: món đó đang giữ cho chính đơn này.
#[tokio::test]
async fn lay_rieng_mot_mon_cua_combo_dang_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let house = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        let (pan, lid) = (goods_at(&app, "CHAO", Some(tree.a), json!({})).await, goods_at(&app, "VUNG", Some(tree.a), json!({})).await);
        let fit = make(&app, "service", "LAP", tree.a, Value::Null).await;
        let set = make(&app, "bundle", "BO", tree.a, json!([{"variant_id": pan, "quantity": 1}, {"variant_id": lid, "quantity": 1}, {"variant_id": fit, "quantity": 1}])).await;
        for one in [&pan, &lid] { post(&app, receipt(&house, one, 9)).await; }
        let mut answers = Vec::new();
        let mut holds = Vec::new();
        for key in ["o1", "o2"] {
            let body = json!({"key": key, "org_id": tree.a1.as_uuid(), "lines": [{"variant_id": set, "quantity": 1}]});
            holds.push(id(&ok(&app, "ada", "POST", "/holds", Some(body)).await));
        }
        for (n, hold) in holds.iter().enumerate() {
            if n == 1 {
                let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
                OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
                write.commit().await.unwrap();
            }
            // Dịch vụ trong combo không có gì để giữ, nên không có dòng giữ nào nhắc tới nó.
            let body = json!({"lines": [{"variant_id": pan, "quantity": 1}, {"variant_id": fit, "quantity": 1}]});
            let (status, answer) = call(&app, "ada", "PUT", &format!("/inventory/holds/{hold}/lines"), "*", Some(body)).await;
            answers.push((["trước khi dời", "sau khi dời"][n], status.as_u16(), answer["code"].clone()));
        }
        audit(&app).await;
        assert!(answers.iter().all(|one| one.1 == 200), "{answers:?}");
    }).await.unwrap();
}

/// Combo đổi món SAU khi đơn đã giữ, rồi nút bán dời đi: đơn còn lấy được món cũ đang giữ cho nó, không lấy được món mới mà nó chưa từng bán.
#[tokio::test]
async fn combo_doi_mon_sau_khi_don_da_giu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let tree = Tree::planned().plant(&tenant).await;
        let house = warehouse(&app, "A1", json!({"org_id": tree.a1.as_uuid()})).await;
        let (pan, lid) = (goods_at(&app, "CHAO", Some(tree.a), json!({})).await, goods_at(&app, "VUNG", Some(tree.a), json!({})).await);
        for one in [&pan, &lid] { post(&app, receipt(&house, one, 9)).await; }
        let set = make(&app, "bundle", "BO", tree.a, json!([{"variant_id": pan, "quantity": 1}])).await;
        let body = json!({"key": "o1", "org_id": tree.a1.as_uuid(), "lines": [{"variant_id": set, "quantity": 1}]});
        let hold = id(&ok(&app, "ada", "POST", "/holds", Some(body)).await);
        let known = app.api::<dyn ::catalog::api::Catalog>().unwrap();
        let product = known.variants(&tenant, &[set.parse().unwrap()], None).await.unwrap()[0].product_id;
        let uri = format!("/catalog/products/{product}/variants/{set}/components");
        let body = json!({"components": [{"variant_id": lid, "quantity": 1}]});
        let (status, answer) = call(&app, "ada", "PUT", &uri, "*", Some(body)).await;
        assert!(status.is_success(), "{answer}");
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        let mut answers = Vec::new();
        for one in [&lid, &pan] {
            let body = json!({"lines": [{"variant_id": one, "quantity": 1}]});
            let (status, answer) = call(&app, "ada", "PUT", &format!("/inventory/holds/{hold}/lines"), "*", Some(body)).await;
            answers.push((status.as_u16(), answer["code"].clone()));
        }
        audit(&app).await;
        assert_eq!(answers, [(404, json!("inventory.variant_not_found")), (200, Value::Null)]);
    }).await.unwrap();
}
