//! Nhập mã, xuất mã, lượt dùng và chương trình: lỗi đúng dòng đúng cột, nhập lại không ghi hai lần, bộ lọc lọc thật, đúng quyền và chi nhánh.

use autoxide_kernel::access::Scope;
use autoxide_testkit::MemoryStorage;

use self::kit::Storage;
use super::*;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

/// Nhập và chạy; trả (số dòng đã ghi, lỗi `dòng cột mã`).
async fn import(app: &TestApp, who: &str, csv: &str, dry_run: bool) -> (i64, Vec<String>) {
    let uri = format!("/api/v1/kernel/imports?importer=promotions.codes&dry_run={dry_run}");
    let made = app.post(&uri).token(who).bytes(csv.as_bytes().to_vec()).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    let own = format!("/kernel/imports/{}", id(&made.json()["data"]));
    drain(app).await;
    let view = ok(app, who, "GET", &own, None).await;
    assert_eq!(view["status"], "succeeded", "{view}");
    let errors = call(app, who, "GET", &format!("{own}/errors?limit=100"), None).await.1;
    let errors = errors["data"].as_array().unwrap().iter().map(|error| {
        let column = error["column"].as_str().unwrap_or("-");
        format!("{} {column} {}", error["row"], error["code"].as_str().unwrap())
    });
    (view["rows_written"].as_i64().unwrap(), errors.collect())
}

/// Các dòng của file, mỗi dòng theo tên cột.
async fn export(
    app: &TestApp,
    who: &str,
    exporter: &str,
    filters: Value,
) -> Vec<BTreeMap<String, String>> {
    let body = json!({"exporter": exporter, "filters": filters});
    let made = ok(app, who, "POST", "/kernel/exports", Some(body)).await;
    let own = format!("/kernel/exports/{}", id(&made));
    drain(app).await;
    let done = ok(app, who, "GET", &own, None).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let file = app.get(&format!("/api/v1{own}/download")).token(who).send().await.unwrap().text();
    let mut lines = file
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| line.split(',').map(str::to_owned).collect::<Vec<_>>());
    let head = lines.next().unwrap();
    lines.map(|cells| head.iter().cloned().zip(cells).collect()).collect()
}

fn column(rows: &[BTreeMap<String, String>], name: &str) -> Vec<String> {
    rows.iter().map(|row| row[name].clone()).collect()
}

struct World {
    app: TestApp,
    tree: Tree,
    a: String,
    b: String,
}

async fn world(test: &TestDatabase) -> World {
    let tree = Tree::planned();
    let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
    let app = builder(test)
        .user("boss", BOSS, &everything())
        .user("reader", 0x4ead, &["promotions.read"])
        .member("north", 0x1, tree.a, &grants)
        .publish_users()
        .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
        .build()
        .await
        .unwrap();
    app.clock().set(at(OPENING));
    let tree = tree.plant(&app.default_tenant()).await;
    settle_in(&app, tree.root.as_uuid(), json!({})).await;
    let a = runs_at(&app, tree.a.as_uuid(), json!({"name": "Của A", "trigger": "code"})).await;
    let b = runs_at(&app, tree.b.as_uuid(), json!({"name": "Của B", "trigger": "code"})).await;
    World { app, tree, a, b }
}

