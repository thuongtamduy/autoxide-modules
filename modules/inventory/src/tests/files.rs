//! Nhập tồn đầu kỳ, kiểm kê bằng file, xuất tồn và sổ: chạy thử không ghi, lỗi đúng dòng đúng cột, nhập lại không cộng hai lần, file xuất điền số đếm
//! rồi nhập lại được, đúng quyền và chi nhánh.

use autoxide_kernel::access::Scope;
use autoxide_testkit::MemoryStorage;

use self::kit::Storage;
use super::*;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

const IMPORTS: &str = "/kernel/imports";

async fn world(test: &TestDatabase) -> (TestApp, Tree) {
    let tree = Tree::planned();
    let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
    let app = builder(test)
        .member("north", 0x1, tree.a, &grants)
        .publish_users()
        .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
        .build()
        .await
        .unwrap();
    let tree = tree.plant(&app.default_tenant()).await;
    (app, tree)
}

/// Nhập và chạy; trả (số dòng đã ghi, lỗi `dòng cột mã`).
async fn import(
    app: &TestApp,
    who: &str,
    importer: &str,
    csv: &str,
    dry_run: bool,
) -> (i64, Vec<String>) {
    let uri = format!("/api/v1{IMPORTS}?importer={importer}&dry_run={dry_run}");
    let made = app.post(&uri).token(who).bytes(csv.as_bytes().to_vec()).send().await.unwrap();
    assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.text());
    let own = format!("{IMPORTS}/{}", id(&made.json()["data"]));
    drain(app).await;
    let (_, view) = call(app, who, "GET", &own, "*", None).await;
    assert_eq!(view["data"]["status"], "succeeded", "{view}");
    let (_, errors) = call(app, who, "GET", &format!("{own}/errors?limit=100"), "*", None).await;
    let errors = errors["data"].as_array().unwrap().iter().map(|error| {
        format!(
            "{} {} {}",
            error["row"],
            error["column"].as_str().unwrap_or("-"),
            error["code"].as_str().unwrap()
        )
    });
    (view["data"]["rows_written"].as_i64().unwrap(), errors.collect())
}

/// Điền ô `counted` của một dòng trong file `inventory.stock` (người xuất có quyền xem giá vốn, hàng chưa có giá: ba ô sau nó là `0,,`).
fn fill(line: &str, counted: &str) -> String {
    let start = line.strip_suffix(",0,,").unwrap_or_else(|| panic!("{line}"));
    format!("{start}{counted},0,,")
}

async fn export(app: &TestApp, who: &str, exporter: &str) -> String {
    let (_, made) =
        call(app, who, "POST", "/kernel/exports", "*", Some(json!({"exporter": exporter}))).await;
    let own = format!("/kernel/exports/{}", id(&made["data"]));
    drain(app).await;
    let (_, done) = call(app, who, "GET", &own, "*", None).await;
    assert_eq!(done["data"]["status"], "succeeded", "{done}");
    let file = app.get(&format!("/api/v1{own}/download")).token(who).send().await.unwrap();
    file.text().trim_start_matches('\u{feff}').to_owned()
}

