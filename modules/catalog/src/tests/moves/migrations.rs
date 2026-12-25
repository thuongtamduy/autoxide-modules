//! Lùi từng bước rồi nâng lại, với dữ liệu ở MỌI bảng; dữ liệu dẫn xuất do m0019 dựng phải như lúc ghi.

use super::*;
use crate::price_plans::tests::at;
use crate::price_spans::tests::every_write::exact;
use autoxide_testkit::SchemaSnapshot;

async fn schema(app: &TestApp) -> SchemaSnapshot {
    let own = |name: &str| name.starts_with("catalog_") && name != "catalog_migrations";
    autoxide_testkit::schema_snapshot_where(app.database(), own).await.unwrap()
}

/// Lùi N bước rồi nâng N bước, với mọi N: schema như đầu; và lùi hết thì sạch.
#[tokio::test]
async fn lui_tung_buoc_nang_lai_moi_do_sau() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let (app, tree) = acme(test).await;
        roundtrip::fill(&app, &tree).await;
        // Một dòng việc cần chú ý (luật đang tắt nên không tự có).
        let tenant = app.tenant("acme").await.unwrap();
        let some = kit::uuid(Uuid::now_v7(), sqlite(&app));
        let day = if sqlite(&app) { "'2030-01-01'" } else { "DATE '2030-01-01'" };
        let sql = format!(
            "INSERT INTO catalog_sale_issue (id, tenant_id, org_id, product_id, state, stop_on, problems, created_at, updated_at) \
             SELECT {some}, :tenant, p.org_id, p.id, 'warned', {day}, '[]', p.created_at, p.created_at FROM catalog_product p WHERE p.tenant_id = :tenant AND p.status = 'active' LIMIT 1"
        );
        assert_eq!(kit::run(&tenant, &sql).await, 1);
        let full = schema(&app).await;
        let counts = dump(&tenant, &[]).await;
        for (table, rows) in &counts {
            assert!(!rows.is_empty(), "{table} chưa có dữ liệu");
        }
        let all = crate::migration::all().len();
        for depth in 1..=all {
            for _ in 0..depth {
                assert!(kit::down(&app).await);
            }
            if depth == all {
                // Core có thể thêm bước của bảng phụ (event, job).
                while kit::down(&app).await {}
                let left: Vec<String> = schema(&app).await.tables.into_iter().map(|one| one.name).collect();
                assert_eq!(left, Vec::<String>::new(), "lùi hết mà còn bảng");
            }
            kit::up(&app).await;
            assert_eq!(schema(&app).await, full, "lùi {depth} bước");
        }
    })
    .await
    .unwrap();
}

