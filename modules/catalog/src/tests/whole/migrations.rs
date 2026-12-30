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
        fill::fill(&app, &tree).await;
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
        fill::fill(&app, &tree).await;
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

/// Hai khách `acme`, `beta` trong cùng một database; `ada`, `eve` mọi quyền ở khách của mình.
async fn two(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .tenant("acme")
        .tenant("beta")
        .user_in("acme", "ada", 0xada, &ALL)
        .user_in("beta", "eve", 0xe7e, &ALL)
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

const BOTH: [(&str, &str); 2] = [("ada", "acme"), ("eve", "beta")];

/// Ở khách `slug`, đổi ID `from` thành `to` tại mọi cột `places`: ID chỉ duy nhất trong một khách, nên hai khách có thể giữ cùng một ID.
async fn same_id(app: &TestApp, slug: &str, places: &[(&str, &str)], from: &str, to: &str) {
    let tenant = app.tenant(slug).await.unwrap();
    let [from, to] = [from, to].map(|one| kit::uuid(one.parse().unwrap(), sqlite(app)));
    for (table, column) in places {
        let sql = format!(
            "UPDATE {table} SET {column} = {to} WHERE {column} = {from} AND tenant_id = :tenant"
        );
        assert!(kit::run(&tenant, &sql).await > 0, "{table}.{column}");
    }
}

const BRAND: [(&str, &str); 2] = [("catalog_brand", "id"), ("catalog_product", "brand_id")];
const CATEGORY: [(&str, &str); 3] = [
    ("catalog_category", "id"),
    ("catalog_category_text", "category_id"),
    ("catalog_product_category", "category_id"),
];

/// Hai khách trong cùng một database cùng giữ một thương hiệu cùng ID, mỗi bên một tên. Lùi về trước m0019 rồi nâng lại: khoá tìm của mỗi khách
/// chỉ có tên hãng của CHÍNH khách đó.
#[tokio::test]
async fn m0019_khong_lan_ten_hang_giua_hai_khach() {
    TestDatabase::run(async |test| {
        let app = two(test).await;
        let mut brands = Vec::new();
        for (who, name) in [("ada", "Bimatcuaa"), ("eve", "Bimatcuab")] {
            let brand = ok_as(&app, who, "POST", "/brands", Some(json!({"name": name}))).await;
            let mut body = crate::tests::simple("Hàng", "H");
            body["brand_id"] = brand["id"].clone();
            crate::tests::on_sale(&app, who, body).await;
            brands.push(id(&brand));
        }
        settle(&app).await;
        same_id(&app, "beta", &BRAND, &brands[1], &brands[0]).await;
        let keys = async |slug: &str| {
            let tenant = app.tenant(slug).await.unwrap();
            let query = "SELECT search_folded FROM catalog_product_text WHERE tenant_id = :tenant";
            let rows = kit::text(&tenant, query).await;
            // So tập từ: lúc dựng lại, SKU viết liền lặp thêm một lần.
            let words = rows.iter().flat_map(|row| row.split_whitespace().map(str::to_owned));
            words.collect::<BTreeSet<String>>()
        };
        let before = (keys("acme").await, keys("beta").await);
        assert!(before.0.contains("bimatcuaa") && before.1.contains("bimatcuab"), "{before:?}");
        kit::down_to(&app, "m0019_sort_and_search").await;
        kit::up(&app).await;
        assert_eq!((keys("acme").await, keys("beta").await), before);
    })
    .await
    .unwrap();
}

/// Lùi về trước m0027 rồi nâng lại: khoá của tìm kiếm chung như lúc ghi, ở mọi hàng (cả hàng trong thùng rác), danh mục, thương hiệu; hai khách
/// trong cùng một database cùng giữ một ID thì mỗi bên theo tên của mình. Nhiều dòng hơn một lượt của bước dữ liệu.
#[tokio::test]
async fn m0027_dung_lai_dung_nhu_luc_ghi() {
    TestDatabase::run(async |test| {
        let app = two(test).await;
        // Hàng nhiều cỡ, hai ngôn ngữ, có mã vạch; và một hàng trong thùng rác.
        crate::tests::ok(&app, "POST", "/products", Some(crate::tests::pan())).await;
        let trashed = crate::tests::simple("Trong thùng rác", "RAC-1");
        let trashed = crate::tests::ok(&app, "POST", "/products", Some(trashed)).await;
        crate::tests::ok(&app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;
        let mut shared: Vec<(String, String)> = Vec::new();
        for (who, slug) in BOTH {
            for number in 0..5 {
                let name = format!("{slug} {number}");
                let brand = json!({"name": name});
                let brand = id(&ok_as(&app, who, "POST", "/brands", Some(brand)).await);
                let shelf = json!({"translations": [{"locale": "vi", "name": name}]});
                let shelf = id(&ok_as(&app, who, "POST", "/categories", Some(shelf)).await);
                let mut body =
                    crate::tests::simple(&format!("Hàng {name}"), &name.replace(' ', "-"));
                body["brand_id"] = json!(brand);
                body["category_ids"] = json!([shelf]);
                crate::tests::on_sale(&app, who, body).await;
                settle(&app).await;
                match shared.get(number) {
                    Some((first_brand, first_shelf)) => {
                        same_id(&app, slug, &BRAND, &brand, first_brand).await;
                        same_id(&app, slug, &CATEGORY, &shelf, first_shelf).await;
                    }
                    None => shared.push((brand, shelf)),
                }
            }
        }
        let mut read = Vec::new();
        for (_, slug) in BOTH {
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
        kit::down_to(&app, "m0027_find").await;
        kit::up(&app).await;
        assert_eq!(keys().await, before);
    })
    .await
    .unwrap();
}

/// Lệnh ở nút gốc mà bản trước để `whole` là sai (nó nhận ra lệnh của cả khách lúc đọc): nâng qua m0030 thì vẫn ẩn ở mọi website. Lệnh của một chi
/// nhánh giữ nguyên. Lùi thì hai cột cũ có lại giá trị: lệnh nào cũng là lệnh gốc của chính nó, thứ bị ẩn ở nút của nó.
#[tokio::test]
async fn m0030_lenh_o_nut_goc_van_an_moi_noi() {
    use crate::restrictions::tests::{complaint, restrict};
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        tree.websites(&app, "ada").await;
        let mut orders = Vec::new();
        for (name, unit) in [("Khap noi", tree.root), ("Rieng A", tree.a)] {
            let shelf = category_at(&app, "ada", name, tree.root.as_uuid(), None).await;
            let body = super::at(complaint(), unit);
            let done = restrict(&app, &format!("/categories/{shelf}"), body).await;
            orders.push(id(&done["restriction"]));
        }
        let made = crate::tests::simple("Cua A", "CA");
        let made = crate::tests::on_sale(&app, "ada", super::at(made, tree.a)).await;
        restrict(&app, &format!("/products/{}", id(&made)), super::at(complaint(), tree.a1)).await;
        settle(&app).await;
        let seen = async || {
            let mut all = Vec::new();
            for slug in ["khap-noi", "rieng-a"] {
                for site in ["", "&site=a", "&site=b"] {
                    let uri = format!("/categories/{slug}?locale=vi{site}");
                    all.push(page(&app, "acme", &uri).await.0);
                }
            }
            all
        };
        let expected = [451, 451, 451, 200, 451, 200];
        assert_eq!(seen().await, expected);

        kit::down_to(&app, "m0030_drop_restriction_copies").await;
        let tenant = app.tenant("acme").await.unwrap();
        let homes = [(tree.root, 2), (tree.a, 1)];
        for (unit, count) in homes {
            let unit = kit::uuid(unit.as_uuid(), sqlite(&app));
            let sql = format!(
                "SELECT name FROM catalog_restriction WHERE tenant_id = :tenant AND origin_id = id AND target_org_id = {unit}"
            );
            assert_eq!(kit::text(&tenant, &sql).await.len(), count);
        }
        let first = kit::uuid(orders[0].parse().unwrap(), sqlite(&app));
        let old = format!(
            "UPDATE catalog_restriction SET whole = FALSE WHERE id = {first} AND tenant_id = :tenant"
        );
        assert_eq!(kit::run(&tenant, &old).await, 1);
        kit::up(&app).await;
        assert_eq!(seen().await, expected);
    })
    .await
    .unwrap();
}
