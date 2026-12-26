//! Test của phần nối với thư viện tiền: nhãn thuế, giá sỉ chưa gồm thuế qua mốc đổi thuế, đổi giá theo phần trăm, giá theo đơn vị, chia tiền
//! combo. Trên cả SQLite và PostgreSQL.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Tax, with_tax};
use crate::api::{BundleAmount, BundleSplitQuery, Catalog};
use crate::entity::Product;
use crate::price_plans::tests::{World, at, variant};
use crate::rules;
use crate::tests::tools::{call, done};
use crate::tests::{app, id, ok, on_sale, problems, public, refused, send, simple};

/// Giây cuối của ngày 31/12/2026 và giây đầu của ngày 01/01/2027 ở Việt Nam.
fn year_end() -> (Timestamp, Timestamp) {
    let last = Timestamp::from_utc(2026, 12, 31, 16, 59, 59).unwrap();
    (last, last + autoxide_kernel::time::Duration::from_secs(1))
}

#[test]
fn thue_theo_ngay_o_viet_nam() {
    let (last, first) = year_end();
    let gross = |category: Option<&str>, at, currency| {
        with_tax(100_000, false, Tax::on(currency, category, at))
    };
    let reducible = Some("vat.standard_reducible");
    assert_eq!(gross(reducible, last, Currency::VND), Some(108_000));
    assert_eq!(gross(reducible, first, Currency::VND), Some(110_000));
    assert_eq!(gross(Some("vat.standard"), last, Currency::VND), Some(110_000));
    assert_eq!(gross(Some("vat.not_subject"), last, Currency::VND), Some(100_000));
    // Không biết thì không đoán.
    assert_eq!(gross(None, last, Currency::VND), None);
    assert_eq!(gross(Some("vat.la"), last, Currency::VND), None);
    assert_eq!(gross(reducible, last, Currency::USD), None);
    assert_eq!(with_tax(i64::MAX, false, Tax::on(Currency::VND, reducible, last)), None);
    // Giá đã gồm thuế thì không cần biết thuế.
    assert_eq!(with_tax(100_000, true, None), Some(100_000));
}

