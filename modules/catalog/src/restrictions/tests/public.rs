//! Thứ bị ẩn không còn ở đường đọc công khai nào, kể cả lẫn trong combo, bộ sưu tập, gợi ý; gỡ ẩn thì trở lại nguyên như cũ.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::tenancy::OrgId;

use super::*;
use crate::api::{Catalog, PriceQuery};
use crate::price_plans::tests::World;
use crate::tests::categories::category;
use crate::tests::{id, ok, on_sale, refused, simple};
use autoxide_testkit::TestDatabase;

/// Chữ chỉ có ở thứ sắp bị ẩn.
const SECRET: &str = "Gang Bí Mật";
const SKU: &str = "SKU-KIN";

/// Mọi endpoint công khai của module có thể nhắc tới một sản phẩm hay danh mục khác thứ đang hỏi.
fn everywhere(category: &str) -> Vec<String> {
    let q = "locale=vi";
    let mut all: Vec<String> = [
        format!("/products?{q}"),
        format!("/products?{q}&sort=price"),
        format!("/products?{q}&price_min=1&price_max=999999999"),
        format!("/products?{q}&q=gang"),
        format!("/products?{q}&q=sku-kin"),
        format!("/product-filters?{q}"),
        format!("/product-suggestions?{q}&q=gang"),
        format!("/products/ban-kem/related?{q}"),
        format!("/products/ban-kem?{q}"),
        format!("/products/combo?{q}"),
        format!("/categories?{q}"),
        format!("/collections?{q}"),
        format!("/collections/bo?{q}"),
        format!("/collections/bo/products?{q}"),
        format!("/collections/theo-gia/products?{q}"),
        format!("/brands/hang?{q}"),
        format!("/resolve?{q}&path=/san-pham/combo"),
        "/sitemap.xml?".to_owned(),
        "/sitemap.xml?kind=product".to_owned(),
        "/sitemap.xml?kind=category".to_owned(),
    ]
    .into();
    all.push(format!("/products?{q}&category={category}"));
    all
}

struct Shop {
    world: World,
    /// Sản phẩm sẽ bị ẩn, combo chứa nó, danh mục chứa nó.
    hidden: Value,
    bundle: Value,
    category: String,
}

async fn shop(test: &TestDatabase) -> Shop {
    let world = World::new(test).await;
    let app = &world.app;
    let put = app.put("/api/v1/kernel/settings/content.site_url").token("ada");
    let set = put.json(json!({"value": "https://example.com"})).send().await.unwrap();
    assert!(set.status_code().is_success(), "{}", set.text());
    let shelf = category(app, "Bếp", None).await;
    let brand = id(&ok(app, "POST", "/brands", Some(json!({"name": "Hãng"}))).await);
    let sell = async |name: &str, sku: &str| {
        let mut body = simple(name, sku);
        body["category_ids"] = json!([shelf]);
        body["brand_id"] = json!(brand);
        on_sale(app, "ada", body).await
    };
    let hidden = sell(&format!("Chảo {SECRET}"), SKU).await;
    let other = sell("Bán kèm", "KEM").await;
    let mut bundle = simple("Combo", "COMBO");
    bundle["kind"] = json!("bundle");
    let bundle = ok(app, "POST", "/products", Some(bundle)).await;
    let slot =
        format!("/products/{}/variants/{}/components", id(&bundle), id(&bundle["variants"][0]));
    let parts = json!([{"variant_id": hidden["variants"][0]["id"]}, {"variant_id": other["variants"][0]["id"]}]);
    ok(app, "PUT", &slot, Some(json!({"components": parts}))).await;
    ok(app, "POST", &format!("/products/{}/put-on-sale", id(&bundle)), None).await;
    let near = json!({"goes_with": [hidden["id"]], "similar": [hidden["id"], bundle["id"]]});
    ok(app, "PUT", &format!("/products/{}/related", id(&other)), Some(near)).await;
    for (name, more) in [
        ("Bộ", json!({"product_ids": [hidden["id"], other["id"]]})),
        ("Theo giá", json!({"rules": {"price_to_minor": 999_999}})),
    ] {
        let mut body = more;
        body["translations"] = json!([{"locale": "vi", "name": name}]);
        ok(app, "POST", "/collections", Some(body)).await;
    }
    world.work().await;
    Shop { world, hidden, bundle, category: shelf }
}

