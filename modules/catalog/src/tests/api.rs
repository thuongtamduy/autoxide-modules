//! `catalog::api::Catalog` như module khác gọi: theo lô, đúng nút bán, không N+1.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::tenancy::root_of;

use super::categories::category;
use super::*;
use crate::api::{Catalog, MAX_IDS, PriceQuery};

fn uuid(value: &Value) -> Uuid {
    value["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn doc_theo_lo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let kitchen = category(&app, "Bếp", None).await;
        let pans = category(&app, "Chảo", Some(&kitchen)).await;
        let mut body = pan();
        body["category_ids"] = json!([pans]);
        let made = on_sale(&app, "ada", body).await;
        let draft = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let (tenant, catalog) = (app.default_tenant(), app.api::<dyn Catalog>().unwrap());
        let ids = [
            uuid(&draft["variants"][0]),
            uuid(&made["variants"][0]),
            uuid(&made["variants"][0]),
            Uuid::now_v7(),
        ];
        let found = catalog.variants(&tenant, &ids, Some("en")).await.unwrap();
        assert_eq!(found.len(), 2);
        let big = found.iter().find(|one| one.sku == "CG26").unwrap();
        assert_eq!(
            (big.name.as_str(), big.label.as_str(), big.locale.as_str(), big.sellable),
            ("Cast iron pan", "26 cm", "en", true)
        );
        assert_eq!(
            (big.tax_category.as_deref(), big.weight_grams),
            (Some("vat.standard"), Some(3100))
        );
        let shirt = found.iter().find(|one| one.sku == "AO").unwrap();
        assert_eq!(
            (shirt.name.as_str(), shirt.locale.as_str(), shirt.sellable),
            ("Áo", "vi", false),
            "thiếu bản dịch thì ngôn ngữ mặc định; nháp không bán"
        );
        for code in [" cg26 ", "4006381333931"] {
            let found = catalog.variants_by_code(&tenant, code, None).await.unwrap();
            let found: Vec<Uuid> = found.iter().map(|one| one.id).collect();
            assert_eq!(found, [big.id], "{code}");
        }
        // SKU của hàng này là mã vạch của hàng kia: trả cả hai, bên gọi hỏi lại, không lấy bừa.
        ok(&app, "POST", "/products", Some(simple("Nhập nhằng", "4006381333931"))).await;
        let both = catalog.variants_by_code(&tenant, "4006381333931", None).await.unwrap();
        assert_eq!(both.len(), 2);
        assert!(catalog.variants_by_code(&tenant, "KHONG-CO", None).await.unwrap().is_empty());
        // Nhiều mã một lần: đúng thứ tự hỏi, mã lặp một lần, mã không có thì rỗng.
        let asked = ["KHONG-CO", " cg26 ", "4006381333931", "cg26", "", "AO"];
        let matched = catalog.variants_by_codes(&tenant, &asked, Some("en")).await.unwrap();
        let shape: Vec<(&str, usize)> =
            matched.iter().map(|one| (one.code.as_str(), one.variants.len())).collect();
        assert_eq!(shape, [("KHONG-CO", 0), ("cg26", 1), ("4006381333931", 2), ("AO", 1)]);
        assert_eq!(matched[1].variants[0], *big);
        let many = vec!["X"; crate::api::MAX_IDS + 1];
        let error = catalog.variants_by_codes(&tenant, &many, None).await.unwrap_err();
        assert_eq!(error.code(), "catalog.too_many_ids");
        let products = catalog.products(&tenant, &[uuid(&made)]).await.unwrap();
        let (pans, kitchen): (Uuid, Uuid) = (pans.parse().unwrap(), kitchen.parse().unwrap());
        assert_eq!(products[0].category_ids, [pans]);
        assert_eq!(products[0].category_ids_with_parents, [kitchen, pans]);
        assert_eq!(products[0].variant_ids.len(), 2);
        assert_eq!(catalog.currency(&tenant).await.unwrap(), Currency::VND);

        let root = root_of(tenant.id());
        let price = |currency: Currency| PriceQuery::new(root, currency, &ids);
        let prices = catalog.list_prices(&tenant, price(Currency::VND)).await.unwrap();
        let of_pan = prices.iter().find(|one| one.variant_id == big.id).unwrap();
        assert_eq!(
            (prices.len(), of_pan.amount_minor, of_pan.compare_at_minor, of_pan.tax_included),
            (2, 690_000, None, true)
        );
        assert!(catalog.list_prices(&tenant, price(Currency::USD)).await.unwrap().is_empty());
        // Trong thùng rác thì không còn.
        ok(&app, "DELETE", &format!("/products/{}", id(&draft)), None).await;
        assert_eq!(catalog.variants(&tenant, &ids, None).await.unwrap().len(), 1);
        assert_eq!(catalog.list_prices(&tenant, price(Currency::VND)).await.unwrap().len(), 1);

        let many = vec![Uuid::now_v7(); MAX_IDS + 1];
        assert_eq!(
            catalog.variants(&tenant, &many, None).await.unwrap_err().code(),
            "catalog.too_many_ids"
        );
        let (_, few) = app.statements(catalog.variants(&tenant, &ids[1..2], None)).await;
        for number in 0..6 {
            ok(&app, "POST", "/products", Some(simple("Áo", &format!("N{number}")))).await;
        }
        let (_, page) = send(&app, "ada", "GET", "/products", "*", None).await;
        let products: Vec<Uuid> = page["data"].as_array().unwrap().iter().map(uuid).collect();
        let infos = catalog.products(&tenant, &products).await.unwrap();
        let all: Vec<Uuid> = infos.iter().flat_map(|one| one.variant_ids.clone()).collect();
        let (found, more) = app.statements(catalog.variants(&tenant, &all, None)).await;
        assert_eq!((found.unwrap().len(), more.len()), (9, few.len()));
    })
    .await
    .unwrap();
}

/// Cửa hàng chỉ bán hàng của nút mình và nút trên; không khách nào đọc được của khách khác.
#[tokio::test]
async fn gia_theo_nut_ban_va_theo_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", 1, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.tenant("a").await.unwrap();
        let tree = Tree::planned(root_of(tenant.id())).plant(&app, Some("a")).await;
        let mut ids = Vec::new();
        for (sku, org) in [("R", tree.root), ("A", tree.a), ("B", tree.b)] {
            let mut body = simple(sku, sku);
            body["org_id"] = json!(org.as_uuid());
            ids.push(uuid(&ok(&app, "POST", "/products", Some(body)).await["variants"][0]));
        }
        let catalog = app.api::<dyn Catalog>().unwrap();
        let sold = async |org: OrgId| -> Vec<usize> {
            let query = PriceQuery::new(org, Currency::VND, &ids);
            let prices = catalog.list_prices(&tenant, query).await.unwrap();
            ids.iter()
                .enumerate()
                .filter(|(_, id)| prices.iter().any(|one| one.variant_id == **id))
                .map(|(at, _)| at)
                .collect()
        };
        assert_eq!(sold(tree.root).await, [0]);
        assert_eq!(sold(tree.a).await, [0, 1]);
        assert_eq!(sold(tree.a1).await, [0, 1]);
        assert_eq!(sold(tree.b).await, [0, 2]);
        let other = app.tenant("b").await.unwrap();
        assert!(catalog.variants(&other, &ids, None).await.unwrap().is_empty());
        assert!(catalog.variants_by_code(&other, "R", None).await.unwrap().is_empty());
        let query = PriceQuery::new(root_of(other.id()), Currency::VND, &ids);
        assert!(catalog.list_prices(&other, query).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