#[tokio::test]
async fn ton_dau_ky() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let a = warehouse(&app, "KHO-A", json!({"org_id": tree.a.as_uuid()})).await;
        warehouse(&app, "KHO-B", json!({"org_id": tree.b.as_uuid()})).await;
        let (pan, milk) = (goods(&app, "CHAO").await, milk(&app, "SUA").await);
        goods_at(&app, "CUA-B", Some(tree.b), json!({})).await;
        let good = "warehouse,sku,lot,manufactured_on,expires_on,quantity,unit_cost,currency,reference\n\
            kho-a,chao,,,,10,45000,VND,DK-1\n\
            KHO-A,SUA,L1,,2099-01-01,5,,,DK-1\n\
            KHO-A,SUA,L2,2098-01-01,,6,,,\n";
        assert_eq!(import(&app, "north", "inventory.opening_stock", good, true).await, (0, vec![]));
        assert_eq!(audit(&app).await, 0);
        assert_eq!(import(&app, "north", "inventory.opening_stock", good, false).await, (3, vec![]));
        assert_eq!(numbers(&app, &a, &pan).await, (10, 0, 10));
        assert_eq!(numbers(&app, &a, &milk).await, (11, 0, 11));
        // Nhập lại cùng file: không cộng hai lần.
        let twice = import(&app, "north", "inventory.opening_stock", good, false).await;
        assert_eq!(twice, (0, ["2", "3", "4"].map(|row| format!("{row} - inventory.opening_exists")).to_vec()));
        let bad = "warehouse,sku,lot,manufactured_on,expires_on,quantity,unit_cost,currency\n\
            KHO-B,CHAO,,,,1,,\n\
            KHO-X,CHAO,,,,1,,\n\
            KHO-A,CUA-B,,,,1,,\n\
            KHO-A,KHONG-CO,,,,1,,\n\
            KHO-A,CHAO,,,,0,,\n\
            KHO-A,SUA,,,,1,,\n\
            KHO-A,SUA,L9,,,1,,\n\
            KHO-A,CHAO,L1,,2099-01-01,1,,\n\
            KHO-A,CHAO,,,2099-01-01,1,-5,X\n";
        let expected = [
            "2 warehouse not_found", "3 warehouse not_found", "4 sku not_found", "5 sku not_found", "6 quantity range",
            "7 lot required", "8 expires_on required", "9 lot not_tracked",
            "10 lot required", "10 unit_cost range", "10 currency invalid",
        ];
        for dry_run in [true, false] {
            let (written, mut errors) = import(&app, "north", "inventory.opening_stock", bad, dry_run).await;
            let mut expected = expected.map(str::to_owned).to_vec();
            errors.sort();
            expected.sort();
            assert_eq!((written, errors), (0, expected), "{dry_run}");
        }
        let (_, page) = call(&app, "north", "GET", "/inventory/ledger?reference=DK-1&order=asc", "*", None).await;
        assert_eq!((&page["data"][0]["reason"], &page["data"][0]["unit_cost"]["amount_minor"]), (&json!("opening"), &json!(45_000)));
        audit(&app).await;
        // Thiếu quyền điều chỉnh thì không nhập được gì.
        let uri = format!("{IMPORTS}?importer=inventory.opening_stock");
        assert_eq!(call(&app, "kim", "POST", &uri, "*", None).await.0, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_dien_so_dem_roi_nhap_lai() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let a = warehouse(&app, "KHO-A", json!({"org_id": tree.a.as_uuid()})).await;
        let b = warehouse(&app, "KHO-B", json!({"org_id": tree.b.as_uuid()})).await;
        let (pan, milk) = (goods(&app, "CHAO").await, milk(&app, "SUA").await);
        post(&app, receipt(&a, &pan, 10)).await;
        post(&app, lot_receipt(&a, &milk, 5, "=L1", "2099-01-01")).await;
        post(&app, receipt(&b, &pan, 99)).await;
        let file = export(&app, "north", "inventory.stock").await;
        let lines: Vec<&str> = file.lines().collect();
        // Chỉ kho của nhánh A; mã lô giống công thức được chặn.
        assert_eq!((lines.len(), file.contains("KHO-B")), (3, false), "{file}");
        assert_eq!(
            lines[0],
            "warehouse,sku,name,location,lot,manufactured_on,expires_on,expected,sequence,reserved,counted,cost_known,cost,currency"
        );
        // Bán 2 cái sau lúc xuất; đếm lúc xuất thấy 9 và 6. Dòng không điền thì không đổi gì.
        let mut sold = receipt(&a, &pan, 2);
        (sold["kind"], sold["reason"]) = (json!("issue"), json!("internal_use"));
        post(&app, sold).await;
        let filled: String = lines
            .iter()
            .enumerate()
            .map(|(at, line)| match at {
                0 => format!("{line}\n"),
                _ if line.contains("CHAO") => format!("{}\n", fill(line, "9")),
                _ => format!("{}\n", fill(line, "6")),
            })
            .collect();
        let kept: String = lines.iter().map(|line| format!("{line}\n")).collect();
        assert_eq!(
            import(&app, "north", "inventory.stock_count", &filled, true).await.1,
            Vec::<String>::new()
        );
        assert_eq!(
            import(&app, "north", "inventory.stock_count", &filled, false).await.1,
            Vec::<String>::new()
        );
        assert_eq!(numbers(&app, &a, &pan).await, (7, 0, 7));
        assert_eq!(numbers(&app, &a, &milk).await, (6, 0, 6));
        // Nhập lại cùng file: không trừ hai lần, và nói rõ vì sao.
        let (written, errors) =
            import(&app, "north", "inventory.stock_count", &filled, false).await;
        let again = ["2", "3"].map(|row| format!("{row} - inventory.corrected_since_counted"));
        assert_eq!((written, errors), (0, again.to_vec()));
        // Dòng chưa điền thì qua; thiếu hay bịa số thứ tự thì không.
        assert_eq!(
            import(&app, "north", "inventory.stock_count", &kept, false).await.1,
            Vec::<String>::new()
        );
        let wrong =
            "warehouse,sku,expected,sequence,counted\nKHO-A,CHAO,10,,3\nKHO-A,CHAO,10,999,3\n";
        let (_, errors) = import(&app, "north", "inventory.stock_count", wrong, false).await;
        assert_eq!(errors, ["2 sequence required", "3 sequence range"]);
        assert_eq!(numbers(&app, &a, &pan).await, (7, 0, 7));
        // Không nêu số lúc đếm: đưa về đúng số đếm.
        let plain = "warehouse,sku,counted\nKHO-A,CHAO,4\n";
        assert_eq!(
            import(&app, "north", "inventory.stock_count", plain, false).await.1,
            Vec::<String>::new()
        );
        assert_eq!(numbers(&app, &a, &pan).await.0, 4);
        let lines = [of(&pan, 4)];
        let request = HoldRequest::new(named("orders:1"), tree.a, &lines);
        let held =
            orders(&app).hold(&app.default_tenant(), Actor::system(), request).await.unwrap();
        assert!(matches!(held, Held::Held(_)));
        let (_, page) = call(&app, "ada", "GET", "/inventory/holds", "*", None).await;
        let house = page["data"][0]["lines"][0]["warehouse_id"].as_str().unwrap().to_owned();
        let code = if house == a { "KHO-A" } else { "KHO-B" };
        let less = format!("warehouse,sku,counted\n{code},CHAO,0\n");
        let (_, errors) = import(&app, "ada", "inventory.stock_count", &less, false).await;
        assert_eq!(errors, ["2 - inventory.held_for_orders"]);

        let ledger = export(&app, "north", "inventory.ledger").await;
        assert!(ledger.lines().count() >= 5 && !ledger.contains("KHO-B"), "{ledger}");
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hàng nằm nhầm lô, tất cả đang giữ cho đơn, có cả đơn đặt trước: sửa bằng file hay bằng phiếu đều được, dòng bớt viết trước hay sau cũng vậy.
#[tokio::test]
async fn nham_lo_khi_dang_giu_het() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let house = warehouse(&app, "K1", json!({"allow_backorder": true})).await;
        let milk = milk(&app, "SUA").await;
        for lot in ["A", "B"] {
            post(&app, lot_receipt(&house, &milk, 5, lot, "2099-01-01")).await;
        }
        hold(&app, "orders:1", &[of(&milk, 15)]).await;
        for rows in ["K1,SUA,A,3\nK1,SUA,B,7\n", "K1,SUA,B,5\nK1,SUA,A,5\n"] {
            let csv = format!("warehouse,sku,lot,counted\n{rows}");
            let answer = import(&app, "ada", "inventory.stock_count", &csv, false).await;
            assert_eq!(answer, (2, vec![]));
            assert_eq!(numbers(&app, &house, &milk).await, (10, 15, -5));
        }
        // Mất thật: bị từ chối, rồi nhập lại đúng dòng đó với `take_held`.
        let row = |more: &str| format!("warehouse,sku,lot,counted,take_held\nK1,SUA,A,4,{more}\n");
        let answer = import(&app, "ada", "inventory.stock_count", &row(""), false).await;
        assert_eq!(answer, (0, vec!["2 - inventory.held_for_orders".to_owned()]));
        // Cờ ở dòng chưa điền số đếm thì không có tác dụng gì.
        let blank = format!("{}K1,SUA,B,,yes\n", row(""));
        let (_, errors) = import(&app, "ada", "inventory.stock_count", &blank, false).await;
        assert_eq!(errors, ["2 - inventory.held_for_orders"]);
        assert_eq!(import(&app, "ada", "inventory.stock_count", &row("yes"), false).await, (1, vec![]));
        assert_eq!(numbers(&app, &house, &milk).await, (9, 15, -6));
        post(&app, lot_receipt(&house, &milk, 1, "A", "2099-01-01")).await;
        let own = id(&ok(&app, "ada", "POST", "/counts", Some(json!({"warehouse_id": house}))).await);
        let line = |lot: &str, counted: i64| json!({"variant_id": milk, "counted": counted, "lot": {"code": lot}});
        let lines = |a: i64, b: i64| Some(json!({"lines": [line("A", a), line("B", b)]}));
        let post = format!("/counts/{own}/post");
        ok(&app, "ada", "PUT", &format!("/counts/{own}/lines"), lines(3, 6)).await;
        refused(&app, "ada", "POST", &post, Some(json!({})), (409, "inventory.held_for_orders")).await;
        ok(&app, "ada", "PUT", &format!("/counts/{own}/lines"), lines(3, 7)).await;
        ok(&app, "ada", "POST", &post, Some(json!({}))).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Khi mới dùng: khai giá vốn, nhà cung cấp, số sê-ri bằng file. Chạy thử không ghi, lỗi đúng dòng đúng cột, nhập lại không ghi trùng.
#[tokio::test]
async fn gia_von_nha_cung_cap_so_se_ri() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let a = warehouse(&app, "KHO-A", json!({"org_id": tree.a.as_uuid()})).await;
        let (pan, milk) = (goods(&app, "CHAO").await, milk(&app, "SUA").await);
        post(&app, receipt(&a, &pan, 3)).await;
        post(&app, lot_receipt(&a, &milk, 2, "L1", "2099-01-01")).await;
        let costs = "warehouse,sku,lot,unit_cost,currency,reference\n\
            KHO-A,CHAO,,1500,VND,HD-1\nKHO-A,SUA,L1,700,VND,HD-1\n\
            KHO-A,SUA,L2,700,VND,\nKHO-A,CHAO,,-1,VN,\nKHO-A,CHAO,,1,USD,\n";
        let errors = ["4 - inventory.lot_not_found", "5 unit_cost range", "5 currency invalid", "6 lines.0.currency currency"];
        for (dry_run, written) in [(true, 0), (false, 2), (false, 2)] {
            let (wrote, mut found) = import(&app, "north", "inventory.costs", costs, dry_run).await;
            let mut errors = errors.map(str::to_owned).to_vec();
            found.sort();
            errors.sort();
            assert_eq!((wrote, found), (written, errors));
        }
        assert_eq!(stock(&app, &a, &pan).await["cost"]["amount_minor"], 4_500);
        assert_eq!(stock(&app, &a, &milk).await["cost"]["amount_minor"], 1_400);

        let suppliers = "code,name,tax_code,lead_days,active\nncc-1,Một,0101234567,3,\nNCC-1,Trùng,,,\nNCC-2,Hai,,,false\nx y,Ba,,999,\n";
        let (wrote, mut errors) = import(&app, "north", "inventory.suppliers", suppliers, false).await;
        errors.sort();
        assert_eq!((wrote, errors), (2, ["3 - inventory.supplier_code_taken", "5 code characters", "5 lead_days range"] .map(str::to_owned).to_vec()));
        let mine = listed(&app, "north", "/suppliers").await;
        assert_eq!((mine.len(), &mine[0]["org_id"], &mine[1]["active"]), (2, &json!(tree.a.as_uuid()), &json!(false)));

        let serials = "warehouse,sku,lot,serial\nKHO-A,CHAO,,s1\nKHO-A,CHAO,,S1\nKHO-A,CHAO,,s2\nKHO-A,SUA,L1,m1\nKHO-A,SUA,L1,m2\nKHO-A,SUA,L1,m3\n";
        let (wrote, mut errors) = import(&app, "north", "inventory.serials", serials, false).await;
        errors.sort();
        assert_eq!((wrote, errors), (4, ["3 - inventory.serial_in_stock", "7 - inventory.more_serials_than_goods"].map(str::to_owned).to_vec()));
        let file = export(&app, "north", "inventory.serials").await;
        assert_eq!(file.lines().count(), 5, "{file}");
        // Người không có quyền đổi giá vốn thì không nhập được giá; người không xem được giá thì file xuất bỏ trống.
        let uri = format!("{IMPORTS}?importer=inventory.costs");
        assert_eq!(call(&app, "kim", "POST", &uri, "*", None).await.0, StatusCode::FORBIDDEN);
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// File xuất có bộ lọc, đúng chi nhánh, và không lộ giá vốn cho người không được xem.
#[tokio::test]
async fn xuat_co_loc_va_giau_gia() {
    const SECRET: &str = "7310459";
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let a = warehouse(&app, "KHO-A", json!({"org_id": tree.a.as_uuid()})).await;
        let b = warehouse(&app, "KHO-B", json!({"org_id": tree.b.as_uuid()})).await;
        let pan = goods(&app, "CHAO").await;
        let cost: i64 = SECRET.parse().unwrap();
        for house in [&a, &b] {
            post(&app, priced(house, &pan, 1, cost)).await;
        }
        post(&app, adjustment(&b, &pan, 1)).await;
        let order = |house: &str| json!({"warehouse_id": house, "reference": "PO-7", "lines": [{"variant_id": pan, "quantity": 1, "unit_cost_minor": cost}]});
        for house in [&a, &b] {
            ok(&app, "ada", "POST", "/purchases", Some(order(house))).await;
        }
        let sending = json!({"from_warehouse_id": b, "to_warehouse_id": a, "lines": [{"variant_id": pan, "quantity": 1}]});
        ok(&app, "ada", "POST", "/transfers", Some(sending)).await;
        let filtered = async |who: &str, exporter: &str, filters: Value| {
            let body = json!({"exporter": exporter, "filters": filters});
            let (status, made) = call(&app, who, "POST", "/kernel/exports", "*", Some(body)).await;
            assert!(status.is_success(), "{made}");
            let own = format!("/kernel/exports/{}", id(&made["data"]));
            drain(&app).await;
            let (_, done) = call(&app, who, "GET", &own, "*", None).await;
            assert_eq!(done["data"]["status"], "succeeded", "{done}");
            let file = app.get(&format!("/api/v1{own}/download")).token(who).send().await.unwrap();
            file.text().lines().skip(1).map(str::to_owned).collect::<Vec<_>>()
        };
        for (exporter, filters, rows) in [
            ("inventory.stock", json!({"warehouse_id": a}), 1),
            ("inventory.stock", json!({"org_id": tree.b.as_uuid(), "in_stock": true}), 1),
            ("inventory.stock", json!({"level": "out_of_stock"}), 0),
            ("inventory.stock", json!({"location": "Z"}), 0),
            ("inventory.ledger", json!({"warehouse_id": b}), 3),
            ("inventory.ledger", json!({"kind": "receipt"}), 2),
            ("inventory.ledger", json!({"org_id": tree.a.as_uuid(), "created_from": "2020-01-01", "created_to": "2020-01-02"}), 0),
            ("inventory.purchases", json!({"warehouse_id": a, "status": "open"}), 1),
            ("inventory.purchases", json!({}), 2),
            ("inventory.transfers", json!({"warehouse_id": a, "status": "in_transit", "discrepancy": false}), 1),
            ("inventory.transfers", json!({"created_from": "2999-01-01"}), 0),
        ] {
            let file = filtered("ada", exporter, filters.clone()).await;
            assert_eq!(file.len(), rows, "{exporter} {filters}: {file:?}");
        }
        // Người của nhánh A không lọc ra được kho B.
        assert!(filtered("north", "inventory.stock", json!({"warehouse_id": b})).await.is_empty());
        for exporter in ["inventory.stock", "inventory.ledger", "inventory.purchases", "inventory.transfers"] {
            assert!(filtered("ada", exporter, json!({})).await.join("\n").contains(SECRET), "{exporter}");
            let file = filtered("bob", exporter, json!({})).await.join("\n");
            assert!(!file.is_empty() && !file.contains(SECRET), "{exporter}: {file}");
        }
    })
    .await
    .unwrap();
}

