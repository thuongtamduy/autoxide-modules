//! Đầu vào lạ, dài, giả ở mọi đường: không đăng nhập và quản trị. Không câu nào được trả 5xx.

use super::*;
use crate::price_plans::tests::at;
use crate::tests::{ok, send};
use autoxide_testkit::http::Method;

const EVIL: [&str; 20] = [
    "%00",
    "a%00b",
    "%ff",
    "%ED%A0%80",
    "'",
    "%25",
    "_",
    "%5C",
    "%F0%9F%98%80",
    "%E2%80%AE",
    "-9223372036854775808",
    "9223372036854775807",
    "99999999999999999999",
    "",
    "%20",
    "%22",
    "%0A",
    "null",
    "vi",
    "00000000-0000-0000-0000-000000000000",
];

/// Gọi thô, không kiểm hợp đồng OpenAPI: câu trả lời 4xx của lớp đọc tham số cũng được.
async fn status(app: &TestApp, uri: &str) -> (u16, String) {
    match app
        .get(&format!("/api/v1/catalog/public{uri}"))
        .header("autoxide-tenant", "acme")
        .unchecked()
        .send()
        .await
    {
        Ok(answer) => (answer.status_code().as_u16(), answer.text().chars().take(300).collect()),
        Err(error) => (0, error.to_string()),
    }
}