/// Giá sỉ chưa thuế so với giá mọi người sau khi cộng thuế của ngày hỏi: 92.000 là 99.360 với thuế 8%, là 101.200 với 10%.
#[tokio::test]
async fn gia_si_chua_thue_qua_moc_doi_thue() {
    TestDatabase::run(async |test| {
        let (last, first) = year_end();
        let world = World::starting(test, Timestamp::from_utc(2026, 12, 30, 1, 0, 0).unwrap()).await;
        let app = &world.app;
        let pan = world.product("Chảo").await;
        let list = ok(app, "POST", "/price-lists", Some(json!({"name": "Khách sỉ"}))).await;
        let list_id: Uuid = id(&list).parse().unwrap();
        let wholesale = |amount: i64| {
            json!({"price_list_id": list_id, "tax_included": false, "items": [{"variant_id": variant(&pan), "amount_minor": amount}]})
        };
        // Chưa có nhãn thuế thì không so được, nên không đặt được.
        let answer = refused(app, "POST", "/price-changes", Some(wholesale(92_000)), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["items[0].variant_id:no_tax_rate"]);
        // Giá cho mọi người thì phải gồm thuế.
        let open = json!({"tax_included": false, "items": [{"variant_id": variant(&pan), "amount_minor": 92_000}]});
        let answer = refused(app, "POST", "/price-changes", Some(open), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["tax_included:required"]);

        let uri = format!("/products/{}", id(&pan));
        ok(app, "PATCH", &uri, Some(json!({"tax_category": "vat.standard_reducible"}))).await;
        world.change(wholesale(92_000)).await;
        let root = world.tree.root;
        let unit = format!("/unit-prices?product_id={}&org_id={}&price_list_id={list_id}", id(&pan), root.as_uuid());
        let mut seen = Vec::new();
        for now in [last, first] {
            world.go(now);
            let paid = world.charged(&pan, root, Some(list_id)).await.unwrap();
            assert_eq!(paid.compare_at_minor, None, "không gạch giá khác cách gồm thuế");
            // Người ngoài nhóm không đổi gì; website không biết giá của bảng.
            assert_eq!(world.pays(&pan, None).await.amount, 100_000);
            let shown = ok(app, "GET", &unit, None).await;
            let row = &shown["variants"][0];
            assert_eq!(row["amount_minor"], paid.amount_minor);
            seen.push((
                (paid.amount_minor, paid.tax_included, paid.price_list_id.is_some()),
                (shown["tax_on"].clone(), shown["tax_rate"].clone(), row["with_tax_minor"].clone()),
            ));
        }
        assert_eq!(seen, [
            ((92_000, false, true), (json!("2026-12-31"), json!("8%"), json!(99_360))),
            ((100_000, true, false), (json!("2027-01-01"), json!("10%"), json!(100_000))),
        ]);
        // Giảm thêm theo phần trăm thì cộng vào giá sỉ đang có, giữ cách gồm thuế của nó: 90.160 là 99.176 với thuế 10%.
        let body = json!({"price_list_id": list_id, "items": [{"variant_id": variant(&pan), "change_percent": "-2"}]});
        assert_eq!(world.change(body).await[0]["amount_minor"], 90_160);
        assert_eq!(world.charged(&pan, root, Some(list_id)).await.unwrap().amount_minor, 90_160);
        // Bỏ nhãn thuế: giá sỉ không so được nữa nên thôi áp dụng, không đoán.
        ok(app, "PATCH", &uri, Some(json!({"tax_category": null}))).await;
        assert_eq!(world.charged(&pan, root, Some(list_id)).await.unwrap().amount_minor, 100_000);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_gia_theo_phan_tram() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let (one, two) = (world.product("Một").await, world.product("Hai").await);
        let price = |product: &Value, amount: i64| json!({"variant_id": variant(product), "amount_minor": amount});
        world.change(json!({"items": [price(&one, 129_990), price(&two, 45_050)]})).await;
        let by = |product: &Value, percent: &str| json!({"variant_id": variant(product), "change_percent": percent});
        let amounts = |done: &Value| -> Vec<i64> {
            done.as_array().unwrap().iter().map(|row| row["amount_minor"].as_i64().unwrap()).collect()
        };
        world.go(at(9, 0));
        // Đợt tạm thời: cộng vào giá lâu dài, không cộng chồng lên đợt đang chạy, nên mỗi lượt đều từ cùng một giá.
        let mut from = at(10, 0);
        for (extra, expected) in [
            // 116.991 và 40.545.
            (json!({}), [116_991, 40_545]),
            (json!({"round_to_minor": 1_000}), [117_000, 41_000]),
            (json!({"round_to_minor": 1_000, "round_mode": "down"}), [116_000, 40_000]),
            (json!({"round_to_minor": 500, "round_mode": "up"}), [117_000, 41_000]),
            (json!({"round_mode": "nearest"}), [116_991, 40_545]),
        ] {
            let to = from + autoxide_kernel::time::Duration::from_secs(60);
            let mut body = json!({"starts_at": from, "ends_at": to, "items": [by(&one, "-10"), by(&two, "-10.00")]});
            for (key, value) in extra.as_object().unwrap() {
                body[key] = value.clone();
            }
            assert_eq!(amounts(&world.change(body).await), expected, "{extra}");
            from = to;
        }
        let change = async |items: Value, extra: Value| {
            let mut body = extra;
            body["items"] = items;
            problems(&refused(app, "POST", "/price-changes", Some(body), (422, "validation_failed")).await)
        };
        for bad in ["", "-", "abc", "1/2", "8%", "-100.01", "1000.01", "1.005", "--5", "+5", "1e2", "٣", "9223372036854775807"] {
            assert_eq!(change(json!([by(&one, bad)]), json!({})).await, ["items[0].change_percent:invalid"], "{bad}");
        }
        // Làm tròn MỘT lần: 14.499,53 tới bước 1.000 là 14.000; qua 14.500 trước thì thành 15.000. Giá đã đổi từ lúc đọc thì không ghi gì.
        world.change(json!({"items": [price(&two, 14_999)]})).await;
        let step = |expected: i64| {
            let mut item = by(&two, "-3.33");
            item["expected_minor"] = json!(expected);
            json!({"round_to_minor": 1_000, "items": [item]})
        };
        refused(app, "POST", "/price-changes", Some(step(15_000)), (409, "catalog.price_moved")).await;
        assert_eq!(world.pays(&two, None).await.amount, 14_999);
        assert_eq!(amounts(&world.change(step(14_999)).await), [14_000]);
        world.change(json!({"items": [price(&two, 45_050)]})).await;
        // Đúng một cách nói giá mới.
        let mut both = by(&one, "5");
        both["change_minor"] = json!(1);
        assert_eq!(change(json!([both]), json!({})).await, ["items[0].amount_minor:required"]);
        // Bước chỉ đi với phần trăm, và phải dương.
        assert_eq!(
            change(json!([price(&one, 1)]), json!({"round_to_minor": 0, "round_mode": "up"})).await,
            ["round_to_minor:not_allowed", "round_mode:not_allowed", "round_to_minor:range"]
        );
        // Làm tròn thành cho không, quá trần: không dòng nào được ghi.
        assert_eq!(
            change(json!([by(&two, "5"), by(&one, "-10")]), json!({"round_to_minor": 1_000_000})).await,
            ["items[0].change_percent:rounds_to_zero", "items[1].change_percent:rounds_to_zero"]
        );
        world.change(json!({"items": [price(&two, 999_999_999_999_999)]})).await;
        assert_eq!(change(json!([by(&two, "0.01")]), json!({})).await, ["items[0].change_percent:range"]);
        assert_eq!(world.pays(&one, None).await.amount, 129_990);
        // Giảm 100% là chủ ý.
        assert_eq!(amounts(&world.change(json!({"items": [by(&two, "-100")]})).await), [0]);

        // Tool MCP: cùng service.
        let ada = app.mcp("ada").await.unwrap();
        let args = json!({"variant_id": variant(&one), "change_percent": "7.5", "round_to_minor": 1000});
        assert_eq!(done(&ada, "plan_price", args).await["amount_minor"], 140_000);
        assert_eq!(world.pays(&one, None).await.amount, 140_000);
        let (error, problem) = call(&ada, "plan_price", json!({"variant_id": variant(&one)})).await;
        assert!(error && problem.to_string().contains("change_percent"), "{problem}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gia_theo_don_vi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let pan = world.product("Nước").await;
        let uri = format!("/products/{}/variants/{}", id(&pan), variant(&pan));
        assert_eq!(pan["variants"][0]["prices"][0]["measure_price"], Value::Null);
        world.change(json!({"items": [{"variant_id": variant(&pan), "amount_minor": 45_000}]})).await;
        for (net, expected) in [
            (json!({"value": 330, "unit": "ml", "count": 6}), json!({"amount_minor": 22_727, "per": "l"})),
            (json!({"value": 1, "unit": "kg"}), json!({"amount_minor": 45_000, "per": "kg"})),
            (json!({"value": 70, "unit": "cm"}), json!({"amount_minor": 64_286, "per": "m"})),
            (json!({"value": 2, "unit": "m3"}), json!({"amount_minor": 22_500, "per": "m3"})),
            (json!({"value": 5000, "unit": "cm2"}), json!({"amount_minor": 90_000, "per": "m2"})),
            (json!({"value": 12, "unit": "piece"}), json!({"amount_minor": 3_750, "per": "piece"})),
        ] {
            let full = ok(&world.app, "PATCH", &uri, Some(json!({"net_content": net}))).await;
            assert_eq!(full["variants"][0]["prices"][0]["measure_price"], expected);
            // Website, danh sách (`pays` so hai bên), và giá tại nút.
            world.pays(&pan, None).await;
            let (_, page) = public(&world.app, "/products/nuoc?locale=vi").await;
            assert_eq!(page["data"]["variants"][0]["price"]["measure_price"], expected);
            let unit = format!("/unit-prices?product_id={}&org_id={}", id(&pan), world.tree.root.as_uuid());
            let unit = ok(&world.app, "GET", &unit, None).await;
            assert_eq!(unit["variants"][0]["measure_price"], expected);
        }
        // Đợt giảm giá: tính trên giá đang trả.
        ok(&world.app, "PATCH", &uri, Some(json!({"net_content": {"value": 500, "unit": "g"}}))).await;
        world.change(json!({"ends_at": at(12, 0), "items": [{"variant_id": variant(&pan), "amount_minor": 40_000}]})).await;
        let (_, page) = public(&world.app, "/products/nuoc?locale=vi").await;
        assert_eq!(page["data"]["variants"][0]["price"]["measure_price"], json!({"amount_minor": 80_000, "per": "kg"}));
        // Quá trần của một số tiền thì không hiện, không phải lỗi.
        ok(&world.app, "PATCH", &uri, Some(json!({"net_content": {"value": 1, "unit": "mg"}}))).await;
        world.change(json!({"starts_at": at(13, 0), "ends_at": at(14, 0), "items": [{"variant_id": variant(&pan), "amount_minor": 999_999_999_999_999_i64}]})).await;
        world.go(at(13, 0));
        let (_, page) = public(&world.app, "/products/nuoc?locale=vi").await;
        assert_eq!(page["data"]["variants"][0]["price"]["amount_minor"], 999_999_999_999_999_i64);
        assert_eq!(page["data"]["variants"][0]["price"]["measure_price"], Value::Null);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chia_tien_combo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = async |name: &str, amount: i64, category: &str| {
            let mut body = simple(name, name);
            body["variants"][0]["price"]["amount_minor"] = json!(amount);
            body["tax_category"] = json!(category);
            on_sale(&app, "ada", body).await
        };
        let case = made("OP", 150_000, "vat.standard_reducible").await;
        let book = made("SACH", 60_000, "vat.reduced").await;
        let cream = made("KEM", 80_000, "vat.standard_reducible").await;
        let free = made("QUA", 0, "vat.reduced").await;
        let bundle = async |name: &str, of: &[(&Value, i32)]| {
            let mut body = simple(name, name);
            body["kind"] = json!("bundle");
            let made = ok(&app, "POST", "/products", Some(body)).await;
            let parts: Vec<Value> = of.iter().map(|(one, many)| json!({"variant_id": variant(one), "quantity": many})).collect();
            let uri = format!("/products/{}/variants/{}/components", id(&made), variant(&made));
            ok(&app, "PUT", &uri, Some(json!({"components": parts}))).await;
            variant(&made)
        };
        // Như ví dụ 6 của `docs/MONEY.md`: 150.000, 2 × 60.000, 80.000.
        let set = bundle("BO", &[(&case, 1), (&book, 2), (&cream, 1)]).await;
        let gifts = bundle("CHO", &[(&free, 1)]).await;
        let with_gift = bundle("KEMQUA", &[(&free, 1), (&book, 1)]).await;
        let empty = bundle("TRONG", &[]).await;
        let unpriced = ok(&app, "POST", "/products", Some(json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Chưa giá"}], "variants": [{"sku": "CG"}]}))).await;
        let unknown = bundle("THIEU", &[(&book, 1), (&unpriced, 1)]).await;
        let (tenant, catalog) = (app.default_tenant(), app.api::<dyn Catalog>().unwrap());
        let root = root_of(tenant.id());
        let split = async |amounts: &[(Uuid, i64)]| {
            let amounts: Vec<BundleAmount> =
                amounts.iter().map(|(variant_id, amount_minor)| BundleAmount { variant_id: *variant_id, amount_minor: *amount_minor }).collect();
            let query = BundleSplitQuery::new(root, Currency::VND, &amounts);
            catalog.split_bundles(&tenant, query).await.unwrap()
        };
        let asked = [(set, 299_000), (gifts, 10), (empty, 10), (unknown, 10), (variant(&case), 10), (with_gift, 50_000), (set, -299_000)];
        let found = split(&asked).await;
        let amounts = |at: usize| -> Vec<i64> { found[at].parts.iter().map(|part| part.amount_minor).collect() };
        assert_eq!(found.iter().map(|one| one.variant_id).collect::<Vec<_>>(), [set, with_gift, set]);
        assert_eq!(amounts(0), [128_143, 102_514, 68_343]);
        assert_eq!(amounts(1), [0, 50_000]);
        assert_eq!(amounts(2), [-128_143, -102_514, -68_343], "hoàn tiền là gương");
        let part = &found[0].parts[1];
        assert_eq!((part.variant_id, part.quantity, part.tax_category.as_deref()), (variant(&book), 2, Some("vat.reduced")));
        // Một lô nhiều combo không thêm truy vấn.
        let (_, one) = app.statements(split(&asked[..1])).await;
        let (_, many) = app.statements(split(&asked)).await;
        assert_eq!(one.len(), many.len());
        let dollars = [BundleAmount { variant_id: set, amount_minor: 5 }];
        let query = BundleSplitQuery::new(root, Currency::USD, &dollars);
        let found = catalog.split_bundles(&tenant, query).await.unwrap();
        assert!(found.is_empty(), "không có giá bằng USD");
    })
    .await
    .unwrap();
}

/// Trọng số là giá món tại NÚT BÁN, không phải ở nút của sản phẩm.
#[tokio::test]
async fn chia_combo_theo_gia_o_nut_ban() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let (one, two) = (world.product("Một").await, world.product("Hai").await);
        let mut body = simple("Bộ", "BO");
        body["kind"] = json!("bundle");
        let made = ok(app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}/variants/{}/components", id(&made), variant(&made));
        let parts = [&one, &two].map(|part| json!({"variant_id": variant(part)}));
        ok(app, "PUT", &uri, Some(json!({"components": parts}))).await;
        world.go(at(9, 0));
        let own = |product: &Value, amount: i64| json!({"variant_id": variant(product), "amount_minor": amount});
        world.change(json!({"org_id": world.tree.a1.as_uuid(), "items": [own(&one, 50_000), own(&two, 300_000)]})).await;
        let (tenant, catalog) = (app.default_tenant(), app.api::<dyn Catalog>().unwrap());
        let amounts = [BundleAmount { variant_id: variant(&made), amount_minor: 100_001 }];
        for (org, expected) in [(world.tree.root, [50_001, 50_000]), (world.tree.a1, [14_286, 85_715])] {
            let query = BundleSplitQuery::new(org, Currency::VND, &amounts);
            let found = catalog.split_bundles(&tenant, query).await.unwrap();
            let shares: Vec<i64> = found[0].parts.iter().map(|part| part.amount_minor).collect();
            assert_eq!(shares, expected);
        }
    })
    .await
    .unwrap();
}