/// Đếm bằng file: phiếu chuyển bị lệch được giải quyết sau lúc xuất file thì số sổ trong file đã cũ.
#[tokio::test]
async fn giai_quyet_phieu_chuyen_sau_khi_xuat_file() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let from = warehouse(&app, "K1", json!({})).await;
        let to = warehouse(&app, "K2", json!({})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&from, &pan, 20)).await;
        let lines = json!([{"variant_id": pan, "quantity": 5}]);
        let sending = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": lines});
        let sent = ok(&app, "ada", "POST", "/transfers", Some(sending)).await;
        let own = format!("/transfers/{}", id(&sent));
        let more = json!({"accept_extra": true, "lines": [{"line_id": sent["lines"][0]["id"], "received": 7}]});
        ok(&app, "ada", "POST", &format!("{own}/receive"), Some(more)).await;
        let file = export(&app, "ada", "inventory.stock").await;
        let head = file.lines().next().unwrap();
        let line = file.lines().find(|line| line.starts_with("K1,CHAO")).unwrap();
        let filled = format!("{head}\n{}\n", fill(line, "13"));
        ok(&app, "ada", "POST", &format!("{own}/settle"), Some(json!({"deduct_extra": true}))).await;
        let (written, errors) = import(&app, "ada", "inventory.stock_count", &filled, false).await;
        assert_eq!((written, errors), (0, vec!["2 - inventory.corrected_since_counted".to_owned()]));
        assert_eq!(numbers(&app, &from, &pan).await.0, 13);
        audit(&app).await;
    })
    .await
    .unwrap();
}
