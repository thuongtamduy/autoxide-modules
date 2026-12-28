//! Giá vốn: bình quân sau từng lần nhập, đích danh theo lô, phần chưa biết giá đi trước, khai lại giá, giá của đơn, ai được xem. Mọi số ở đây tính tay.

use super::*;
use crate::api::{ReturnRequest, StockQuery};

/// (số cái biết giá, tổng giá vốn) của biến thể ở kho.
async fn worth(app: &TestApp, house: &str, variant: &str) -> (i64, i64) {
    let cost = stock(app, house, variant).await["cost"].take();
    (cost["goods"].as_i64().unwrap_or(0), cost["amount_minor"].as_i64().unwrap_or(0))
}

fn issue(house: &str, variant: &str, quantity: i64) -> Value {
    json!({"warehouse_id": house, "kind": "issue", "reason": "internal_use",
        "lines": [{"variant_id": variant, "quantity": quantity}]})
}

fn setting(house: &str, variant: &str, cost: Value) -> Value {
    let mut line = json!({"variant_id": variant});
    for (name, value) in cost.as_object().unwrap() {
        line[name] = value.clone();
    }
    json!({"warehouse_id": house, "currency": "VND", "reference": "HD-9", "lines": [line]})
}

#[tokio::test]
async fn binh_quan_sau_tung_lan_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, priced(&house, &pan, 10, 45_000)).await;
        post(&app, priced(&house, &pan, 3, 46_000)).await;
        // 450.000 + 138.000.
        assert_eq!(worth(&app, &house, &pan).await, (13, 588_000));
        let out = post(&app, issue(&house, &pan, 4)).await;
        // 588.000 × 4 / 13 = 180.923,07…
        assert_eq!(worth(&app, &house, &pan).await, (9, 407_077));
        let line = &listed(&app, "ada", &format!("/ledger?source_id={}", id(&out))).await[0];
        assert_eq!(
            line["cost_change"],
            json!({"goods": -4, "amount_minor": -180_923, "currency": "VND"})
        );
        let costs = ok(&app, "ada", "GET", &format!("/unit-costs?variant_ids={pan}"), None).await;
        // 407.077 / 9 = 45.230,7…
        assert_eq!(
            costs,
            json!([{"variant_id": pan, "amount_minor": 45_231, "currency": "VND", "goods": 9}])
        );
        post(&app, issue(&house, &pan, 9)).await;
        assert_eq!(numbers(&app, &house, &pan).await.0, 0);
        let costs = ok(&app, "ada", "GET", &format!("/unit-costs?variant_ids={pan}"), None).await;
        assert_eq!(costs, json!([]));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hàng chưa biết giá không bao giờ được đoán: nó đi trước, và phần đã biết giữ nguyên giá. Hàng tìm thấy thêm chỉ có giá khi cả lô đã biết.