/// Máy chủ theo luật Việt Nam: nhãn mới phải có trong bảng; nhãn cũ còn đó thì vẫn sửa được thứ khác.
#[tokio::test]
async fn nhan_thue_phai_co_trong_bang() {
    TestDatabase::run(async |test| {
        let world = rules::tests::World::new(test).await;
        let app = &world.app;
        let mut body = simple("Chảo", "CH");
        body["tax_category"] = json!("vat.la");
        let answer = refused(app, "POST", "/products", Some(body.clone()), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["tax_category:unknown"]);
        assert!(answer.to_string().contains("`vat.standard_reducible`"), "{answer}");
        body["tax_category"] = json!("vat.standard");
        let made = ok(app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&made));
        let label = |label: &str| Some(json!({"tax_category": label}));
        let answer = refused(app, "PATCH", &uri, label("x"), (422, "validation_failed")).await;
        assert_eq!(problems(&answer), ["tax_category:unknown"]);
        // Dữ liệu có từ trước khi kiểm nhãn.
        let write = app.default_tenant();
        let write = write.db().begin_write().await.unwrap();
        let old = write.update::<Product>().set(Product::TAX_CATEGORY, Some("cu.ky".to_owned()));
        old.filter(Product::ID.eq(id(&made).parse::<Uuid>().unwrap())).exec().await.unwrap();
        write.commit().await.unwrap();
        let kept = ok(app, "PATCH", &uri, Some(json!({"tax_category": "cu.ky", "translations": [{"locale": "vi", "name": "Chảo to"}]}))).await;
        assert_eq!((&kept["tax_category"], &kept["translations"][0]["name"]), (&json!("cu.ky"), &json!("Chảo to")));
        let found = ok(app, "GET", "/products?tax_category=cu.ky", None).await;
        assert_eq!(found.as_array().unwrap().len(), 1);
        ok(app, "PATCH", &uri, label("vat.reduced")).await;

        let table = ok(app, "GET", "/tax-categories?on=2026-12-31", None).await;
        assert_eq!((&table["on"], &table["enforced"]), (&json!("2026-12-31"), &json!(true)));
        let rate = |table: &Value, code: &str| {
            let all = table["categories"].as_array().unwrap();
            all.iter().find(|one| one["code"] == code).unwrap()["rate"].clone()
        };
        assert_eq!(rate(&table, "vat.standard_reducible"), "8%");
        assert_eq!(rate(&table, "vat.not_subject"), "not_subject");
        let ada = app.mcp("ada").await.unwrap();
        let next = done(&ada, "list_tax_categories", json!({"on": "2027-01-01"})).await;
        assert_eq!(rate(&next, "vat.standard_reducible"), "10%");
        let old = ok(app, "GET", "/tax-categories?on=2020-01-01", None).await;
        assert_eq!(rate(&old, "vat.standard"), Value::Null);
    })
    .await
    .unwrap();
}