#[tokio::test]
async fn nhap_ma_roi_xuat_lai() {
    TestDatabase::run(async |test| {
        let World { app, a, b, .. } = world(test).await;
        let good = format!(
            "program_id,code,max_uses,max_uses_per_buyer,expires_at,note\n\
             {a},in-001,1,,2026-08-25T00:00:00Z,đợt in\n{a},IN 002,1,,,\n{a},IN003,,2,,\n"
        );
        assert_eq!(import(&app, "north", &good, true).await, (0, vec![]));
        assert_eq!(import(&app, "north", &good, false).await, (3, vec![]));
        let twice = import(&app, "north", &good, false).await;
        assert_eq!(twice, (0, ["2", "3", "4"].map(|row| format!("{row} - promotions.code_exists")).to_vec()));
        // Trùng trong cùng một file: dòng đầu được, dòng sau bị từ chối.
        let bad = format!(
            "program_id,code,max_uses\n{b},CUAB1,\n{},KHONG1,\n{a},ab,\n{a},SAI1,0\n{a},DOI1,\n{a},doi-1,\n",
            Uuid::from_u128(5)
        );
        let (written, mut errors) = import(&app, "north", &bad, false).await;
        errors.sort();
        assert_eq!((written, errors), (1, vec![
            "2 - promotions.program_not_found".to_owned(),
            "3 - promotions.program_not_found".to_owned(),
            "4 code format".to_owned(),
            "5 max_uses range".to_owned(),
            "7 - promotions.code_exists".to_owned(),
        ]));
        let rows = export(&app, "north", "promotions.codes", json!({"program_id": a})).await;
        assert_eq!(column(&rows, "code"), ["IN001", "IN002", "IN003", "DOI1"]);
        assert_eq!(column(&rows, "max_uses"), ["1", "1", "", ""]);
        ok(&app, "boss", "POST", "/promotions/codes", Some(json!({"program_id": b, "code": "CUAB2", "terms": {"active": false}}))).await;
        // Chi nhánh A không thấy mã của B, kể cả khi lọc thẳng theo chương trình đó.
        assert_eq!(export(&app, "north", "promotions.codes", json!({"program_id": b})).await.len(), 0);
        assert_eq!(column(&export(&app, "boss", "promotions.codes", json!({"active": false})).await, "code"), ["CUAB2"]);
        assert_eq!(export(&app, "boss", "promotions.codes", json!({"used": true})).await.len(), 0);
        let body = json!({"exporter": "promotions.codes"});
        assert_eq!(call(&app, "reader", "POST", "/kernel/exports", Some(body)).await.0.as_u16(), 403);
    })
    .await
    .unwrap();
}

/// Lượt dùng và chương trình: đủ con số cho hồ sơ, không có gì về người mua.
#[tokio::test]
async fn xuat_luot_dung_va_ho_so() {
    TestDatabase::run(async |test| {
        let World { app, tree, a, b } = world(test).await;
        let (_, goods) = goods_at(&app, "DV", 100_000, None, json!({"kind": "service"})).await;
        for (program, code, org, key) in [(&a, "MAA", tree.a, "1"), (&b, "MAB", tree.b, "2"), (&a, "MAA", tree.a1, "3")] {
            let body = json!({"program_id": program, "code": code, "terms": {}});
            call(&app, "boss", "POST", "/promotions/codes", Some(body)).await;
            let body = json!({"key": key, "org_id": org.as_uuid(), "name": "Ada Example", "phone": "0912345678", "lines": [{"variant_id": goods, "quantity": 1}],
                "payment_method": "cod", "discount_codes": [code]});
            ok(&app, "boss", "POST", "/orders", Some(body)).await;
            app.clock().advance(Duration::from_days(1));
        }
        let all = export(&app, "boss", "promotions.uses", json!({})).await;
        assert_eq!(column(&all, "discount_minor"), ["10000", "10000", "10000"]);
        assert!(!format!("{all:?}").contains("Example"));
        let days = async |filters: Value| export(&app, "boss", "promotions.uses", filters).await.len();
        assert_eq!(days(json!({"from": "2026-08-21", "to": "2026-08-21"})).await, 1);
        assert_eq!(days(json!({"from": "2026-08-21"})).await, 2);
        assert_eq!(days(json!({"org_id": tree.a1.as_uuid(), "status": "held"})).await, 1);
        assert_eq!(days(json!({"program_id": b})).await, 1);
        assert_eq!(column(&export(&app, "north", "promotions.uses", json!({})).await, "program"), ["Của A", "Của A"]);
        let file = export(&app, "north", "promotions.programs", json!({"from": "2026-08-20", "to": "2026-08-20"})).await;
        assert_eq!(file.len(), 1);
        let row = &file[0];
        for (name, value) in [("name", "Của A"), ("percent", "10"), ("phase", "running"), ("uses", "2"), ("discount_minor", "20000"),
            ("orders_total_minor", "180000"), ("exemption", "none"), ("seller_name", "Cửa hàng Ví Dụ"), ("area", "Toàn quốc")] {
            assert_eq!(row[name], value, "{name}");
        }
        assert_eq!(export(&app, "boss", "promotions.programs", json!({"from": "2026-09-01"})).await.len(), 0);
        assert_eq!(export(&app, "boss", "promotions.programs", json!({"org_id": tree.b.as_uuid(), "status": "active"})).await.len(), 1);
    })
    .await
    .unwrap();
}
