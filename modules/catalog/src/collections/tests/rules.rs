//! Bộ sưu tập theo điều kiện. Điều kiện giá phải khớp giá website đang hiện, ở mọi website, mọi lúc.

use super::pages::walk;
use super::*;
use crate::tests::categories::category;
use crate::tests::{on_sale, public, simple};

/// Hàng `name` giá `amount`, thêm các trường của `more`, đang bán.
async fn item(app: &TestApp, name: &str, amount: i64, more: Value) -> Value {
    let mut body = simple(name, "");
    // Tên có dấu không làm SKU được: để tự sinh.
    body["variants"][0]["sku"] = Value::Null;
    body["variants"][0]["price"]["amount_minor"] = json!(amount);
    for (key, value) in more.as_object().unwrap() {
        body[key] = value.clone();
    }
    on_sale(app, "ada", body).await
}

#[tokio::test]
async fn danh_muc_thuong_hieu_hang_moi() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let kitchen = category(&app, "Bếp", None).await;
        let pans = category(&app, "Chảo", Some(&kitchen)).await;
        let other = category(&app, "Vườn", None).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Mộc"}))).await);
        item(&app, "A", 1, json!({"category_ids": [kitchen]})).await;
        item(&app, "B", 1, json!({"category_ids": [pans], "brand_id": brand})).await;
        app.clock().set(day(5));
        item(&app, "C", 1, json!({"category_ids": [other], "brand_id": brand})).await;
        item(&app, "D", 1, json!({})).await;
        let rules = |rules: Value| json!({"rules": rules});
        let set = made(&app, "Bộ", rules(json!({"category_ids": [kitchen]}))).await;
        for (wanted, expected) in [
            (json!({"category_ids": [kitchen]}), vec!["B", "A"]),
            (json!({"category_ids": [pans, other]}), vec!["C", "B"]),
            (json!({"brand_ids": [brand]}), vec!["C", "B"]),
            (json!({"brand_ids": [brand], "category_ids": [kitchen]}), vec!["B"]),
            (json!({"new_days": 3}), vec!["D", "C"]),
            (json!({"new_days": 4}), vec!["D", "C", "B", "A"]),
            (json!({"new_days": 3, "brand_ids": [brand]}), vec!["C"]),
        ] {
            ok(&app, "PATCH", &uri(&set), Some(rules(wanted.clone()))).await;
            assert_eq!(inside(&app, "bo", "").await, expected, "{wanted}");
        }
        app.clock().set(day(9));
        assert_eq!(inside(&app, "bo", "").await, Vec::<String>::new(), "hết mới thì tự ra");
        // Danh mục ẩn vẫn gom được hàng; danh mục bị xoá thì điều kiện không khớp gì, không thành "mọi hàng".
        ok(&app, "PATCH", &uri(&set), Some(rules(json!({"category_ids": [other]})))).await;
        ok(&app, "PATCH", &format!("/categories/{other}"), Some(json!({"visible": false}))).await;
        assert_eq!(inside(&app, "bo", "").await, ["C"]);
        ok(&app, "DELETE", &format!("/categories/{other}"), None).await;
        assert_eq!(inside(&app, "bo", "").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Mỗi website theo giá của nó: giá riêng của cửa hàng, giá tạm thời, giá sắp tới. Khớp với danh sách công khai ở mọi trường hợp.
#[tokio::test]
async fn gia_la_gia_tai_website() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let low = item(&app, "Rẻ", 100, json!({})).await;
        let high = item(&app, "Đắt", 900, json!({})).await;
        item(&app, "Vừa", 500, json!({})).await;
        // Hàng của riêng B: website cả khách bán theo giá của B, website A không thấy.
        item(&app, "Riêng", 300, json!({"org_id": tree.b.as_uuid()})).await;
        let change = async |product: &Value, amount: i64, more: Value| {
            let item = json!({"variant_id": product["variants"][0]["id"], "amount_minor": amount});
            let mut body = json!({"items": [item]});
            for (key, value) in more.as_object().unwrap() {
                body[key] = value.clone();
            }
            ok(&app, "POST", "/price-changes", Some(body)).await;
        };
        // A bán "Rẻ" giá 700 (cao hơn), A1 bán "Đắt" giá 200; cả khách giảm "Vừa" còn 150 trong ngày 3.
        change(&low, 700, json!({"org_id": tree.a.as_uuid()})).await;
        change(&high, 200, json!({"org_id": tree.a1.as_uuid()})).await;
        let (_, list) = public(&app, "/products?locale=vi").await;
        let mid = list["data"].as_array().unwrap().iter().find(|one| one["name"] == "Vừa").unwrap();
        let mid = ok(&app, "GET", &format!("/products/{}", id(mid)), None).await;
        let sale =
            json!({"starts_at": day(3).to_json_string(), "ends_at": day(4).to_json_string()});
        change(&mid, 150, sale).await;

        made(&app, "Dưới", json!({"rules": {"price_to_minor": 400}})).await;
        made(&app, "Giữa", json!({"rules": {"price_from_minor": 150, "price_to_minor": 700}}))
            .await;
        // Đúng những hàng mà danh sách công khai của website đó hiện giá trong khoảng.
        let shown = async |site: &str, from: i64, to: i64| -> Vec<String> {
            let site = if site.is_empty() { String::new() } else { format!("&site={site}") };
            let (_, list) = public(&app, &format!("/products?locale=vi{site}")).await;
            let priced = list["data"].as_array().unwrap().iter().filter(|one| {
                (from..=to).contains(&one["price_from"]["amount_minor"].as_i64().unwrap())
            });
            priced.map(|one| one["name"].as_str().unwrap().to_owned()).collect()
        };
        for now in [day(2), day(3), day(4)] {
            app.clock().set(now);
            for site in ["", "a", "a1", "b"] {
                assert_eq!(
                    inside(&app, "duoi", site).await,
                    shown(site, 0, 400).await,
                    "{site} {now}"
                );
                assert_eq!(
                    inside(&app, "giua", site).await,
                    shown(site, 150, 700).await,
                    "{site} {now}"
                );
            }
        }
        app.clock().set(day(2));
        assert_eq!(inside(&app, "duoi", "").await, ["Riêng", "Rẻ"]);
        assert_eq!(inside(&app, "duoi", "a").await, Vec::<String>::new());
        assert_eq!(inside(&app, "duoi", "a1").await, ["Đắt"]);
        app.clock().set(day(3));
        assert_eq!(inside(&app, "duoi", "a").await, ["Vừa"]);
        // Khách đổi tiền tệ bán: số cũ không còn nghĩa nên không khớp gì.
        setting(&app, "catalog.currency", "USD").await;
        assert_eq!(inside(&app, "duoi", "").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Nhiều hàng có giá niêm yết trong khoảng mà giá đang trả thì ngoài: đi hết con trỏ vẫn đủ, không trùng, và mỗi trang có trần số câu.
#[tokio::test]
async fn trang_theo_gia_khong_sot_khong_trung() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let mut expected = Vec::new();
        let mut items = Vec::new();
        for number in 0..24 {
            let name = format!("H{number}");
            let made = item(&app, &name, 100, json!({})).await;
            // Chỉ mỗi hàng thứ năm còn giá 100; hàng khác tạm bán 900.
            if number % 5 == 0 {
                expected.push(name);
            } else {
                items.push(json!({"variant_id": made["variants"][0]["id"], "amount_minor": 900}));
            }
        }
        let raised = json!({"items": items, "ends_at": day(20).to_json_string()});
        ok(&app, "POST", "/price-changes", Some(raised)).await;
        expected.reverse();
        made(&app, "Rẻ", json!({"rules": {"price_to_minor": 100}})).await;
        let list = "/collections/re/products?locale=vi";
        for limit in [1, 2, 3, 5, 50] {
            assert_eq!(walk(&app, list, limit).await.0, expected, "{limit}");
        }
        expected.reverse();
        assert_eq!(walk(&app, &format!("{list}&order=asc"), 2).await.0, expected);
        let first = format!("/api/v1/catalog/public{list}&limit=2");
        let (_, statements) = app.statements(app.get(&first).send()).await;
        assert!(statements.len() <= 60, "{}", statements.len());
    })
    .await
    .unwrap();
}