#[tokio::test]
async fn san_pham_bi_an_khong_con_o_dau() {
    TestDatabase::run(async |test| {
        let Shop { world, hidden, bundle, category } = shop(test).await;
        let app = &world.app;
        let uri = format!("/products/{}", id(&hidden));
        // Địa chỉ cũ của nó, từ trước khi bị ẩn.
        let renamed = json!({"translations": [{"locale": "vi", "name": format!("Chảo {SECRET}"), "slug": "chao-moi"}]});
        ok(app, "PATCH", &uri, Some(renamed)).await;
        world.work().await;
        let leaks = async || {
            let mut leaks = Vec::new();
            for uri in everywhere(&category) {
                let (status, text) = page(app, &uri).await;
                assert_eq!(status, 200, "{uri}: {text}");
                if text.contains(SECRET) || text.contains(SKU) || text.contains("chao-moi") {
                    leaks.push(uri);
                }
            }
            leaks
        };
        let before = leaks().await;
        assert!(before.len() >= 12, "test phải soi đúng chỗ hàng này từng hiện: {before:?}");
        let combo = page(app, "/products/combo?locale=vi").await.1;
        assert!(combo.contains("\"sale_status\":\"on_sale\""), "{combo}");

        let done = restrict(app, &uri, complaint()).await;
        assert_eq!(leaks().await, Vec::<String>::new());
        world.work().await;
        assert_eq!(leaks().await, Vec::<String>::new());
        // 451 ở địa chỉ hiện tại, địa chỉ cũ, và mọi endpoint hỏi thẳng nó; không nói vì sao, không nói tên.
        let old = hidden["translations"][0]["slug"].as_str().unwrap();
        for uri in [
            "/products/chao-moi?locale=vi".to_owned(),
            "/products/chao-moi/related?locale=vi".to_owned(),
            "/resolve?locale=vi&path=/san-pham/chao-moi".to_owned(),
            format!("/resolve?locale=vi&path=/san-pham/{old}"),
            format!("/resolve?path=/san-pham/{old}"),
            format!("/products/{old}?locale=vi"),
        ] {
            let (status, text) = page(app, &uri).await;
            assert_eq!(status, 451, "{uri}: {text}");
            assert!(text.contains("catalog.public_restricted"), "{text}");
            for word in [SECRET, "sở hữu", "Sở hữu", "chao-moi"] {
                assert!(!text.contains(word), "{uri}: {text}");
            }
        }
        // Combo có nó: trang còn mở, không nói gì về nó, không mua được.
        let combo = page(app, "/products/combo?locale=vi").await.1;
        assert!(combo.contains("\"sale_status\":\"unavailable\""), "{combo}");
        let catalog = app.api::<dyn Catalog>().unwrap();
        let tenant = app.default_tenant();
        let ids = [&hidden, &bundle].map(|one| id(&one["variants"][0]).parse().unwrap());
        let sold = async || {
            let mut all: Vec<_> = catalog.variants(&tenant, &ids, None).await.unwrap();
            all.sort_by_key(|one| one.id != ids[0]);
            let root = OrgId::from_uuid(hidden["org_id"].as_str().unwrap().parse().unwrap());
            let query = PriceQuery::new(root, Currency::VND, &ids);
            let priced = catalog.list_prices(&tenant, query).await.unwrap();
            let allowed = catalog.sale_conditions(&tenant, &ids, None).await.unwrap();
            let allowed = ids.map(|id| allowed.iter().find(|one| one.variant_id == id).unwrap().allowed);
            let marked: Vec<_> = all.iter().map(|one| (one.sellable, one.restricted)).collect();
            (marked, priced.iter().any(|one| one.variant_id == ids[0]), allowed)
        };
        assert_eq!(sold().await, (vec![(false, true), (false, false)], false, [false, false]));
        let products = [id(&hidden).parse().unwrap()];
        assert!(catalog.products(&tenant, &products).await.unwrap()[0].restricted);
        // Không mở bán lại được; vẫn sửa được. Hàng mới không chiếm được địa chỉ cũ của nó.
        ok(app, "POST", &format!("{uri}/stop-selling"), None).await;
        refused(app, "POST", &format!("{uri}/put-on-sale"), None, (409, "catalog.product_restricted")).await;
        assert_eq!(page(app, "/products/chao-moi?locale=vi").await.0, 451, "ngừng bán rồi vẫn 451");
        let mut squatter = simple("Kẻ chiếm chỗ", "CHIEM");
        squatter["translations"][0]["slug"] = json!(old);
        let squatter = ok(app, "POST", "/products", Some(squatter)).await;
        let open = format!("/products/{}/put-on-sale", id(&squatter));
        refused(app, "POST", &open, None, (409, "catalog.address_reserved")).await;

        lift(app, &done).await;
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
        world.work().await;
        assert_eq!(leaks().await, before);
        assert_eq!(sold().await, (vec![(true, false), (true, false)], true, [true, true]));
        assert_eq!(page(app, "/products/chao-moi?locale=vi").await.0, 200);
        assert!(page(app, &format!("/resolve?locale=vi&path=/san-pham/{old}")).await.1.contains("/san-pham/chao-moi"));
    })
    .await
    .unwrap();
}