#[tokio::test]
async fn hang_chua_biet_gia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 5)).await;
        post(&app, priced(&house, &pan, 5, 100)).await;
        assert_eq!(worth(&app, &house, &pan).await, (5, 500));
        post(&app, adjustment(&house, &pan, 1)).await;
        assert_eq!(worth(&app, &house, &pan).await, (5, 500));
        post(&app, issue(&house, &pan, 5)).await;
        assert_eq!(worth(&app, &house, &pan).await, (5, 500));
        // Còn 6 cái, 5 cái biết giá: lấy 2 thì một cái chưa biết giá và một cái 100.
        post(&app, issue(&house, &pan, 2)).await;
        assert_eq!(worth(&app, &house, &pan).await, (4, 400));
        post(&app, adjustment(&house, &pan, 2)).await;
        assert_eq!(worth(&app, &house, &pan).await, (6, 600));
        // Hàng cho không là giá 0, khác với chưa biết.
        post(&app, priced(&house, &pan, 6, 0)).await;
        assert_eq!(worth(&app, &house, &pan).await, (12, 600));
        audit(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_lai_gia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, receipt(&house, &pan, 8)).await;
        let add = |minor: i64| Some(setting(&house, &pan, json!({"add_minor": minor})));
        let each = |minor: i64| Some(setting(&house, &pan, json!({"unit_cost_minor": minor})));
        refused(&app, "ada", "POST", "/costs", add(10), (409, "inventory.cost_unknown")).await;
        let made = ok(&app, "ada", "POST", "/costs", each(1_000)).await;
        assert_eq!((&made["kind"], &made["reference"]), (&json!("cost"), &json!("HD-9")));
        assert_eq!(worth(&app, &house, &pan).await, (8, 8_000));
        ok(&app, "ada", "POST", "/costs", add(500)).await;
        assert_eq!(worth(&app, &house, &pan).await, (8, 8_500));
        refused(&app, "ada", "POST", "/costs", add(-8_501), (409, "inventory.cost_below_zero"))
            .await;
        ok(&app, "ada", "POST", "/costs", add(-8_500)).await;
        assert_eq!(worth(&app, &house, &pan).await, (8, 0));
        ok(&app, "ada", "POST", "/costs", each(7)).await;
        assert_eq!(worth(&app, &house, &pan).await, (8, 56));
        assert_eq!(numbers(&app, &house, &pan).await, (8, 0, 8));
        for (body, field) in [
            (setting(&house, &pan, json!({})), "lines.0.unit_cost_minor:required"),
            (
                setting(&house, &pan, json!({"unit_cost_minor": 1, "add_minor": 1})),
                "lines.0.unit_cost_minor:required",
            ),
            (setting(&house, &pan, json!({"unit_cost_minor": -1})), "lines.0.unit_cost:range"),
        ] {
            let answer =
                refused(&app, "ada", "POST", "/costs", Some(body), (422, "validation_failed"))
                    .await;
            assert_eq!(problems(&answer), [field]);
        }
        let mut dollars = setting(&house, &pan, json!({"unit_cost_minor": 1}));
        dollars["currency"] = json!("USD");
        let answer =
            refused(&app, "ada", "POST", "/costs", Some(dollars), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["lines.0.currency:currency"]);
        let mut dollars = priced(&house, &pan, 1, 5);
        dollars["lines"][0]["unit_cost"]["currency"] = json!("USD");
        let answer =
            refused(&app, "ada", "POST", "/movements", Some(dollars), (422, "validation_failed"))
                .await;
        assert_eq!(problems(&answer), ["lines.0.unit_cost.currency:currency"]);
        let empty = goods(&app, "HET").await;
        let body = setting(&house, &empty, json!({"unit_cost_minor": 1}));
        refused(&app, "ada", "POST", "/costs", Some(body), (409, "inventory.not_on_hand")).await;
        refused(&app, "kim", "POST", "/costs", each(1), (403, "permission_denied")).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Hàng theo lô mang giá của đúng lô nó đi ra; đơn hàng biết giá vốn của mình; hàng về mang lại đúng giá đó.
#[tokio::test]
async fn don_hang_mang_gia_cua_lo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, milk) = (warehouse(&app, "K1", json!({})).await, milk(&app, "SUA").await);
        for (lot, day, unit) in [("RE", "2098-01-01", 100), ("DAT", "2099-01-01", 900)] {
            let mut body = lot_receipt(&house, &milk, 3, lot, day);
            body["lines"][0]["unit_cost"] = json!({"amount_minor": unit, "currency": "VND"});
            post(&app, body).await;
        }
        let held = hold(&app, "orders:1", &[of(&milk, 4)]).await;
        assert!(held.lines.iter().all(|line| line.cost.is_none()));
        let tenant = app.default_tenant();
        let gone = orders(&app).commit(&tenant, Actor::system(), named("orders:1")).await.unwrap();
        let total = |hold: &Hold| {
            let costs = hold.lines.iter().filter_map(|line| line.cost);
            costs
                .map(|cost| (cost.goods, cost.amount_minor))
                .fold((0, 0), |all, one| (all.0 + one.0, all.1 + one.1))
        };
        // 3 cái lô rẻ, 1 cái lô đắt.
        assert_eq!(total(&gone), (4, 1_200));
        let query = [uuid(&milk)];
        let costs =
            orders(&app).unit_costs(&tenant, StockQuery::new(root(&app), &query)).await.unwrap();
        assert_eq!((costs.len(), costs[0].amount_minor, costs[0].goods), (1, 900, 2));
        let lines = [of(&milk, 4)];
        let request = ReturnRequest::new("r1", named("orders:1"), &lines);
        let back = orders(&app).take_back(&tenant, Actor::system(), request).await.unwrap();
        assert_eq!(total(&back), (0, 0));
        let costs =
            orders(&app).unit_costs(&tenant, StockQuery::new(root(&app), &query)).await.unwrap();
        // 3 × 100 + 3 × 900 trên 6 cái.
        assert_eq!((costs[0].amount_minor, costs[0].goods), (500, 6));
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Giá vốn là bí mật kinh doanh: người đọc kho không có quyền xem giá thì không thấy nó ở bất cứ câu trả lời nào.
#[tokio::test]
async fn khong_quyen_thi_khong_thay_gia() {
    const SECRET: i64 = 7_310_459;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let from = warehouse(&app, "K1", json!({})).await;
        let to = warehouse(&app, "K2", json!({})).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, priced(&from, &pan, 3, SECRET)).await;
        let order = json!({"warehouse_id": from, "lines": [{"variant_id": pan, "quantity": 1, "unit_cost_minor": SECRET}]});
        ok(&app, "ada", "POST", "/purchases", Some(order)).await;
        let sending = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 1}]});
        ok(&app, "ada", "POST", "/transfers", Some(sending)).await;
        let held = json!({"key": "h", "org_id": root(&app).as_uuid(), "lines": [{"variant_id": pan, "quantity": 1}]});
        let held = id(&ok(&app, "ada", "POST", "/holds", Some(held)).await);
        ok(&app, "ada", "POST", &format!("/holds/{held}/commit"), None).await;
        let seen = SECRET.to_string();
        for (uri, ada_sees) in [
            ("/lots", false), ("/ledger", true), ("/purchases", true), ("/stock", true),
            ("/transfers", false), ("/holds", false), ("/serials", false),
        ] {
            for (who, sees) in [("ada", ada_sees), ("bob", false)] {
                let (status, page) = call(&app, who, "GET", &format!("/inventory{uri}"), "*", None).await;
                assert!(status.is_success());
                assert_eq!(page.to_string().contains(&seen), sees, "{who} {uri} {page}");
            }
        }
        let uri = format!("/unit-costs?variant_ids={pan}");
        refused(&app, "bob", "GET", &uri, None, (403, "permission_denied")).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Gọi lại lần cộng cước cùng khoá thì cộng một lần; cùng khoá mà nội dung khác thì báo.