/// Thuộc tính và giá phải đúng ở CÙNG một biến thể.
#[tokio::test]
async fn thuoc_tinh_cung_bien_the_voi_gia() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let color = json!({"kind": "choice", "code": "mau", "names": {"vi": "Màu"}, "filterable": true,
            "choices": [{"code": "do", "names": {"vi": "Đỏ"}}, {"code": "xanh", "names": {"vi": "Xanh"}}]});
        let color = ok(&app, "POST", "/attributes", Some(color)).await;
        let shirt = |red: i64, blue: i64| {
            json!({
                "options": [{"code": "mau", "names": {"vi": "Màu"}, "values": [{"code": "do", "names": {"vi": "Đỏ"}}, {"code": "xanh", "names": {"vi": "Xanh"}}]}],
                "variants": [
                    {"options": {"mau": "do"}, "price": {"amount_minor": red}},
                    {"options": {"mau": "xanh"}, "price": {"amount_minor": blue}},
                ],
            })
        };
        item(&app, "X", 1, shirt(100, 900)).await;
        item(&app, "Y", 1, shirt(900, 100)).await;
        let set = made(&app, "Đỏ rẻ", json!({"rules": {"attributes": "mau:do", "price_to_minor": 200}})).await;
        assert_eq!(set["rules"]["attributes"], "mau:do");
        assert_eq!(inside(&app, "do-re", "").await, ["X"]);
        ok(&app, "PATCH", &uri(&set), Some(json!({"rules": {"attributes": "mau:do", "price_from_minor": 200}}))).await;
        // Giá hiện ra là giá của biến thể khớp, không phải cỡ rẻ nhất của sản phẩm.
        let (_, list) = public(&app, "/collections/do-re/products?locale=vi").await;
        assert_eq!((&list["data"][0]["name"], &list["data"][0]["price_from"]["amount_minor"]), (&json!("Y"), &json!(900)));
        ok(&app, "PATCH", &uri(&set), Some(json!({"rules": {"attributes": "mau:do"}}))).await;
        assert_eq!(inside(&app, "do-re", "").await, ["Y", "X"]);
        // Thôi cho lọc: điều kiện không khớp gì, trang vẫn mở được.
        let off = json!({"filterable": false});
        ok(&app, "PATCH", &format!("/attributes/{}", id(&color)), Some(off)).await;
        assert_eq!(inside(&app, "do-re", "").await, Vec::<String>::new());
        // Sửa thứ khác của bộ vẫn được dù điều kiện cũ không còn dùng được.
        ok(&app, "PATCH", &uri(&set), Some(json!({"sort_order": 3}))).await;
    })
    .await
    .unwrap();
}

