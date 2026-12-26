//! Phiếu nhập, xuất, điều chỉnh: số tồn đi cùng sổ, lô và hạn dùng, không lấy quá số có, không lấy nhầm hàng của đơn.

use autoxide_kernel::time::{Duration, Timestamp};

use super::*;

#[tokio::test]
async fn nhap_xuat_dieu_chinh_di_cung_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        let mut body = receipt(&house, &pan, 10);
        body["reference"] = json!("PN-1");
        body["lines"][0]["unit_cost"] = json!({"amount_minor": 45_000, "currency": "VND"});
        let made = post(&app, body).await;
        let issue = json!({"warehouse_id": house, "kind": "issue", "reason": "damage",
            "lines": [{"variant_id": pan, "quantity": 3}]});
        ok(&app, "kim", "POST", "/movements", Some(issue)).await;
        post(&app, adjustment(&house, &pan, 2)).await;
        post(&app, adjustment(&house, &pan, -4)).await;
        assert_eq!(numbers(&app, &house, &pan).await, (5, 0, 5));
        assert_eq!(audit(&app).await, 4);

        let (_, page) = call(&app, "ada", "GET", "/inventory/ledger?order=asc", "*", None).await;
        let lines = page["data"].as_array().unwrap();
        let first = &lines[0];
        assert_eq!(first["source_id"], made["id"]);
        assert_eq!((&first["kind"], &first["reference"]), (&json!("receipt"), &json!("PN-1")));
        assert_eq!(first["unit_cost"], json!({"amount_minor": 45_000, "currency": "VND"}));
        assert_eq!(first["created_by"], json!(Uuid::from_u128(ADA)));
        assert_eq!(first["goods"]["sku"], "CHAO");
        let after: Vec<i64> = lines.iter().map(|l| l["on_hand_after"].as_i64().unwrap()).collect();
        assert_eq!(after, [10, 7, 9, 5]);
        // Thủ kho không có quyền xem giá nhập: có dòng, không có giá.
        let (_, page) = call(&app, "kim", "GET", "/inventory/ledger?order=asc", "*", None).await;
        assert_eq!(page["data"][0]["unit_cost"], Value::Null);
        let uri = format!("/inventory/ledger?source_id={}", made["id"].as_str().unwrap());
        let (_, page) = call(&app, "ada", "GET", &uri, "*", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lenh_sai_khong_ghi_gi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        let lid = goods(&app, "VUNG").await;
        post(&app, receipt(&house, &pan, 5)).await;
        // Dòng thứ hai thiếu hàng: dòng đầu cũng không được ghi.
        let both = json!({"warehouse_id": house, "kind": "issue", "reason": "sample",
            "lines": [{"variant_id": pan, "quantity": 2}, {"variant_id": lid, "quantity": 1}]});
        refused(&app, "ada", "POST", "/movements", Some(both), (409, "inventory.not_on_hand")).await;
        let much = adjustment(&house, &pan, -6);
        refused(&app, "ada", "POST", "/movements", Some(much), (409, "inventory.not_on_hand")).await;
        assert_eq!(numbers(&app, &house, &pan).await, (5, 0, 5));

        let mut body = json!({"warehouse_id": house, "kind": "x", "reason": "y", "lines": [
            {"variant_id": pan, "quantity": 0}, {"variant_id": pan, "quantity": 1, "unit_cost": {"amount_minor": -1, "currency": "VND"}}]});
        let answer = refused(&app, "ada", "POST", "/movements", Some(body.clone()), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["kind:choice", "reason:choice", "lines.0.quantity:range", "lines.1.unit_cost:not_allowed", "lines.1.unit_cost:range"]);
        body = receipt(&house, &pan, 1);
        body["reason"] = json!("other");
        let answer = refused(&app, "ada", "POST", "/movements", Some(body), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["note:required"]);
        // Số lớn không tràn.
        let huge = receipt(&house, &pan, i64::MAX);
        refused(&app, "ada", "POST", "/movements", Some(huge), (422, "validation_failed")).await;
        let least = adjustment(&house, &pan, i64::MIN);
        refused(&app, "ada", "POST", "/movements", Some(least), (422, "validation_failed")).await;

        // Quyền: đọc không ghi được, thủ kho không điều chỉnh được.
        refused(&app, "bob", "POST", "/movements", Some(receipt(&house, &pan, 1)), (403, "permission_denied")).await;
        refused(&app, "kim", "POST", "/movements", Some(adjustment(&house, &pan, 1)), (403, "permission_denied")).await;
        let nowhere = receipt(&Uuid::now_v7().to_string(), &pan, 1);
        refused(&app, "ada", "POST", "/movements", Some(nowhere), (404, "inventory.warehouse_not_found")).await;
        let nothing = receipt(&house, &Uuid::now_v7().to_string(), 1);
        refused(&app, "ada", "POST", "/movements", Some(nothing), (404, "inventory.variant_not_found")).await;
        assert_eq!(audit(&app).await, 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hang_so_dich_vu_combo_khong_co_ton() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        for kind in ["service", "digital", "bundle"] {
            let body = json!({"kind": kind, "translations": [{"locale": "vi", "name": kind}], "variants": [{"sku": kind}]});
            let (_, made) = call(&app, "ada", "POST", "/catalog/products", "*", Some(body)).await;
            let variant = id(&made["data"]["variants"][0]);
            let body = receipt(&house, &variant, 1);
            refused(&app, "ada", "POST", "/movements", Some(body), (409, "inventory.not_stocked")).await;
        }
    })
    .await
    .unwrap();
}

