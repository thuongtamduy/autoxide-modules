//! Chi phí của danh sách và bộ đếm: số câu truy vấn, và trần số sản phẩm được đếm.

use autoxide_kernel::tenancy::RequestDomain;

use super::*;
use crate::attributes::public::response;
use crate::config::{Shop, Shops};
use crate::images::ProductImages;
use crate::public::{PublicFilter, PublicService};
use crate::tests::public_names;

#[tokio::test]
async fn so_cau_sql_khong_theo_so_san_pham() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        attribute(&app, choice("Màu", &["Đỏ", "Xanh"])).await;
        attribute(&app, choice("Chất liệu", &["Lụa"])).await;
        let grow = async |from: usize, to: usize| {
            for number in from..to {
                let body =
                    shirt(&format!("Áo {number}"), &[("do", "s", 1000), ("xanh", "s", 1000)]);
                let made = on_sale(&app, "ada", body).await;
                set(&app, &format!("/products/{}", id(&made)), json!({"chat-lieu": "lua"})).await;
            }
        };
        let cost = async |uri: &str| {
            let uri = format!("/api/v1/catalog/public{uri}");
            let (answer, statements) = app.statements(app.get(&uri).send()).await;
            assert!(answer.unwrap().status_code().is_success(), "{uri}");
            statements.len()
        };
        let uris = [
            "/products?locale=vi&attributes=mau:do;chat-lieu:lua",
            "/product-filters?locale=vi",
            "/product-filters?locale=vi&attributes=mau:do;chat-lieu:lua",
            "/products/ao-0?locale=vi",
        ];
        grow(0, 1).await;
        let mut few = Vec::new();
        for uri in uris {
            few.push(cost(uri).await);
        }
        grow(1, 7).await;
        for (uri, few) in uris.into_iter().zip(few) {
            assert_eq!(cost(uri).await, few, "{uri}");
        }
    })
    .await
    .unwrap();
}

/// Quá trần thì chỉ đếm các sản phẩm mới nhất và nói rõ; danh sách vẫn thấy hết.
#[tokio::test]
async fn dem_co_tran() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        attribute(&app, choice("Màu", &["Đỏ", "Xanh"])).await;
        for (name, color) in [("Cũ", "xanh"), ("Giữa", "do"), ("Mới", "do")] {
            on_sale(&app, "ada", shirt(name, &[(color, "s", 1000)])).await;
        }
        let content = app.api::<dyn content::api::Content>().unwrap();
        let shops = Shops::new(Shop::default(), None);
        let service = PublicService::new(shops, content, ProductImages::default());
        let tenant = app.default_tenant();
        let (domain, everything) = (RequestDomain::default(), PublicFilter::default());
        let site = content::api::SiteChoice::of(None, &domain);
        let view = service.view(&tenant, site, "vi").await.unwrap();
        for (counted_max, total, capped, colors) in
            [(2, 2, true, vec!["do=2"]), (3, 3, false, vec!["do=2", "xanh=1"])]
        {
            let filters = service.filters(&tenant, &view, &everything, counted_max);
            let answer = serde_json::to_value(response(filters.await.unwrap(), &view)).unwrap();
            assert_eq!((&answer["total"], &answer["capped"]), (&json!(total), &json!(capped)));
            assert_eq!(counted(&answer, "mau"), colors);
        }
        // Đếm quá giờ: vẫn trả mọi bộ lọc, chỉ thiếu số.
        let mut late = service.filters(&tenant, &view, &everything, 3).await.unwrap();
        late.counts = None;
        let answer = serde_json::to_value(response(late, &view)).unwrap();
        assert_eq!((&answer["total"], &answer["capped"]), (&json!(null), &json!(false)));
        assert_eq!(counted(&answer, "mau"), ["do=null", "xanh=null"]);
        let listed = public_names(&app, "/products?locale=vi&attributes=mau:xanh").await;
        assert_eq!(listed, ["Cũ"]);
    })
    .await
    .unwrap();
}