#[tokio::test]
async fn cong_khai_khong_bao_gio_5xx() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let (app, tree) = acme(test).await;
        roundtrip::fill(&app, &tree).await;
        let slots: Vec<(&str, &str)> = vec![
            ("/products?locale=", ""),
            ("/products?locale=vi&site=", ""),
            ("/products?locale=vi&q=", ""),
            ("/products?locale=vi&attributes=", ""),
            ("/products?locale=vi&attributes=mau:", ""),
            ("/products?locale=vi&attributes=", ":do"),
            ("/products?locale=vi&attributes=nang:", "..5"),
            ("/products?locale=vi&attributes=nang:1..", ""),
            ("/products?locale=vi&category=", ""),
            ("/products?locale=vi&brand=", ""),
            ("/products?locale=vi&price_min=", ""),
            ("/products?locale=vi&price_max=", ""),
            ("/products?locale=vi&sort=", ""),
            ("/products?locale=vi&order=", ""),
            ("/products?locale=vi&limit=", ""),
            ("/products?locale=vi&count=", ""),
            ("/products?locale=vi&cursor=", ""),
            ("/products?locale=vi&sort=price&cursor=", ""),
            ("/products?locale=vi&q=chao&cursor=", ""),
            ("/products?locale=vi&cursor=newest.desc.", ".00000000000000000000000000000001"),
            (
                "/products?locale=vi&sort=price&cursor=price.asc.",
                ".00000000000000000000000000000001",
            ),
            ("/products/", "?locale=vi"),
            ("/products/chao?locale=", ""),
            ("/products/", "/related?locale=vi"),
            ("/categories/", "?locale=vi"),
            ("/categories?locale=vi&parent=", ""),
            ("/categories?locale=vi&cursor=", ""),
            ("/categories?locale=vi&limit=", ""),
            ("/brands/", "?locale=vi"),
            ("/collections?locale=vi&cursor=", ""),
            ("/collections/", "?locale=vi"),
            ("/collections/", "/products?locale=vi"),
            ("/collections/tay-a/products?locale=vi&site=a&cursor=", ""),
            (
                "/collections/luat-a/products?locale=vi&site=a&cursor=newest.desc.",
                ".00000000000000000000000000000001",
            ),
            ("/collections/tay-a/products?locale=vi&site=a&sort=", ""),
            ("/product-filters?locale=vi&attributes=mau:", ""),
            ("/product-filters?locale=vi&q=", ""),
            ("/product-filters?locale=vi&price_min=", ""),
            ("/product-suggestions?locale=vi&q=", ""),
            ("/resolve?path=", ""),
            ("/resolve?path=/san-pham/", ""),
            ("/resolve?path=/bo-suu-tap/", ""),
            ("/resolve?path=/", "/chao"),
            ("/resolve?path=/san-pham/chao&locale=", ""),
            ("/resolve?path=/san-pham/chao&site=", ""),
            ("/sitemap.xml?locale=", ""),
            ("/sitemap.xml?kind=", ""),
            ("/sitemap.xml?after=", ""),
            ("/sitemap.xml?to=", ""),
            ("/sitemap.xml?site=", ""),
        ];
        let mut values: Vec<String> = EVIL.iter().map(|one| (*one).to_owned()).collect();
        values.push("x".repeat(3_000));
        values.push("%E1%BA%A3".repeat(700));
        values.push(vec!["do"; 900].join(","));
        values.push("a%20b%20".repeat(24));
        values.push(vec!["a:b"; 900].join(";"));
        // Lúc nằm trong khoảng của ứng dụng mà ngoài khoảng của PostgreSQL (trước năm 4713 trước công nguyên).
        for year in [
            "-377705023201000000",
            "-211000000000000000",
            "253402207200999999",
            "253402300799999999",
        ] {
            values.push(year.to_owned());
        }
        let mut bad = BTreeMap::new();
        for (before, after) in &slots {
            for value in &values {
                let uri = format!("{before}{value}{after}");
                let (code, text) = status(&app, &uri).await;
                if code == 0 || code >= 500 {
                    let short: String = uri.chars().take(120).collect();
                    bad.entry(format!("{code} {text}")).or_insert_with(Vec::new).push(short);
                }
            }
        }
        // Tham số lặp, header lạ.
        for uri in [
            "/products?locale=vi&locale=en",
            "/products?locale=vi&q=a&q=b",
            "/products?locale=vi&limit=1&limit=2",
            "/products?locale=vi&attributes=mau:do&attributes=mau:do",
        ] {
            let (code, text) = status(&app, uri).await;
            if code == 0 || code >= 500 {
                bad.entry(format!("{code} {text}")).or_default().push(uri.to_owned());
            }
        }
        for language in [
            "x".repeat(6_000),
            "vi;q=abc".to_owned(),
            "*;q=1.0000000000000000001, vi".repeat(200),
            ",,,,".to_owned(),
        ] {
            let uri = "/api/v1/catalog/public/products?locale=vi";
            let answer = app
                .get(uri)
                .header("autoxide-tenant", "acme")
                .header("accept-language", &language)
                .unchecked()
                .send()
                .await;
            let code = answer.map(|one| one.status_code().as_u16()).unwrap_or(0);
            if code >= 500 {
                bad.entry(format!("{code} accept-language"))
                    .or_default()
                    .push(language.chars().take(30).collect());
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    })
    .await
    .unwrap();
}

/// Mọi lá của `body`: đường đi.
fn leaves(body: &Value, at: &str, found: &mut Vec<String>) {
    match body {
        Value::Object(all) => {
            for (key, value) in all {
                leaves(
                    value,
                    &format!("{at}/{}", key.replace('~', "~0").replace('/', "~1")),
                    found,
                );
            }
        }
        Value::Array(all) => {
            found.push(at.to_owned());
            for (index, value) in all.iter().enumerate() {
                leaves(value, &format!("{at}/{index}"), found);
            }
        }
        _ => found.push(at.to_owned()),
    }
}

fn nested(depth: usize) -> Value {
    (0..depth).fold(json!("x"), |inside, _| json!([inside]))
}