/// Lô: bắt buộc nêu lúc nhập, hạn tính từ ngày sản xuất, một mã một hạn; xuất thì lô gần hết hạn đi trước.
#[tokio::test]
async fn lo_va_han_dung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(Timestamp::parse_rfc3339("2026-06-01T03:00:00Z").unwrap());
        let (house, milk) = (warehouse(&app, "K1", json!({})).await, milk(&app, "SUA").await);
        let answer = refused(&app, "ada", "POST", "/movements", Some(receipt(&house, &milk, 1)), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["lines.0.lot:required"]);
        let mut body = receipt(&house, &milk, 1);
        body["lines"][0]["lot"] = json!({"code": "L0"});
        let answer = refused(&app, "ada", "POST", "/movements", Some(body.clone()), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["lines.0.lot.expires_on:required"]);
        body["lines"][0]["lot"] = json!({"code": "L0", "manufactured_on": "2026-05-02", "expires_on": "2026-05-01"});
        let answer = refused(&app, "ada", "POST", "/movements", Some(body), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["lines.0.lot.expires_on:range"]);

        post(&app, lot_receipt(&house, &milk, 5, "late", "2026-12-31")).await;
        post(&app, lot_receipt(&house, &milk, 5, "soon", "2026-07-01")).await;
        // Hạn = ngày sản xuất + 6 tháng của `catalog`.
        let mut made = receipt(&house, &milk, 5);
        made["lines"][0]["lot"] = json!({"code": "made", "manufactured_on": "2026-03-10"});
        post(&app, made).await;
        let clash = lot_receipt(&house, &milk, 1, "SOON", "2026-07-02");
        refused(&app, "ada", "POST", "/movements", Some(clash), (409, "inventory.lot_mismatch")).await;
        // Cùng lô, không phải gõ lại hạn.
        let mut again = receipt(&house, &milk, 1);
        again["lines"][0]["lot"] = json!({"code": " soon "});
        post(&app, again).await;

        let issue = json!({"warehouse_id": house, "kind": "issue", "reason": "sample", "lines": [{"variant_id": milk, "quantity": 8}]});
        post(&app, issue).await;
        let left = async || {
            let (_, page) = call(&app, "ada", "GET", "/inventory/lots?order=asc", "*", None).await;
            let lots = page["data"].as_array().unwrap().iter();
            lots.map(|lot| format!("{} {} {}", lot["code"].as_str().unwrap(), lot["expires_on"].as_str().unwrap(), lot["on_hand"])).collect::<Vec<_>>()
        };
        assert_eq!(left().await, ["LATE 2026-12-31 5", "SOON 2026-07-01 0", "MADE 2026-09-10 3"]);

        // Nêu lô thì lấy đúng lô đó; lô không có thì 404.
        let named = |lot: &str, quantity: i64| json!({"warehouse_id": house, "kind": "issue", "reason": "sample",
            "lines": [{"variant_id": milk, "quantity": quantity, "lot": {"code": lot}}]});
        post(&app, named("late", 1)).await;
        refused(&app, "ada", "POST", "/movements", Some(named("late", 5)), (409, "inventory.not_on_hand")).await;
        refused(&app, "ada", "POST", "/movements", Some(named("nope", 1)), (404, "inventory.lot_not_found")).await;

        // Qua hạn: hàng còn đó nhưng không bán, không tự xuất; nêu đúng lô thì bỏ ra được.
        app.clock().advance(Duration::from_hours(24 * 120));
        let row = stock(&app, &house, &milk).await;
        assert_eq!((&row["on_hand"], &row["expired"], &row["available"]), (&json!(7), &json!(3), &json!(4)));
        let all = json!({"warehouse_id": house, "kind": "issue", "reason": "sample", "lines": [{"variant_id": milk, "quantity": 5}]});
        refused(&app, "ada", "POST", "/movements", Some(all), (409, "inventory.not_on_hand")).await;
        let mut gone = named("made", 3);
        gone["reason"] = json!("expired");
        post(&app, gone).await;
        assert_eq!(numbers(&app, &house, &milk).await, (4, 0, 4));
        let (_, page) = call(&app, "ada", "GET", "/inventory/lots?expires_before=2026-10-01&in_stock=true", "*", None).await;
        assert_eq!(page["data"], json!([]));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hàng đang giữ cho đơn không bị xuất, điều chỉnh mất mà không ai nói rõ.
