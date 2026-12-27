//! Danh sách hàng của `catalog` lọc theo còn / hết: `catalog` chỉ nghe event của module này. Test nằm ở đây vì chỉ ở đây có cả hai module thật.

use autoxide_kernel::access::Scope;

use super::*;

/// Tên các mục, xếp lại theo chữ.
async fn names(app: &TestApp, who: &str, uri: &str) -> Vec<String> {
    let (status, page) = call(app, who, "GET", &format!("/catalog{uri}"), "*", None).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {page}");
    let mut names: Vec<String> = page["data"]
        .as_array()
        .unwrap()
        .iter()
        // Danh sách của người bán trả mọi bản dịch; danh sách công khai trả đúng một tên.
        .map(|one| one["name"].as_str().or(one["names"][0]["name"].as_str()).unwrap())
        .map(|name| name.replace("Hàng ", ""))
        .collect();
    names.sort();
    names
}

/// Hàng `kind` một biến thể đang bán, `parts`: món của combo. Trả ID biến thể.
async fn other(app: &TestApp, sku: &str, kind: &str, parts: &[&str]) -> String {
    let send = async |method: &str, uri: &str, body: Option<Value>| {
        let (status, answer) = call(app, "ada", method, &format!("/catalog{uri}"), "*", body).await;
        assert!(status.is_success(), "{uri}: {answer}");
        answer["data"].clone()
    };
    let body = json!({
        "kind": kind,
        "translations": [{"locale": "vi", "name": format!("Hàng {sku}")}],
        "variants": [{"sku": sku, "price": {"amount_minor": 50_000}}],
    });
    let made = send("POST", "/products", Some(body)).await;
    let (product, variant) = (id(&made), id(&made["variants"][0]));
    if !parts.is_empty() {
        let inside: Vec<Value> = parts.iter().map(|part| json!({"variant_id": part})).collect();
        let uri = format!("/products/{product}/variants/{variant}/components");
        send("PUT", &uri, Some(json!({"components": inside}))).await;
    }
    send("POST", &format!("/products/{product}/put-on-sale"), None).await;
    variant
}

