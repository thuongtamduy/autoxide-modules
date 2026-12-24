//! Bảng "loại thứ chưa công khai × đường công khai": không chữ nào của chúng lọt ra.

use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};

use crate::price_plans::tests::World;
use crate::restrictions::tests::complaint;
use crate::tests::categories::category;
use crate::tests::{id, ok, on_sale, public, simple};

/// Mọi tên kín bắt đầu bằng chữ này; slug và SKU của chúng chứa `zkin`.
const MARK: &str = "zkin";

async fn text(app: &autoxide_testkit::TestApp, uri: &str) -> (u16, String) {
    let answer = app.get(&format!("/api/v1/catalog/public{uri}")).send().await.unwrap();
    (answer.status_code().as_u16(), answer.text().to_lowercase())
}

/// Dựng đủ loại thứ kín trên website của A, rồi soi mọi đường công khai, sắp và lọc đủ kiểu.
#[tokio::test]
async fn khong_loai_nao_lot_ra() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let put = app.put("/api/v1/kernel/settings/content.site_url").token("ada");
        assert!(put.json(json!({"value": "https://example.com"})).send().await.unwrap().status_code().is_success());
        let sites = json!({"a": {"org_id": tree.a.as_uuid(), "url": "https://a.example.com"}, "b": {"org_id": tree.b.as_uuid()}});
        let put = app.put("/api/v1/kernel/settings/content.sites").token("ada");
        let set = put.json(json!({"value": sites.to_string()})).send().await.unwrap();
        assert!(set.status_code().is_success(), "{}", set.text());
        let post = async |uri: &str, body: Value| ok(app, "POST", uri, Some(body)).await;
        let named = |name: &str, more: Value| {
            let mut body = more;
            body["translations"] = json!([{"locale": "vi", "name": name}]);
            body
        };
        // Thuộc tính: một cái nội bộ, một cái lọc được có lựa chọn chưa hàng nào đang bán dùng.
        post("/attributes", json!({"code": "noi-bo", "kind": "text", "names": {"vi": "Zkin nội bộ"}, "visible": false})).await;
        post("/attributes", json!({"code": "chat", "kind": "choice", "names": {"vi": "Chất"}, "filterable": true, "choices": [
            {"code": "gang", "names": {"vi": "Gang"}}, {"code": "la", "names": {"vi": "Zkin lạ"}}]})).await;
        post("/attributes", json!({"code": "mau", "kind": "choice", "names": {"vi": "Màu"}, "filterable": true, "choices": [
            {"code": "do", "names": {"vi": "Đỏ"}}, {"code": "tim", "names": {"vi": "Zkin tím"}}]})).await;
        // Danh mục: đang hiện; ẩn; con của danh mục ẩn; bị ẩn vì pháp lý ở A; của nhánh B.
        let shelf = category(app, "Bếp", None).await;
        let hidden = id(&post("/categories", named("Zkin ẩn", json!({"visible": false}))).await);
        let below = category(app, "Zkin con", Some(&hidden)).await;
        let under = id(&post("/categories", named("Zkin trong bếp", json!({"visible": false, "parent_id": shelf}))).await);
        let banned = category(app, "Zkin pháp lý", Some(&shelf)).await;
        let mut order = complaint();
        order["org_id"] = json!(tree.a.as_uuid());
        ok(app, "POST", &format!("/categories/{banned}/restrictions"), Some(order.clone())).await;
        let other = id(&post("/categories", named("Zkin nhánh b", json!({"org_id": tree.b.as_uuid()}))).await);
        // Hãng chỉ có hàng nháp: gợi ý không được nêu. Trang hãng và sitemap thì theo thiết kế là có.
        let maker = id(&post("/brands", json!({"name": "Zkin hãng", "slug": "hang-moi"})).await);
        let all = json!([hidden, below, under, banned, shelf]);

        // Hàng đang bán, có một biến thể tắt với màu, giá trị, SKU riêng; giá hẹn tới tháng sau.
        let mut body = simple("Chảo zz", "ZZ-DO");
        body["category_ids"] = all.clone();
        body["options"] = json!([{"code": "mau", "names": {"vi": "Màu"}, "values": [
            {"code": "do", "names": {"vi": "Đỏ"}}, {"code": "tim", "names": {"vi": "Zkin tím"}}]}]);
        body["variants"] = json!([
            {"sku": "ZZ-DO", "options": {"mau": "do"}, "price": {"amount_minor": 100_000}},
            {"sku": "ZKIN-TIM", "options": {"mau": "tim"}, "active": false, "price": {"amount_minor": 13_131}},
        ]);
        let sold = on_sale(app, "ada", body).await;
        let uri = format!("/products/{}", id(&sold));
        let values = json!({"values": {"noi-bo": {"vi": "Zkin giá trị"}, "chat": "gang"}});
        ok(app, "PATCH", &format!("{uri}/attributes"), Some(values)).await;
        let off = sold["variants"].as_array().unwrap().iter().find(|one| one["sku"] == "ZKIN-TIM").unwrap();
        ok(app, "PATCH", &format!("{uri}/variants/{}/attributes", id(off)), Some(json!({"values": {"chat": "la"}}))).await;

        // Hàng kín: nháp, thùng rác, của nhánh B, bị ẩn ở A, ngừng bán. Mỗi thứ mang màu, chất, hãng kín.
        let dark = |name: &str, more: Value| {
            let mut body = simple(name, &name.replace(' ', "-"));
            body["category_ids"] = json!([shelf]);
            for (key, value) in more.as_object().unwrap() {
                body[key] = value.clone();
            }
            body
        };
        let draft = post("/products", dark("Zkin nhap", json!({"brand_id": maker}))).await;
        ok(app, "PATCH", &format!("/products/{}/attributes", id(&draft)), Some(json!({"values": {"chat": "la"}}))).await;
        let trashed = post("/products", dark("Zkin rac", json!({}))).await;
        let far = on_sale(app, "ada", dark("Zkin cua b", json!({"org_id": tree.b.as_uuid(), "category_ids": [other]}))).await;
        let legal = on_sale(app, "ada", dark("Zkin bi an", json!({}))).await;
        ok(app, "POST", &format!("/products/{}/restrictions", id(&legal)), Some(order)).await;
        let stopped = on_sale(app, "ada", dark("Zkin ngung", json!({}))).await;
        ok(app, "POST", &format!("/products/{}/stop-selling", id(&stopped)), None).await;
        let every = [&draft, &trashed, &legal, &stopped];
        let near: Vec<String> = every.iter().map(|one| id(one)).collect();
        ok(app, "PUT", &format!("{uri}/related"), Some(json!({"goes_with": near, "similar": near}))).await;
        // Combo từng bán: món bị ẩn ở A, món tắt.
        let mut combo = simple("Combo", "COMBO");
        combo["kind"] = json!("bundle");
        let combo = post("/products", combo).await;
        let slot = format!("/products/{}/variants/{}/components", id(&combo), id(&combo["variants"][0]));
        let parts = json!({"components": [{"variant_id": legal["variants"][0]["id"]}, {"variant_id": sold["variants"][0]["id"]}]});
        ok(app, "PUT", &slot, Some(parts)).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&combo)), None).await;
        ok(app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;

        // Bộ sưu tập: đang hiện (chọn tay đủ mọi hàng kín; theo danh mục ẩn), ẩn, chưa tới giờ, hết giờ.
        let mut picked = near.clone();
        picked.retain(|one| *one != id(&trashed));
        picked.push(id(&sold));
        post("/collections", named("Bộ", json!({"product_ids": picked}))).await;
        post("/collections", named("Theo", json!({"rules": {"category_ids": [hidden, shelf]}}))).await;
        post("/collections", named("Zkin bộ ẩn", json!({"visible": false}))).await;
        post("/collections", named("Zkin sắp", json!({"starts_at": "2030-01-02T00:00:00Z"}))).await;
        post("/collections", named("Zkin xong", json!({"starts_at": "2029-01-01T00:00:00Z", "ends_at": "2029-02-01T00:00:00Z"}))).await;
        // Địa chỉ cũ của thứ kín.
        for (kind, one, name) in [("products", id(&draft), "Zkin nhap"), ("categories", hidden.clone(), "Zkin ẩn")] {
            let moved = json!({"translations": [{"locale": "vi", "name": name, "slug": format!("zkin-moi-{kind}")}]});
            ok(app, "PATCH", &format!("/{kind}/{one}"), Some(moved)).await;
        }
        world.work().await;

        let q = "locale=vi&site=a";
        let mut open: Vec<String> = Vec::new();
        for more in ["", "&sort=price", "&sort=price&order=desc", "&price_min=1", "&attributes=chat:gang", "&attributes=mau:do,tim", "&count=true", "&attributes=chat:gang,la&sort=price"] {
            open.push(format!("/products?{q}{more}"));
            open.push(format!("/products?{q}&category={shelf}{more}"));
        }
        for more in ["", "&attributes=chat:gang", "&attributes=mau:do", "&price_max=99999999"] {
            open.push(format!("/product-filters?{q}{more}"));
            open.push(format!("/product-filters?{q}&category={shelf}{more}"));
        }
        for typed in ["zkin", "ch", "zz", "zkin-tim", "combo"] {
            open.push(format!("/product-suggestions?{q}&q={typed}"));
            open.push(format!("/products?{q}&q={typed}"));
        }
        for path in [
            "/products/chao-zz", "/products/chao-zz/related", "/products/combo", "/products/combo/related", "/categories", "/categories/bep",
            "/collections", "/collections/bo", "/collections/bo/products", "/collections/theo", "/collections/theo/products",
        ] {
            open.push(format!("{path}?{q}"));
        }
        open.push(format!("/collections/bo/products?{q}&sort=price"));
        open.push(format!("/categories?{q}&parent={shelf}"));
        for path in ["/san-pham/chao-zz", "/san-pham/combo", "/danh-muc/bep", "/bo-suu-tap/bo"] {
            open.push(format!("/resolve?{q}&path={path}"));
        }
        for kind in ["product", "category", "collection"] {
            open.push(format!("/sitemap.xml?site=a&kind={kind}"));
        }
        let mut leaks = Vec::new();
        for uri in &open {
            let (status, body) = text(app, uri).await;
            assert_eq!(status, 200, "{uri}: {body}");
            // Chữ người gọi tự gõ không vọng lại ở câu trả lời nào nên không phải trừ.
            if body.contains(MARK) || body.contains("13131") {
                let at = body.find(MARK).or(body.find("13131")).unwrap_or_default();
                leaks.push(format!("{uri}: …{}…", body.get(at.saturating_sub(80)..(at + 60).min(body.len())).unwrap_or("?")));
            }
        }
        // Website cả khách: thứ của B và thứ chỉ bị ẩn ở A thì được hiện, còn lại không.
        let whole = text(app, "/sitemap.xml").await;
        assert_eq!(whole.0, 200, "{}", whole.1);
        for slug in ["zkin-nhap", "zkin-moi", "zkin-rac", "zkin-ngung", "zkin-an", "zkin-con", "zkin-trong-bep", "zkin-bo-an", "zkin-sap", "zkin-xong"] {
            if whole.1.contains(slug) {
                leaks.push(format!("sitemap cả khách: {slug}"));
            }
        }
        assert_eq!(leaks, Vec::<String>::new());

        // Hỏi thẳng từng thứ: 404 (hay 451 với thứ bị ẩn vì pháp lý), và câu lỗi không nói gì hơn thứ người gọi gõ.
        for (uri, expected) in [
            ("/products/zkin-nhap", 404), ("/products/zkin-moi-products", 404), ("/products/zkin-rac", 404), ("/products/zkin-cua-b", 404),
            ("/products/zkin-bi-an", 451), ("/products/zkin-ngung", 200), ("/categories/zkin-an", 404), ("/categories/zkin-moi-categories", 404),
            ("/categories/zkin-con", 404), ("/categories/zkin-trong-bep", 404), ("/categories/zkin-phap-ly", 451), ("/categories/zkin-nhanh-b", 404),
            ("/collections/zkin-bo-an", 404), ("/collections/zkin-sap", 404), ("/collections/zkin-xong", 404), ("/collections/zkin-sap/products", 404),
        ] {
            let got = text(app, &format!("{uri}?{q}")).await;
            assert_eq!(got.0, expected, "{uri}: {}", got.1);
        }
        for (path, expected) in [
            ("/san-pham/zkin-nhap", 404), ("/san-pham/zkin-moi-products", 404), ("/san-pham/zkin-cua-b", 404), ("/san-pham/zkin-bi-an", 451),
            ("/danh-muc/zkin-an", 404), ("/danh-muc/zkin-con", 404), ("/danh-muc/zkin-phap-ly", 451), ("/bo-suu-tap/zkin-sap", 404), ("/bo-suu-tap/zkin-bo-an", 404),
        ] {
            let got = text(app, &format!("/resolve?{q}&path={path}")).await;
            assert_eq!(got.0, expected, "{path}: {}", got.1);
        }
        for (key, value, expected) in [
            ("category", &hidden, 404), ("category", &below, 404), ("category", &banned, 451), ("category", &other, 404),
        ] {
            for list in ["/products", "/product-filters"] {
                let got = text(app, &format!("{list}?{q}&{key}={value}")).await;
                assert_eq!(got.0, expected, "{list} {value}: {}", got.1);
            }
            let got = text(app, &format!("/categories?{q}&parent={value}")).await;
            assert_eq!(got.0, expected, "con của {value}: {}", got.1);
        }
        // Thứ của B hiện ở B: test soi đúng chỗ.
        assert!(public(app, "/products?locale=vi&site=b").await.1.to_string().contains(&id(&far)));
    })
    .await
    .unwrap();
}