#[tokio::test]
async fn khong_lay_nham_hang_cua_don() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        hold(&app, "orders:1", &[of(&pan, 4)]).await;
        let code = (409, "inventory.held_for_orders");
        refused(&app, "ada", "POST", "/movements", Some(adjustment(&house, &pan, -2)), code).await;
        let mut issue = adjustment(&house, &pan, 2);
        issue["kind"] = json!("issue");
        refused(&app, "ada", "POST", "/movements", Some(issue.clone()), code).await;
        // Lấy vào hàng của đơn là quyền điều chỉnh, dù ghi dưới tên phiếu xuất.
        issue["take_held"] = json!(true);
        refused(&app, "kim", "POST", "/movements", Some(issue.clone()), (403, "permission_denied"))
            .await;
        post(&app, issue).await;
        assert_eq!(numbers(&app, &house, &pan).await, (3, 4, -1));
        // Đơn giờ thiếu hàng: trừ thì báo, không cho số âm.
        let error = orders(&app)
            .commit(&app.default_tenant(), Actor::system(), named("orders:1"))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "inventory.goods_not_here");
        assert_eq!(numbers(&app, &house, &pan).await, (3, 4, -1));
        post(&app, receipt(&house, &pan, 1)).await;
        orders(&app)
            .commit(&app.default_tenant(), Actor::system(), named("orders:1"))
            .await
            .unwrap();
        assert_eq!(numbers(&app, &house, &pan).await, (0, 0, 0));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Phiếu điều chỉnh ghi đúng thứ tự người lập viết, và xét hàng của đơn một lần cho cả phiếu: chuyển số giữa hai lô thì qua, giảm thật thì không.
#[tokio::test]
async fn dieu_chinh_giua_hai_lo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, milk) = (warehouse(&app, "K1", json!({})).await, milk(&app, "SUA").await);
        post(&app, lot_receipt(&house, &milk, 10, "L1", "2099-01-01")).await;
        let lots = async || {
            let page = ok(&app, "ada", "GET", "/lots?order=asc", None).await;
            let lots = page.as_array().unwrap().iter();
            lots.map(|lot| (lot["code"].as_str().unwrap().to_owned(), lot["on_hand"].as_i64().unwrap()))
                .collect::<Vec<_>>()
        };
        let line = |quantity: i64, lot: Value| json!({"variant_id": milk, "quantity": quantity, "lot": lot});
        let change = |lines: Value| {
            let mut body = adjustment(&house, &milk, 1);
            body["lines"] = lines;
            body
        };
        // Bớt theo hạn trước, rồi mới thêm lô gần hạn hơn: không được bớt vào chính lô vừa thêm.
        let near = json!({"code": "L0", "expires_on": "2098-01-01"});
        post(&app, change(json!([line(-5, Value::Null), line(5, near)]))).await;
        let named = |a: i64, b: i64| vec![("L1".to_owned(), a), ("L0".to_owned(), b)];
        assert_eq!(lots().await, named(5, 5));
        hold(&app, "orders:1", &[of(&milk, 9)]).await;
        let swap = |lost: i64| change(json!([line(-lost, json!({"code": "L1"})), line(3, json!({"code": "L0"}))]));
        post(&app, swap(4)).await;
        assert_eq!(lots().await, named(1, 8));
        refused(&app, "ada", "POST", "/movements", Some(change(json!([line(-1, json!({"code": "L1"}))]))), (409, "inventory.held_for_orders")).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}