/// Lùi về trước m0019 rồi nâng: giá theo khoảng giờ và khoá tìm như lúc ghi (trừ từ đồng nghĩa: bảng của nó đã mất khi lùi).
#[tokio::test]
async fn m0019_dung_lai_dung_nhu_luc_ghi() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let (app, tree) = acme(test).await;
        roundtrip::fill(&app, &tree).await;
        let list = crate::tests::ok(&app, "GET", "/synonyms", None).await;
        crate::tests::ok(&app, "DELETE", &format!("/synonyms/{}", id(&list[0])), None).await;
        // Hàng bị ẩn: lùi m0024 biến nó thành nháp, nên gỡ mọi lệnh ẩn trước.
        let active =
            crate::tests::ok(&app, "GET", "/restrictions?active=true&limit=100", None).await;
        for one in active.as_array().unwrap() {
            crate::tests::ok(
                &app,
                "POST",
                &format!("/restrictions/{}/lift", id(one)),
                Some(json!({"lift_reason": "x"})),
            )
            .await;
        }
        settle(&app).await;
        app.clock().advance(autoxide_kernel::time::Duration::from_mins(11));
        settle(&app).await;
        let tenant = app.tenant("acme").await.unwrap();
        let read = async || {
            let mut all = dump(&tenant, &["catalog_price_span.id"]).await;
            all.retain(|table, _| table == "catalog_price_span" || table == "catalog_product_text");
            let texts = all.get_mut("catalog_product_text").unwrap();
            *texts = texts
                .iter()
                .map(|row| {
                    let of = |name: &str| {
                        row.split('|')
                            .find(|one| one.starts_with(name))
                            .unwrap_or_default()
                            .to_owned()
                    };
                    {
                        let words: BTreeSet<String> = of("search_folded=")
                            .trim_end_matches('\'')
                            .split_whitespace()
                            .map(str::to_owned)
                            .collect();
                        format!("{} {words:?}", of("id="))
                    }
                })
                .collect();
            all
        };
        let before = read().await;
        kit::down_to(&app, "m0019_sort_and_search").await;
        kit::up(&app).await;
        exact(&tenant, "sau khi nâng").await;
        assert_eq!(differences(&before, &read().await), Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Hai khách trong cùng một database cùng giữ một thương hiệu cùng ID (nhánh tách ra được chép), mỗi bên đã đổi tên bản của mình. Lùi về trước
/// m0019 rồi nâng lại: khoá tìm của mỗi khách chỉ có tên hãng của CHÍNH khách đó.
#[tokio::test]
async fn m0019_khong_lan_ten_hang_giua_hai_khach() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let brand = crate::tests::ok(&app, "POST", "/brands", Some(json!({"name": "Hãng"}))).await;
        for (sku, org) in [("A", tree.a), ("B", tree.b)] {
            let mut body = crate::tests::simple(&format!("Hàng {sku}"), sku);
            body["org_id"] = json!(org.as_uuid());
            body["brand_id"] = brand["id"].clone();
            crate::tests::on_sale(&app, "ada", body).await;
        }
        settle(&app).await;
        for (slug, org, name) in [("acme-a", tree.a, "Bimatcuaa"), ("acme-b", tree.b, "Bimatcuab")]
        {
            let new = app.split_tenant("acme", org, slug, "spare").await.unwrap();
            app.users().set(slug, boss().in_tenant(new.id()));
            settle(&app).await;
            ok_as(
                &app,
                slug,
                "PATCH",
                &format!("/brands/{}", id(&brand)),
                Some(json!({"name": name})),
            )
            .await;
            settle(&app).await;
        }
        let keys = async |slug: &str| {
            let tenant = app.tenant(slug).await.unwrap();
            let query = "SELECT search_folded FROM catalog_product_text WHERE tenant_id = :tenant";
            let rows = kit::text(&tenant, query).await;
            // So tập từ: lúc dựng lại, SKU viết liền lặp thêm một lần.
            let words = rows.iter().flat_map(|row| row.split_whitespace().map(str::to_owned));
            words.collect::<BTreeSet<String>>()
        };
        let before = (keys("acme-a").await, keys("acme-b").await);
        assert!(before.0.contains("bimatcuaa") && before.1.contains("bimatcuab"), "{before:?}");
        // Cả hai khách mới nằm ở database `spare`.
        kit::again_from(app.tenant("acme-a").await.unwrap().database(), "m0019_sort_and_search")
            .await;
        assert_eq!((keys("acme-a").await, keys("acme-b").await), before);
    })
    .await
    .unwrap();
}