/// Danh mục bị ẩn: 451 ở địa chỉ của nó, mọi danh mục dưới nó không có trang, tên nó không còn ở đâu; hàng trong đó vẫn bán.
#[tokio::test]
async fn danh_muc_bi_an() {
    TestDatabase::run(async |test| {
        let Shop { world, category: shelf, .. } = shop(test).await;
        let app = &world.app;
        let top = category(app, SECRET, None).await;
        let below = category(app, "Bên dưới", Some(&top)).await;
        let mut body = simple("Trong nhóm", "TRONG");
        body["category_ids"] = json!([below]);
        on_sale(app, "ada", body).await;
        let uri = format!("/categories/{top}");
        let renamed =
            json!({"translations": [{"locale": "vi", "name": SECRET, "slug": "nhom-moi"}]});
        ok(app, "PATCH", &uri, Some(renamed)).await;
        let mut soi = everywhere(&shelf);
        soi.push("/products/trong-nhom?locale=vi".to_owned());
        let leaks = async || {
            let mut leaks = Vec::new();
            for uri in &soi {
                let (status, text) = page(app, uri).await;
                assert_eq!(status, 200, "{uri}: {text}");
                if [SECRET, "nhom-moi", "Bên dưới", "ben-duoi"]
                    .iter()
                    .any(|word| text.contains(word))
                {
                    leaks.push(uri.clone());
                }
            }
            leaks
        };
        // Hàng của chảo cũng mang chữ này trong tên: ẩn nó trước để chỉ còn soi danh mục.
        let (_, list) = crate::tests::public(app, "/products?locale=vi&q=sku-kin").await;
        restrict(app, &format!("/products/{}", id(&list["data"][0])), complaint()).await;
        let before = leaks().await;
        assert!(before.len() >= 3, "{before:?}");

        let done = restrict(app, &uri, complaint()).await;
        assert_eq!(leaks().await, Vec::<String>::new());
        for uri in [
            "/categories/nhom-moi?locale=vi".to_owned(),
            "/resolve?locale=vi&path=/danh-muc/nhom-moi".to_owned(),
            "/resolve?locale=vi&path=/danh-muc/gang-bi-mat".to_owned(),
            format!("/products?locale=vi&category={top}"),
            format!("/categories?locale=vi&parent={top}"),
        ] {
            let (status, text) = page(app, &uri).await;
            assert_eq!(status, 451, "{uri}: {text}");
            assert!(!text.contains(SECRET) && !text.contains("nhom-moi"), "{text}");
        }
        assert_eq!(page(app, "/categories/ben-duoi?locale=vi").await.0, 404);
        let sold = page(app, "/products/trong-nhom?locale=vi").await.1;
        assert!(sold.contains("\"sale_status\":\"on_sale\""), "{sold}");
        refused(app, "DELETE", &uri, None, (409, "catalog.category_restricted")).await;
        lift(app, &done).await;
        assert_eq!(leaks().await, before);
    })
    .await
    .unwrap();
}