#[tokio::test]
async fn loc_hang_con_hay_het() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let read = [("catalog.read", Scope::Subtree)];
        let app = builder(test)
            .member("north", 0x1, tree.a, &read)
            .member("south", 0x2, tree.b, &read)
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app.default_tenant()).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}});
        let setting = Some(json!({"value": sites.to_string()}));
        call(&app, "ada", "PUT", "/kernel/settings/content.sites", "*", setting).await;
        let pan = goods(&app, "CHAO").await;
        let lid = goods(&app, "VUNG").await;
        goods(&app, "CHUA-NHAP").await;
        other(&app, "BO", "bundle", &[&pan, &lid]).await;
        other(&app, "GOI-QUA", "service", &[]).await;
        let of_a = json!({"org_id": tree.a.as_uuid(), "serves": "own_unit"});
        let a = warehouse(&app, "A", of_a.clone()).await;
        let b = warehouse(&app, "B", json!({"org_id": tree.b.as_uuid()})).await;
        let first = receipt(&a, &pan, 2);
        post(&app, first).await;
        post(&app, receipt(&a, &lid, 1)).await;
        post(&app, receipt(&b, &pan, 1)).await;
        drain(&app).await;

        let staff = async |who: &str, stock: &str| {
            names(&app, who, &format!("/products?stock={stock}")).await
        };
        assert_eq!(staff("ada", "in_stock").await, ["CHAO", "VUNG"]);
        assert_eq!(staff("ada", "out_of_stock").await, Vec::<String>::new());
        let shop = async |site: &str, more: &str| {
            let uri = format!("/public/products?locale=vi&in_stock=true&site={site}{more}");
            names(&app, "ada", &uri).await
        };
        let all_of_a = ["BO", "CHAO", "GOI-QUA", "VUNG"];
        for order in ["", "&sort=price", "&sort=price&order=desc", "&q=hang", "&price_min=1"] {
            assert_eq!(shop("a", order).await, all_of_a, "{order}");
            assert_eq!(shop("b", order).await, ["CHAO", "GOI-QUA"], "{order}");
        }
        assert_eq!(shop("a", "&price_min=60000").await, ["CHAO", "VUNG"]);
        // Bỏ lọc thì đủ, kể cả hàng chưa kho nào có. Website cả khách bán từ kho phục vụ nút gốc: chưa có kho nào.
        for uri in ["", "&in_stock=false"] {
            assert_eq!(names(&app, "ada", &format!("/public/products?locale=vi{uri}")).await.len(), 5);
        }
        assert_eq!(names(&app, "ada", "/public/products?locale=vi&in_stock=true").await, ["GOI-QUA"]);
        let (_, filters) = call(&app, "ada", "GET", "/catalog/public/product-filters?locale=vi&in_stock=true&site=b", "*", None).await;
        assert_eq!(filters["data"]["total"], 2, "{filters}");

        let counted = "/catalog/public/products?locale=vi&in_stock=true&count=true";
        let (status, answer) = call(&app, "ada", "GET", counted, "*", None).await;
        assert_eq!((status.as_u16(), problems(&answer)), (422, vec!["count:not_allowed".to_owned()]));

        // Bán hết ở A: website A hết, B còn; hết một món thì combo cũng hết.
        post(&app, adjustment(&a, &pan, -2)).await;
        drain(&app).await;
        assert_eq!(shop("a", "").await, ["GOI-QUA", "VUNG"]);
        assert_eq!(shop("b", "").await, ["CHAO", "GOI-QUA"]);
        assert_eq!(staff("ada", "in_stock").await, ["CHAO", "VUNG"]);
        post(&app, adjustment(&b, &pan, -1)).await;
        drain(&app).await;
        assert_eq!(staff("ada", "out_of_stock").await, ["CHAO"]);
        let client = app.mcp("ada").await.unwrap();
        let asked = |stock: &str| autoxide_testkit::tool("catalog.list_products", json!({"stock": stock}));
        let answer = client.call_tool(asked("out_of_stock")).await.unwrap();
        let answer = answer.structured_content.unwrap();
        assert_eq!(answer["data"].as_array().unwrap().len(), 1, "{answer}");
        assert_eq!(client.call_tool(asked("x")).await.unwrap().is_error, Some(true));
        client.cancel().await.unwrap();

        // Người của nhánh chỉ biết kho của nhánh mình: hàng riêng của A, kho B có hay không là chuyện của B.
        let own = goods_at(&app, "RIENG", Some(tree.a), json!({})).await;
        post(&app, receipt(&a, &own, 1)).await;
        drain(&app).await;
        assert_eq!(staff("north", "in_stock").await, ["RIENG"]);
        assert_eq!(staff("south", "in_stock").await, Vec::<String>::new());

        // Kho A mở cho mọi nơi, rồi tắt.
        let settings = async |serves: &str, active: bool| {
            let body = json!({"code": "A", "name": "Kho A", "active": active, "priority": 100, "serves": serves, "allow_backorder": false});
            ok(&app, "ada", "PUT", &format!("/warehouses/{a}"), Some(body)).await;
            drain(&app).await;
        };
        settings("everyone", true).await;
        assert_eq!(shop("b", "").await, ["GOI-QUA", "VUNG"]);
        settings("everyone", false).await;
        // Kho đã tắt thì hàng trong đó không còn bán được, với người bán cũng vậy.
        assert_eq!(staff("ada", "in_stock").await, Vec::<String>::new());
        assert_eq!(staff("ada", "out_of_stock").await, ["CHAO", "RIENG", "VUNG"]);
        assert_eq!(shop("b", "").await, ["GOI-QUA"]);
        assert_eq!(shop("a", "").await, ["GOI-QUA"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_testkit::TestApp;

    /// Xoá điều `catalog` đã nghe về kho: như máy chủ có kho từ trước khi `catalog` biết nghe.
    pub(super) async fn forget(app: &TestApp) {
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        for table in ["catalog_stock", "catalog_stock_place"] {
            // raw-sql: bảng của module khác, test này không có record của nó.
            write.sql(&format!("DELETE FROM {table}")).execute().await.unwrap();
        }
        write.commit().await.unwrap();
    }
}

/// Kho và hàng có TRƯỚC khi nâng lên bản có bộ lọc: lượt phát lại dựng đúng bộ lọc, chạy lại không đổi gì, không ai bị báo.
#[tokio::test]
async fn kho_co_tu_truoc_khi_nang() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned();
        let part: Vec<(&str, Scope)> = everything().iter().map(|n| (*n, Scope::Subtree)).collect();
        let app = builder(test).member("north", 0x1, tree.a, &part).build().await.unwrap();
        tree.plant(&app.default_tenant()).await;
        let (open, closed) =
            (warehouse(&app, "MO", json!({})).await, warehouse(&app, "DONG", json!({})).await);
        // Nhiều hơn một lô (`replay::BATCH` là 2 khi test).
        let mut pans = Vec::new();
        for sku in ["C1", "C2", "C3", "C4", "C5"] {
            let pan = goods(&app, sku).await;
            post(&app, receipt(&open, &pan, 1)).await;
            pans.push(pan);
        }
        post(&app, adjustment(&open, &pans[4], -1)).await;
        let hidden = goods(&app, "KHUAT").await;
        post(&app, receipt(&closed, &hidden, 1)).await;
        let off = json!({"code": "DONG", "name": "Đóng", "active": false, "priority": 1, "serves": "units_below", "allow_backorder": false});
        ok(&app, "ada", "PUT", &format!("/warehouses/{closed}"), Some(off)).await;
        drain(&app).await;

        let lists = async || {
            [
                names(&app, "ada", "/public/products?locale=vi&in_stock=true").await,
                names(&app, "ada", "/products?stock=in_stock").await,
                names(&app, "ada", "/products?stock=out_of_stock").await,
            ]
        };
        let sold = vec!["C1".to_owned(), "C2".into(), "C3".into(), "C4".into()];
        let right = [sold.clone(), sold, vec!["C5".to_owned(), "KHUAT".into()]];
        assert_eq!(lists().await, right);
        let upgrade = async || {
            kit::forget(&app).await;
            tables::redo_since_base(&app).await;
            assert_eq!(lists().await, [vec![], vec![], Vec::<String>::new()]);
        };
        // Máy chủ bản mới lên: lịch tự chạy.
        upgrade().await;
        app.clock().advance(autoxide_kernel::time::Duration::from_hours(25));
        drain(&app).await;
        assert_eq!(lists().await, right);
        // Lượt thứ hai, hôm sau: bù cho event lượt đầu bị tiến trình bản cũ nhận mất.
        kit::forget(&app).await;
        app.clock().advance(autoxide_kernel::time::Duration::from_hours(25));
        drain(&app).await;
        assert_eq!(lists().await, right);
        // Đủ hai lượt thì lịch không phát lại nữa; người vận hành thì bấm được, chỉ người quản lý cả khách.
        kit::forget(&app).await;
        app.clock().advance(autoxide_kernel::time::Duration::from_hours(25));
        drain(&app).await;
        assert_eq!(lists().await[0], Vec::<String>::new());
        refused(&app, "bob", "POST", "/replay", None, (403, "permission_denied")).await;
        refused(&app, "north", "POST", "/replay", None, (403, "org_out_of_scope")).await;
        for _ in 0..2 {
            assert_eq!(ok(&app, "ada", "POST", "/replay", None).await["queued"], true);
        }
        drain(&app).await;
        assert_eq!(lists().await, right);
        let client = app.mcp("ada").await.unwrap();
        let again = autoxide_testkit::tool("inventory.replay_stock", json!({}));
        assert_ne!(client.call_tool(again).await.unwrap().is_error, Some(true));
        client.cancel().await.unwrap();
        // Bán thêm rồi phát lại: điều mới hơn thắng.
        post(&app, adjustment(&open, &pans[0], -1)).await;
        drain(&app).await;
        assert_eq!(lists().await[0], ["C2", "C3", "C4"]);
        audit(&app).await;
    })
    .await
    .unwrap();
}