#[tokio::test]
async fn cong_cuoc_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, priced(&house, &pan, 10, 100)).await;
        let add = |minor: i64| {
            let mut body = setting(&house, &pan, json!({"add_minor": minor}));
            body["key"] = json!("CUOC-1");
            Some(body)
        };
        let first = ok(&app, "ada", "POST", "/costs", add(500)).await;
        assert_eq!(ok(&app, "ada", "POST", "/costs", add(500)).await["id"], first["id"]);
        assert_eq!(worth(&app, &house, &pan).await, (10, 1_500));
        refused(&app, "ada", "POST", "/costs", add(501), (409, "inventory.key_reused")).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Combo có một món là dịch vụ: giá vốn của combo là của các món CÓ giá vốn.
#[tokio::test]
async fn gia_von_combo_co_dich_vu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        post(&app, priced(&house, &pan, 3, 100)).await;
        let make = async |kind: &str, sku: &str| {
            let body = json!({"kind": kind, "translations": [{"locale": "vi", "name": sku}], "variants": [{"sku": sku, "price": {"amount_minor": 5}}]});
            let (_, made) = call(&app, "ada", "POST", "/catalog/products", "*", Some(body)).await;
            (id(&made["data"]), id(&made["data"]["variants"][0]))
        };
        let (gift, wrap) = make("service", "GOI").await;
        call(&app, "ada", "POST", &format!("/catalog/products/{gift}/put-on-sale"), "*", None).await;
        let (product, set) = make("bundle", "BO").await;
        let inside = json!({"components": [{"variant_id": pan, "quantity": 2}, {"variant_id": wrap, "quantity": 1}]});
        let uri = format!("/catalog/products/{product}/variants/{set}/components");
        let (status, answer) = call(&app, "ada", "PUT", &uri, "*", Some(inside)).await;
        assert!(status.is_success(), "{answer}");
        let ids = [uuid(&set)];
        let tenant = app.default_tenant();
        let costs = orders(&app).unit_costs(&tenant, StockQuery::new(root(&app), &ids)).await.unwrap();
        assert_eq!(costs.first().map(|one| one.amount_minor), Some(200));
    })
    .await
    .unwrap();
}

/// Số rất lớn: từ chối, không 5xx, không tràn.
#[tokio::test]
async fn so_rat_lon() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (house, pan) = (warehouse(&app, "K1", json!({})).await, goods(&app, "CHAO").await);
        let bad = async |name: &str, uri: &str, version: &str, body: Value| {
            let (status, answer) = call(&app, "ada", "POST", &format!("/inventory{uri}"), version, Some(body)).await;
            assert!(status.as_u16() < 500, "{name} {answer}");
        };
        bad("nhap", "/movements", "*", priced(&house, &pan, 4, i64::MAX)).await;
        bad("nhap to", "/movements", "*", priced(&house, &pan, 1_000_000_000, 9_000_000_000)).await;
        post(&app, receipt(&house, &pan, 3)).await;
        let full = json!({"unit_cost_minor": 3_000_000_000_000_000_i64});
        ok(&app, "ada", "POST", "/costs", Some(setting(&house, &pan, full))).await;
        // Lô đã đầy trần: hàng vẫn vào, cái mới chưa biết giá, giá cũ còn nguyên.
        post(&app, priced(&house, &pan, 1, 1)).await;
        assert_eq!(worth(&app, &house, &pan).await, (3, 9_000_000_000_000_000));
        for minor in [i64::MIN, i64::MAX, -1] {
            let add = json!({"warehouse_id": house, "currency": "VND", "lines": [{"variant_id": pan, "add_minor": minor}]});
            bad("cong gia", "/costs", "*", add).await;
        }
        let lid = goods(&app, "VUNG").await;
        for (currency, rate) in [("VND", None), ("USD", Some("99999999999999999")), ("USD", Some("0")), ("USD", Some("0.000000000000000000000001"))] {
            let body = json!({"warehouse_id": house, "currency": currency, "lines": [{"variant_id": lid, "quantity": 2}, {"variant_id": pan, "quantity": 1}]});
            let order = ok(&app, "ada", "POST", "/purchases", Some(body)).await;
            let mut come = json!({"extra_cost_minor": i64::MAX, "lines": [
                {"line_id": order["lines"][0]["id"], "quantity": 2, "total_cost_minor": i64::MAX}, {"line_id": order["lines"][1]["id"], "quantity": 1, "total_cost_minor": i64::MAX}]});
            if let Some(rate) = rate {
                come["exchange_rate"] = json!(rate);
            }
            bad("ve hang", &format!("/purchases/{}/receive", id(&order)), order["version"].as_str().unwrap(), come).await;
        }
        audit(&app).await;
    })
    .await
    .unwrap();
}