#[tokio::test]
async fn quan_tri_khong_bao_gio_5xx() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let (app, tree) = acme(test).await;
        let full = roundtrip::fill(&app, &tree).await;
        let uri = format!("/products/{}", id(&full.pan));
        let variant = id(&full.pan["variants"][0]);
        let set = ok(&app, "GET", "/collections", None).await;
        let set = id(&set[0]);
        let paper = ok(&app, "GET", "/documents", None).await;
        let paper = id(&paper[0]);
        let color = ok(&app, "GET", "/attributes", None).await;
        let color = id(color.as_array().unwrap().iter().find(|one| one["code"] == "mau").unwrap());
        let some = Uuid::now_v7().to_string();
        let calls: Vec<(&str, String, Value)> = vec![
            ("POST", "/products".into(), crate::tests::pan()),
            ("PATCH", uri.clone(), json!({"translations": [{"locale": "vi", "name": "Chảo", "slug": "chao", "summary": "s", "description": "d", "unit": "cái"}], "brand_id": null, "category_ids": [full.own], "tax_category": "vat.standard"})),
            ("PATCH", format!("{uri}/variants/{variant}"), json!({"sku": "CG24", "barcode": "4006381333931", "active": true, "weight_grams": 1, "net_content": {"value": 2, "unit": "kg"}})),
            ("PUT", format!("{uri}/variants/{variant}/price"), json!({"amount_minor": 5, "currency": "VND", "tax_included": true})),
            ("PATCH", format!("{uri}/attributes"), json!({"values": {"mau": "do", "nang": 3}})),
            ("PUT", format!("{uri}/images"), json!({"file_ids": [some]})),
            ("PUT", format!("{uri}/seo/vi"), json!({"meta_title": "a", "meta_description": "b", "canonical_url": "https://example.com/a", "noindex": false})),
            ("PUT", format!("{uri}/warranty"), json!({"term": {"value": 1, "unit": "year"}, "translations": [{"locale": "vi", "text": "abc"}]})),
            ("PUT", format!("{uri}/related"), json!({"similar": [full.common["id"]], "goes_with": []})),
            ("POST", format!("{uri}/restrictions"), json!({"source": "authority", "reason": "other", "basis": "x", "authority": "Sở", "channel": "email", "reference": "1", "note": "n"})),
            ("PUT", format!("/products/{}/variants/{}/components", id(&full.mixed), id(&full.mixed["variants"][0])), json!({"components": [{"variant_id": variant, "quantity": 2}]})),
            ("POST", "/categories".into(), json!({"translations": [{"locale": "vi", "name": "Mới", "slug": "moi", "description": "x"}], "sort_order": 1, "visible": true})),
            ("PATCH", format!("/categories/{}", full.own), json!({"translations": [{"locale": "vi", "name": "Của A"}], "sort_order": 3})),
            ("PUT", format!("/categories/{}/rule-groups", full.shared), json!({"groups": ["label-other"]})),
            ("POST", "/brands".into(), json!({"name": "Mới", "slug": "moi"})),
            ("POST", "/attributes".into(), json!({"kind": "choice", "code": "vai", "names": {"vi": "Vải"}, "choices": [{"code": "lua", "names": {"vi": "Lụa"}}], "sort_order": 1})),
            ("PATCH", format!("/attributes/{color}"), json!({"names": {"vi": "Màu"}, "sort_order": 1})),
            ("POST", "/collections".into(), json!({"translations": [{"locale": "vi", "name": "Bộ", "description": "x", "meta_title": "a"}], "rules": {"category_ids": [full.shared], "attributes": "mau:do", "new_days": 3, "price_to_minor": 9}, "sort_order": 1})),
            ("PATCH", format!("/collections/{set}"), json!({"translations": [{"locale": "vi", "name": "Bộ"}], "sort_order": 1})),
            ("PUT", format!("/collections/{set}/products"), json!({"product_ids": [full.common["id"]]})),
            ("POST", "/documents".into(), json!({"kind": "giay", "number": "1", "issuer": "x", "holder": "y", "note": "n", "product_ids": [full.pan["id"]], "expires_on": "2035-01-01"})),
            ("PATCH", format!("/documents/{paper}"), json!({"number": "1", "note": "n"})),
            ("POST", "/rules".into(), json!({"kind": "min_age", "years": 16, "reason": "x", "effective_from": "2030-01-01"})),
            ("POST", "/rules".into(), json!({"kind": "statement", "statement": {"vi": "x"}, "reason": "x"})),
            ("POST", "/rules/attributes".into(), json!({"groups": ["label-other"]})),
            ("POST", "/price-lists".into(), json!({"name": "Mới"})),
            ("POST", "/price-changes".into(), json!({"items": [{"variant_id": variant, "amount_minor": 5}], "currency": "VND", "starts_at": "2030-02-01T00:00:00Z", "ends_at": "2030-02-02T00:00:00Z"})),
            ("POST", "/price-changes".into(), json!({"items": [{"variant_id": variant, "change_minor": 5, "expected_minor": 1}]})),
            ("POST", "/price-plans/stop".into(), json!({"ids": [some]})),
            ("POST", "/synonyms".into(), json!({"terms": ["a1", "b1"]})),
            ("POST", "/addresses/check".into(), json!({"product_prefix": "/a"})),
            ("POST", "/exports".into(), json!({"kind": "products"})),
            ("PATCH", format!("/products/{}/variants/{}/download-terms", id(&full.book), id(&full.book["variants"][0])), json!({"max_downloads": 3, "valid_days": 30, "updates": "bought_version"})),
        ];
        let many: Vec<String> = (0..6_000).map(|_| Uuid::now_v7().to_string()).collect();
        let evil = [
            json!("a\u{0}b"),
            json!("\u{0}"),
            json!("x".repeat(70_000)),
            json!("\u{202e}\u{feff}"),
            json!(i64::MAX),
            json!(i64::MIN),
            json!(-1),
            json!(1e300),
            json!(null),
            json!(true),
            json!([]),
            json!({}),
            json!(many),
            json!({"a\u{0}": {"vi": "x"}}),
            nested(100),
            json!("9999-12-31"),
            json!("-9999-01-01T00:00:00Z"),
            json!("0001-01-01"),
        ];
        let mut bad: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (method, target, body) in &calls {
            let mut paths = Vec::new();
            leaves(body, "", &mut paths);
            for path in paths {
                for value in &evil {
                    let mut wrong = body.clone();
                    *wrong.pointer_mut(&path).unwrap() = value.clone();
                    let answer = app
                        .request(Method::from_name(method).unwrap(), &format!("/api/v1/catalog{target}"))
                        .token("ada")
                        .header("if-match", "*")
                        .unchecked()
                        .json(wrong)
                        .send()
                        .await;
                    let (code, text) = match answer {
                        Ok(answer) => (answer.status_code().as_u16(), answer.text().chars().take(200).collect::<String>()),
                        Err(error) => (0, error.to_string()),
                    };
                    if code == 0 || code >= 500 {
                        let shown: String = value.to_string().chars().take(40).collect();
                        bad.entry(format!("{code} {text}")).or_default().push(format!("{method} {target} {path} = {shown}"));
                    }
                }
            }
        }
        // Tham số lọc của các danh sách quản trị.
        for (list, names) in [
            ("/products", vec!["q", "status", "kind", "category_id", "brand_id", "cursor", "limit", "org_id", "sort", "code"]),
            ("/categories", vec!["q", "parent_id", "cursor", "limit"]),
            ("/brands", vec!["q", "cursor", "limit"]),
            ("/attributes", vec!["usable_in", "cursor"]),
            ("/collections", vec!["cursor", "usable_in"]),
            ("/documents", vec!["kind", "product_id", "expires_before", "cursor"]),
            ("/price-history", vec!["product_id", "variant_id", "cursor"]),
            ("/price-plans", vec!["product_id", "state", "cursor"]),
            ("/restrictions", vec!["product_id", "active", "cursor"]),
            ("/sale-issues", vec!["state", "cursor"]),
            ("/synonyms", vec!["cursor", "q"]),
            ("/trash/products", vec!["cursor"]),
            ("/bundles", vec!["product_id", "unavailable", "cursor"]),
            ("/unit-prices", vec!["variant_id", "variant_ids", "org_id", "price_list_id"]),
            ("/rules", vec!["category_id", "cursor"]),
            ("/exports", vec!["cursor"]),
        ] {
            for name in names {
                for value in EVIL.iter().map(|one| (*one).to_owned()).chain(["x".repeat(3_000)]) {
                    let uri = format!("{list}?{name}={value}");
                    let answer = app.get(&format!("/api/v1/catalog{uri}")).token("ada").unchecked().send().await;
                    let (code, text) = match answer {
                        Ok(answer) => (answer.status_code().as_u16(), answer.text().chars().take(200).collect::<String>()),
                        Err(error) => (0, error.to_string()),
                    };
                    if code == 0 || code >= 500 {
                        bad.entry(format!("{code} {text}")).or_default().push(uri.chars().take(80).collect());
                    }
                }
            }
        }
        let _ = send;
        assert!(bad.is_empty(), "{} loại lỗi: {bad:#?}", bad.len());
    })
    .await
    .unwrap();
}