/// Đổi nhãn nhiều hàng: được hết hoặc không gì cả, đúng quyền ở nút của từng hàng.
#[tokio::test]
async fn doi_nhan_thue_hang_loat() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let mut made = Vec::new();
        for (name, org) in [("M", world.tree.root), ("H", world.tree.a), ("B", world.tree.b)] {
            let mut body = simple(name, name);
            body["org_id"] = json!(org.as_uuid());
            body["tax_category"] = json!("vat.standard");
            made.push(ok(app, "POST", "/products", Some(body)).await);
        }
        let ids: Vec<&Value> = made.iter().map(|one| &one["id"]).collect();
        let body = |ids: Value| {
            Some(
                json!({"product_ids": ids, "from": "vat.standard", "to": "vat.standard_reducible"}),
            )
        };
        let labels = async || {
            let mut found = Vec::new();
            for one in &made {
                let one = ok(app, "GET", &format!("/products/{}", id(one)), None).await;
                found.push(one["tax_category"].as_str().unwrap().to_owned());
            }
            found
        };
        const URI: &str = "/tax-category-changes";
        world.go(at(9, 0));
        // Người chỉ có quyền ở A: hàng của A được, kèm hàng của nơi khác thì không hàng nào đổi.
        let (status, answer) =
            send(app, "north", "POST", URI, "*", body(json!([ids[1], ids[2]]))).await;
        assert_eq!(
            (status.as_u16(), answer["code"].as_str()),
            (404, Some("catalog.product_not_found")),
            "{answer}"
        );
        let (status, answer) = send(app, "store", "POST", URI, "*", body(json!([ids[1]]))).await;
        assert_eq!(status.as_u16(), 403, "{answer}");
        assert_eq!(labels().await, ["vat.standard"; 3]);
        let (status, answer) = send(app, "north", "POST", URI, "*", body(json!([ids[1]]))).await;
        assert!(status.is_success(), "{answer}");
        assert_eq!(answer["data"]["products"][0]["tax_category"], "vat.standard_reducible");
        assert_ne!(answer["data"]["products"][0]["version"], made[1]["version"]);
        // Một hàng không còn nhãn cũ: không đổi gì.
        let answer =
            refused(app, "POST", URI, body(json!(ids)), (409, "catalog.tax_category_moved")).await;
        assert!(answer.to_string().contains(made[1]["id"].as_str().unwrap()), "{answer}");
        assert_eq!(labels().await, ["vat.standard", "vat.standard_reducible", "vat.standard"]);
        // Không nói nhãn cũ: đổi hết. Hàng đã đúng nhãn thì giữ phiên bản.
        let all = json!({"product_ids": ids, "to": "vat.standard_reducible"});
        let ada = app.mcp("ada").await.unwrap();
        done(&ada, "change_tax_categories", all).await;
        assert_eq!(labels().await, ["vat.standard_reducible"; 3]);
        for (body, expected) in [
            (json!({"product_ids": [], "to": "x"}), "product_ids:length"),
            (json!({"product_ids": [ids[0], ids[0]], "to": "x"}), "product_ids:duplicate"),
            (json!({"product_ids": [ids[0]], "to": " "}), "to:required"),
            (json!({"product_ids": [ids[0]], "to": "Thuế 8%"}), "to:format"),
        ] {
            let answer = refused(app, "POST", URI, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected]);
        }
        let none = ok(app, "GET", "/products?tax_category=", None).await;
        assert!(none.as_array().unwrap().is_empty());
        // Hàng chưa có nhãn: tìm được bằng bộ lọc rỗng, và nói được "đang chưa có nhãn" khi đổi.
        let bare = world.product("Bốn").await;
        let none = ok(app, "GET", "/products?tax_category=", None).await;
        assert_eq!((none.as_array().unwrap().len(), &none[0]["id"]), (1, &bare["id"]));
        let first = |ids: Value| Some(json!({"product_ids": ids, "from": "", "to": "vat.reduced"}));
        refused(app, "POST", URI, first(json!([ids[0]])), (409, "catalog.tax_category_moved"))
            .await;
        let changed = ok(app, "POST", URI, first(json!([bare["id"]]))).await;
        assert_eq!(changed["products"][0]["tax_category"], "vat.reduced");
    })
    .await
    .unwrap();
}