/// Biến thể đang tắt có giá trong khoảng không kéo sản phẩm vào bộ, kể cả khi biến thể đang bật SẮP có giá đó.
#[tokio::test]
async fn bien_the_tat_khong_tinh_gia() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let sizes = json!({
            "options": [{"code": "co", "names": {"vi": "Cỡ"}, "values": [{"code": "s", "names": {"vi": "S"}}, {"code": "m", "names": {"vi": "M"}}]}],
            "variants": [
                {"options": {"co": "s"}, "price": {"amount_minor": 200}},
                {"options": {"co": "m"}, "active": false, "price": {"amount_minor": 90}},
            ],
        });
        let mut body = simple("Áo", "X");
        for (key, value) in sizes.as_object().unwrap() {
            body[key] = value.clone();
        }
        let shirt = on_sale(&app, "ada", body).await;
        let on = shirt["variants"].as_array().unwrap().iter().find(|one| one["active"] == true).unwrap();
        let soon = day(2) - autoxide_kernel::time::Duration::from_hours(1);
        let sale = json!({"items": [{"variant_id": on["id"], "amount_minor": 90}], "starts_at": soon.to_json_string(), "ends_at": day(3).to_json_string()});
        ok(&app, "POST", "/price-changes", Some(sale)).await;
        made(&app, "Rẻ", json!({"rules": {"price_to_minor": 100}})).await;
        assert_eq!(inside(&app, "re", "").await, Vec::<String>::new());
        app.clock().set(day(2));
        assert_eq!(inside(&app, "re", "").await, ["Áo"]);
    })
    .await
    .unwrap();
}

/// `sort` của bộ sưu tập là của danh sách công khai: giá đang hiện, ở cả bộ chọn tay lẫn bộ theo điều kiện, và con số hiện ra đúng là số đang sắp.
#[tokio::test]
async fn sap_theo_gia() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let mut items = Vec::new();
        for (name, amount) in [("Một", 300), ("Hai", 100), ("Ba", 200), ("Bốn", 100)] {
            items.push(item(&app, name, amount, json!({})).await);
        }
        let chosen: Vec<&Value> = [2, 0, 1].iter().map(|at: &usize| &items[*at]["id"]).collect();
        made(&app, "Tay", json!({"product_ids": chosen})).await;
        made(&app, "Luật", json!({"rules": {"price_to_minor": 200}})).await;
        // Ở A, "Hai" bán giá 250.
        let dear = json!({"variant_id": items[1]["variants"][0]["id"], "amount_minor": 250});
        let change = json!({"org_id": tree.a.as_uuid(), "items": [dear]});
        ok(&app, "POST", "/price-changes", Some(change)).await;
        for (query, expected) in [
            ("tay/products?locale=vi", vec!["Ba", "Một", "Hai"]),
            ("tay/products?locale=vi&sort=newest", vec!["Ba", "Hai", "Một"]),
            ("tay/products?locale=vi&sort=price", vec!["Hai", "Ba", "Một"]),
            ("tay/products?locale=vi&sort=price&order=desc", vec!["Một", "Ba", "Hai"]),
            ("tay/products?locale=vi&sort=price&site=a", vec!["Ba", "Hai", "Một"]),
            ("luat/products?locale=vi", vec!["Bốn", "Ba", "Hai"]),
            ("luat/products?locale=vi&sort=price", vec!["Hai", "Bốn", "Ba"]),
            ("luat/products?locale=vi&sort=price&site=a", vec!["Bốn", "Ba"]),
        ] {
            for limit in [1, 2, 50] {
                let list = format!("/collections/{query}");
                assert_eq!(walk(&app, &list, limit).await.0, expected, "{query} {limit}");
            }
        }
        for wrong in ["sort=relevance", "sort=name", "sort=price&count=true", "sort=price&cursor=x"]
        {
            let (status, _) =
                public(&app, &format!("/collections/tay/products?locale=vi&{wrong}")).await;
            assert_eq!(status.as_u16(), 422, "{wrong}");
        }
    })
    .await
    .unwrap();
}