/// Câu trả lời cho người không xem được giá vốn giống hệt nhau, dù lô đang có giá bao nhiêu; giá của một dòng thì có trần của riêng nó.
#[tokio::test]
async fn tra_loi_khong_theo_gia_cua_lo() {
    const FULL: i64 = 99_999_999_999_999;
    TestDatabase::run(async |test| {
        let app = builder(test)
            .user("tho", 0x70, &["inventory.read", "inventory.write", "inventory.adjust"])
            .build()
            .await
            .unwrap();
        let from = warehouse(&app, "K1", json!({})).await;
        let to = warehouse(&app, "K2", json!({})).await;
        let (cheap, dear) = (goods(&app, "RE").await, goods(&app, "DAT").await);
        // Hai lô y hệt nhau, trừ giá vốn: một bên gần như không, một bên sát trần của lô.
        for (pan, unit) in [(&cheap, 1), (&dear, FULL)] {
            post(&app, receipt(&from, pan, 90)).await;
            let body = setting(&from, pan, json!({"unit_cost_minor": unit}));
            ok(&app, "ada", "POST", "/costs", Some(body)).await;
        }
        let mut answers = Vec::new();
        for (pan, agreed) in [(&cheap, 1), (&dear, FULL / 2)] {
            let mut own = Vec::new();
            let mut told = async |uri: &str, version: &str, body: Value| {
                let (status, answer) =
                    call(&app, "tho", "POST", &format!("/inventory{uri}"), version, Some(body)).await;
                own.push((status.as_u16(), answer["code"].clone(), answer["errors"].clone()));
                answer["data"].clone()
            };
            // Dòng thứ hai cố ý sai (hàng này không theo lô): không gì được ghi.
            let mut two = priced(&from, pan, 1, FULL);
            let wrong = json!({"variant_id": pan, "quantity": 1, "lot": {"code": "X"}});
            two["lines"].as_array_mut().unwrap().push(wrong);
            told("/movements", "*", two).await;
            told("/movements", "*", priced(&from, pan, 1, FULL)).await;
            told("/movements", "*", priced(&from, pan, 2, FULL)).await;
            told("/movements", "*", priced(&from, pan, 1, FULL + 2)).await;
            let found = json!({"warehouse_id": from, "reason": "found", "lines": [{"variant_id": pan, "quantity": 100}]});
            told("/adjustments", "*", found).await;
            // Đơn mua do người khác đặt, giá người nhận hàng không thấy.
            let order = json!({"warehouse_id": from, "lines": [{"variant_id": pan, "quantity": 2, "unit_cost_minor": agreed}]});
            let order = ok(&app, "ada", "POST", "/purchases", Some(order)).await;
            let come = json!({"accept_more": true, "extra_cost_minor": 5, "lines": [{"line_id": order["lines"][0]["id"], "quantity": 1_000_000}]});
            let version = order["version"].as_str().unwrap();
            told(&format!("/purchases/{}/receive", id(&order)), version, come).await;
            // Kho kia nhận thừa rất nhiều.
            let sending = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": pan, "quantity": 1}]});
            let sent = told("/transfers", "*", sending).await;
            let come = json!({"accept_extra": true, "lines": [{"line_id": sent["lines"][0]["id"], "received": 1_000_000}]});
            told(&format!("/transfers/{}/receive", id(&sent)), "*", come).await;
            answers.push(own);
        }
        assert_eq!(answers[0], answers[1]);
        let codes: Vec<u16> = answers[0].iter().map(|one| one.0).collect();
        assert_eq!(codes, [422, 201, 422, 422, 201, 200, 201, 200]);
        audit(&app).await;
    })
    .await
    .unwrap();
}