/// Lùi về trước m0027 rồi nâng lại: khoá của tìm kiếm chung như lúc ghi, ở mọi hàng (cả hàng trong thùng rác), danh mục, thương hiệu; hai khách
/// trong cùng một database cùng giữ một ID (danh mục, thương hiệu dùng chung được chép khi tách) thì mỗi bên theo tên của mình. Nhiều dòng hơn một
/// lượt của bước dữ liệu.
#[tokio::test]
async fn m0027_dung_lai_dung_nhu_luc_ghi() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        // Hàng nhiều cỡ, hai ngôn ngữ, có mã vạch; và một hàng trong thùng rác.
        crate::tests::ok(&app, "POST", "/products", Some(crate::tests::pan())).await;
        let trashed = crate::tests::simple("Trong thùng rác", "RAC-1");
        let trashed = crate::tests::ok(&app, "POST", "/products", Some(trashed)).await;
        crate::tests::ok(&app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;
        for (sku, org) in [("QA", tree.a), ("QB", tree.b)] {
            for number in 0..5 {
                let name = format!("Chung {number}");
                let (brand, category) = if sku == "QA" {
                    let brand = json!({"name": name, "org_id": tree.root.as_uuid()});
                    let brand = id(&crate::tests::ok(&app, "POST", "/brands", Some(brand)).await);
                    (brand, category_at(&app, "ada", &name, tree.root.as_uuid(), None).await)
                } else {
                    let of = async |uri: &str| {
                        let all = crate::tests::ok(&app, "GET", uri, None).await;
                        all.as_array().unwrap().clone()
                    };
                    let brands = of("/brands?limit=100").await;
                    let categories = of("/categories?limit=100").await;
                    let brand = brands.iter().find(|one| one["name"] == name.as_str()).unwrap();
                    let category = categories
                        .iter()
                        .find(|one| one["translations"][0]["name"] == name.as_str())
                        .unwrap();
                    (id(brand), id(category))
                };
                let mut body =
                    crate::tests::simple(&format!("Hàng {sku}"), &format!("{sku}-{number}"));
                body["org_id"] = json!(org.as_uuid());
                body["brand_id"] = json!(brand);
                body["category_ids"] = json!([category]);
                crate::tests::on_sale(&app, "ada", body).await;
            }
        }
        settle(&app).await;
        for (slug, org) in [("acme-a", tree.a), ("acme-b", tree.b)] {
            let new = app.split_tenant("acme", org, slug, "spare").await.unwrap();
            app.users().set(slug, boss().in_tenant(new.id()));
            settle(&app).await;
            for kind in ["brands", "categories"] {
                let all = ok_as(&app, slug, "GET", &format!("/{kind}?limit=100"), None).await;
                for one in all.as_array().unwrap() {
                    let name = format!("{slug} {}", id(one));
                    let body = match kind {
                        "brands" => json!({"name": name}),
                        _ => json!({"translations": [{"locale": "vi", "name": name}]}),
                    };
                    ok_as(&app, slug, "PATCH", &format!("/{kind}/{}", id(one)), Some(body)).await;
                }
            }
        }
        settle(&app).await;
        let mut read = Vec::new();
        for slug in ["acme", "acme-a", "acme-b"] {
            let tenant = app.tenant(slug).await.unwrap();
            for table in ["catalog_product", "catalog_category", "catalog_brand"] {
                read.push((tenant.clone(), table));
            }
        }
        let keys = async || {
            let mut all = Vec::new();
            for (tenant, table) in &read {
                let columns = ["id".to_owned(), "search_key".to_owned()];
                let rows = kit::rows(tenant, table, &columns, sqlite(&app)).await;
                // So tập từ: tên các ngôn ngữ, mã các biến thể có thể nối theo thứ tự khác.
                let words = rows.iter().map(|row| {
                    row.trim_end_matches('\'')
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect::<BTreeSet<_>>()
                });
                all.push((*table, words.collect::<BTreeSet<_>>()));
            }
            all
        };
        let before = keys().await;
        for (table, rows) in &before {
            // ID, và ít nhất một từ.
            assert!(rows.iter().all(|row| row.len() >= 2), "{table}: {rows:?}");
        }
        assert!(before[4].1.len() >= 5 && before[5].1.len() >= 5, "đủ nhiều hơn một lượt");
        for slug in ["acme", "acme-a"] {
            let tenant = app.tenant(slug).await.unwrap();
            kit::again_from(tenant.database(), "m0027_find").await;
        }
        assert_eq!(keys().await, before);
    })
    .await
    .unwrap();
}