/// Đã khai lượng tịnh ở cột thì thuộc tính cùng mã "không hiện nữa ở mọi chỗ người mua thấy" (K12). Trang sản phẩm theo đúng; bộ lọc và danh sách
/// đang lọc vẫn đọc giá trị cũ từ `catalog_facet`.
#[tokio::test]
async fn bo_loc_con_noi_gia_tri_da_bi_cot_thay() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let weight = json!({"code": "khoi-luong", "kind": "number", "names": {"vi": "Khối lượng"}, "units": {"vi": "g"}, "filterable": true});
        ok(app, "POST", "/attributes", Some(weight)).await;
        let made = world.product("Cà phê").await;
        let uri = format!("/products/{}", id(&made));
        ok(app, "PATCH", &format!("{uri}/attributes"), Some(json!({"values": {"khoi-luong": 250}}))).await;
        let variant = format!("{uri}/variants/{}", id(&made["variants"][0]));
        ok(app, "PATCH", &variant, Some(json!({"net_content": {"value": 500, "unit": "g"}}))).await;
        let (_, page) = public(app, "/products/ca-phe?locale=vi").await;
        assert_eq!(page["data"]["attributes"], json!([]), "trang sản phẩm bỏ thuộc tính đã bị cột thay");
        let (_, filters) = public(app, "/product-filters?locale=vi").await;
        let old = public(app, "/products?locale=vi&attributes=khoi-luong:250..250").await.1;
        assert!(
            filters["data"]["attributes"] == json!([]) && old["data"].as_array().is_none_or(Vec::is_empty),
            "bộ lọc vẫn nói 250 g: {} ; lọc 250 g vẫn ra hàng 500 g: {}",
            filters["data"]["attributes"],
            old["data"][0]["name"]
        );
    })
    .await
    .unwrap();
}