/// Ngày mà lệnh ghi nhận thì phải đọc lại được: một dòng không đọc được làm hỏng cả danh sách, và (quy tắc) cả việc sửa mọi sản phẩm.
#[tokio::test]
async fn ngay_da_nhan_thi_doc_lai_duoc() {
    TestDatabase::run(async |test| {
        let (app, _) = acme(test).await;
        let made = crate::tests::on_sale(&app, "ada", crate::tests::simple("Hàng", "H")).await;
        let mut bad = Vec::new();
        for date in ["-9999-01-01", "-4800-01-01", "-0001-01-01", "0000-01-01", "0001-01-01", "9999-12-31", "9999-12-30"] {
            for (list, body) in [
                ("/documents", json!({"kind": "giay", "number": "1", "issuer": "x", "issued_on": date})),
                ("/documents", json!({"kind": "giay", "number": "1", "issuer": "x", "expires_on": date})),
                ("/rules", json!({"kind": "min_age", "years": 16, "reason": "x", "effective_from": date})),
                ("/rules", json!({"kind": "min_age", "years": 16, "reason": "x", "effective_from": "2020-01-01", "effective_to": date})),
            ] {
                let write = app.post(&format!("/api/v1/catalog{list}")).token("ada").unchecked().json(body.clone()).send().await.unwrap();
                let read = app.get(&format!("/api/v1/catalog{list}?limit=100")).token("ada").unchecked().send().await.unwrap();
                let edit = app
                    .patch(&format!("/api/v1/catalog/products/{}", id(&made)))
                    .token("ada")
                    .header("if-match", "*")
                    .unchecked()
                    .json(json!({"tax_category": format!("vat.x{}", bad.len())}))
                    .send()
                    .await
                    .unwrap();
                let shown = page(&app, "acme", "/products/hang?locale=vi").await.0;
                let codes = (write.status_code().as_u16(), read.status_code().as_u16(), edit.status_code().as_u16(), shown);
                if codes.0 >= 500 || codes.1 != 200 || codes.2 != 200 || codes.3 != 200 {
                    bad.push(format!("{list} {body}: ghi {}, danh sách {}, sửa sản phẩm {}, trang công khai {}", codes.0, codes.1, codes.2, codes.3));
                    // Xoá qua API có gỡ được không.
                    if let Some(row) = write.json()["data"]["id"].as_str() {
                        let gone = app.delete(&format!("/api/v1/catalog{list}/{row}")).token("ada").unchecked().send().await.unwrap();
                        bad.push(format!("   xoá qua API: {}", gone.status_code().as_u16()));
                    }
                    bad.push(format!("   danh sách công khai: {}", page(&app, "acme", "/products?locale=vi").await.0));
                    let tenant = app.tenant("acme").await.unwrap();
                    for table in ["catalog_rule", "catalog_document"] {
                        kit::run(&tenant, &format!("DELETE FROM {table} WHERE tenant_id = :tenant")).await;
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    })
    .await
    .unwrap();
}
