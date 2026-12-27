//! Khách có MỌI thứ cùng lúc, tách rồi gộp nhiều lần: dữ liệu, trang công khai, dữ liệu dẫn xuất phải như trước.

use super::*;
use crate::price_plans::tests::{at, variant};
use crate::price_spans::tests::every_write::exact;
use crate::restrictions::tests::{complaint, restrict};
use crate::tests::images::{PNG, set_public, upload};
use crate::tests::{ok, on_sale, pan, simple};
use autoxide_kernel::tenancy::OrgId;

/// Ghi `body` với nút `org`.
fn with(mut body: Value, more: Value) -> Value {
    for (key, value) in more.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

fn unit(org: OrgId) -> Value {
    json!(org.as_uuid())
}

pub(super) struct Full {
    pub shared: String,
    pub own: String,
    pub pan: Value,
    pub cup: Value,
    pub common: Value,
    pub mixed: Value,
    pub paired: Value,
    pub book: Value,
}

async fn put_setting(app: &TestApp, name: &str, value: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let put = app.put(&uri).token("ada").json(json!({"value": value})).send().await.unwrap();
    assert!(put.status_code().is_success(), "{name}: {}", put.text());
}

async fn picture(app: &TestApp) -> String {
    let file = upload(app, "ada", "image/png", PNG).await;
    set_public(app, &file, true).await;
    file
}

/// Dựng mọi thứ. Đồng hồ ở `at(8, 0)`.
pub(super) async fn fill(app: &TestApp, tree: &Tree) -> Full {
    let sites = json!({"a": {"org_id": unit(tree.a)}, "a1": {"org_id": unit(tree.a1)}, "b": {"org_id": unit(tree.b)}});
    put_setting(app, "content.sites", &sites.to_string()).await;
    put_setting(app, "content.site_url", "https://example.com").await;
    put_setting(app, "catalog.sites", &json!({"a": {"product_prefix": "/p"}}).to_string()).await;
    settle(app).await;
    put_setting(app, "catalog.sites", &json!({"a": {"product_prefix": "/q"}}).to_string()).await;
    let shared = category_at(app, "ada", "Chung", tree.root.as_uuid(), None).await;
    let own = category_at(app, "ada", "Của A", tree.a.as_uuid(), Some(&shared)).await;
    let pic = picture(app).await;
    ok(app, "PUT", &format!("/categories/{shared}/image"), Some(json!({"file_id": pic}))).await;
    ok(
        app,
        "PUT",
        &format!("/categories/{shared}/rule-groups"),
        Some(json!({"groups": ["label-other"]})),
    )
    .await;
    let age = json!({"kind": "min_age", "years": 16, "reason": "x", "category_id": shared});
    ok(app, "POST", "/rules", Some(age)).await;
    ok(
        app,
        "POST",
        "/rules",
        Some(
            json!({"kind": "max_per_order", "quantity": 9, "reason": "y", "org_id": unit(tree.a)}),
        ),
    )
    .await;
    let brand =
        ok(app, "POST", "/brands", Some(json!({"name": "Hãng", "org_id": unit(tree.root)}))).await;
    let logo = picture(app).await;
    ok(app, "PUT", &format!("/brands/{}/logo", id(&brand)), Some(json!({"file_id": logo}))).await;
    let color = json!({"names": {"vi": "Màu"}, "kind": "choice", "filterable": true, "visible": true,
        "choices": [{"names": {"vi": "Đỏ"}}, {"names": {"vi": "Xanh"}}]});
    ok(app, "POST", "/attributes", Some(color)).await;
    let heavy = json!({"names": {"vi": "Nặng"}, "code": "nang", "kind": "number", "filterable": true, "visible": true, "org_id": unit(tree.a)});
    ok(app, "POST", "/attributes", Some(heavy)).await;
    let size = json!({"names": {"vi": "Cỡ"}, "code": "size", "kind": "choice", "filterable": true, "visible": true,
        "choices": [{"code": "24", "names": {"vi": "24"}}, {"code": "26", "names": {"vi": "26"}}]});
    ok(app, "POST", "/attributes", Some(size)).await;
    ok(app, "POST", "/synonyms", Some(json!({"terms": ["chảo", "pan"]}))).await;

    let body = with(
        pan(),
        json!({"org_id": unit(tree.a), "category_ids": [own, shared], "brand_id": brand["id"]}),
    );
    let mut body = body;
    body["variants"][0]["net_content"] = json!({"value": 2, "unit": "kg"});
    body["variants"][0]["track_lots"] = json!(true);
    let made = on_sale(app, "ada", body).await;
    let uri = format!("/products/{}", id(&made));
    let (first, second) = (picture(app).await, picture(app).await);
    ok(app, "PUT", &format!("{uri}/images"), Some(json!({"file_ids": [first, second]}))).await;
    ok(app, "PUT", &format!("{uri}/images/{first}/alts"), Some(json!({"alts": {"vi": "Trên"}})))
        .await;
    ok(app, "PUT", &format!("{uri}/seo/vi"), Some(json!({"meta_title": "Tốt"}))).await;
    ok(app, "PUT", &format!("{uri}/warranty"), Some(json!({"term": {"value": 1, "unit": "year"}})))
        .await;
    ok(
        app,
        "PATCH",
        &format!("{uri}/attributes"),
        Some(json!({"values": {"mau": "do", "nang": 3}})),
    )
    .await;
    let red = format!("{uri}/variants/{}/attributes", id(&made["variants"][1]));
    ok(app, "PATCH", &red, Some(json!({"values": {"mau": "xanh"}}))).await;
    ok(
        app,
        "PATCH",
        &uri,
        Some(json!({"translations": [{"locale": "vi", "name": "Chảo", "slug": "chao"}]})),
    )
    .await;

    let common =
        on_sale(app, "ada", with(simple("Hàng chung", "CHUNG"), json!({"category_ids": [shared]})))
            .await;
    let cup = on_sale(
        app,
        "ada",
        with(simple("Cốc A1", "COC"), json!({"org_id": unit(tree.a1), "category_ids": [own]})),
    )
    .await;
    on_sale(
        app,
        "ada",
        with(
            simple("Hàng B", "HB"),
            json!({"org_id": unit(tree.b), "category_ids": [shared], "brand_id": brand["id"]}),
        ),
    )
    .await;
    let trashed = ok(
        app,
        "POST",
        "/products",
        Some(with(simple("Rác", "RAC"), json!({"org_id": unit(tree.a)}))),
    )
    .await;
    ok(app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;

    // Giá: hẹn giờ, lâu dài, của cửa hàng, của bảng giá ở A và ở gốc, giá của A cho hàng chung.
    let price = async |product: &Value, amount: i64, more: Value| {
        let body = json!({"items": [{"variant_id": variant(product), "amount_minor": amount}]});
        ok(app, "POST", "/price-changes", Some(with(body, more))).await
    };
    let list_a =
        ok(app, "POST", "/price-lists", Some(json!({"name": "Sỉ A", "org_id": unit(tree.a)})))
            .await;
    let list_root =
        ok(app, "POST", "/price-lists", Some(json!({"name": "Sỉ gốc", "org_id": unit(tree.root)})))
            .await;
    price(&made, 400_000, json!({"price_list_id": list_a["id"]})).await;
    price(&made, 390_000, json!({"price_list_id": list_root["id"]})).await;
    price(&made, 300_000, json!({"starts_at": at(10, 0), "ends_at": at(11, 0)})).await;
    price(&made, 550_000, json!({"starts_at": at(14, 0)})).await;
    price(&made, 500_000, json!({"org_id": unit(tree.a1)})).await;
    price(&common, 95_000, json!({"org_id": unit(tree.a)})).await;
    price(
        &common,
        80_000,
        json!({"org_id": unit(tree.a1), "starts_at": at(9, 0), "ends_at": at(20, 0)}),
    )
    .await;

    // Combo: `paired` chỉ có món của A, `mixed` có món ở nút trên.
    let bundle = async |name: &str, parts: &[&Value]| {
        let body = with(
            simple(name, &name.replace(' ', "-")),
            json!({"kind": "bundle", "org_id": unit(tree.a)}),
        );
        let made = ok(app, "POST", "/products", Some(body)).await;
        let slot =
            format!("/products/{}/variants/{}/components", id(&made), id(&made["variants"][0]));
        let parts: Vec<Value> = parts
            .iter()
            .map(|one| json!({"variant_id": one["variants"][0]["id"], "quantity": 2}))
            .collect();
        ok(app, "PUT", &slot, Some(json!({"components": parts}))).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await
    };
    let kettle =
        on_sale(app, "ada", with(simple("Ấm", "AM"), json!({"org_id": unit(tree.a)}))).await;
    let paired = bundle("Bo rieng", &[&made, &kettle]).await;
    let mixed = bundle("Bo lai", &[&made, &common]).await;
    // Kho của A và của gốc: còn, hết.
    let tenant = app.tenant("acme").await.unwrap();
    for (org, event, product) in
        [(tree.a, "inventory.stock_back", &made), (tree.root, "inventory.stock_out", &common)]
    {
        let house = Uuid::now_v7();
        let place =
            json!({"id": house, "org_id": unit(org), "active": true, "serves": "units_below"});
        let place = json!({"before": null, "after": place});
        crate::stock::hear(&tenant, "inventory.warehouse_changed", place).await;
        let told = json!({"org_id": unit(org), "warehouse_id": house, "variant_id": variant(product), "sequence": 1});
        crate::stock::hear(&tenant, event, told).await;
    }
    let related = json!({"similar": [common["id"], kettle["id"]], "goes_with": [paired["id"]]});
    ok(app, "PUT", &format!("{uri}/related"), Some(related)).await;

    for (name, org) in [("Tay A", tree.a), ("Tay gốc", tree.root)] {
        let ids = if org == tree.a {
            json!([common["id"], made["id"], kettle["id"]])
        } else {
            json!([common["id"]])
        };
        let set = json!({"org_id": unit(org), "translations": [{"locale": "vi", "name": name}], "product_ids": ids});
        ok(app, "POST", "/collections", Some(set)).await;
    }
    let rules =
        json!({"category_ids": [shared], "price_to_minor": 700_000, "attributes": "mau:do"});
    let set = json!({"org_id": unit(tree.a), "translations": [{"locale": "vi", "name": "Luật A"}], "rules": rules});
    ok(app, "POST", "/collections", Some(set)).await;

    for (org, number, products) in [
        (tree.a, "GA", json!([made["id"], cup["id"]])),
        (tree.root, "GG", json!([made["id"], common["id"]])),
    ] {
        let file = upload(app, "ada", "image/png", PNG).await;
        let paper = json!({"kind": "giay", "number": number, "issuer": "Sở", "holder": "Ai đó", "org_id": unit(org), "product_ids": products, "file_id": file});
        ok(app, "POST", "/documents", Some(paper)).await;
    }

    // Tên người đứng tên giấy tờ trong bản đã đăng (luật đang tắt nên không tự có).
    let tenant = app.tenant("acme").await.unwrap();
    let sql = format!(
        "INSERT INTO catalog_document_holder (id, tenant_id, org_id, document_id, name) \
         SELECT {}, :tenant, d.org_id, d.id, 'Ai đó' FROM catalog_document d WHERE d.tenant_id = :tenant AND d.number = 'GA'",
        kit::uuid(Uuid::now_v7(), sqlite(app))
    );
    assert_eq!(kit::run(&tenant, &sql).await, 1);

    let book = ok(
        app,
        "POST",
        "/products",
        Some(with(simple("Sách", "SACH"), json!({"kind": "digital", "org_id": unit(tree.a)}))),
    )
    .await;
    let slot =
        format!("/products/{}/variants/{}/digital-files", id(&book), id(&book["variants"][0]));
    let mut item = Value::Null;
    for bytes in [&b"%PDF-1.4 mot"[..], b"%PDF-1.4 hai"] {
        let file = upload(app, "ada", "application/pdf", bytes).await;
        ok(app, "POST", &slot, Some(json!({"file_id": file, "item_id": item}))).await;
        let rows = ok(app, "GET", &slot, None).await;
        item = rows[0]["item_id"].clone();
    }
    let book = ok(app, "POST", &format!("/products/{}/put-on-sale", id(&book)), None).await;

    // Lệnh ẩn: hàng của A ở mọi nơi; hàng chung chỉ ở A1; danh mục chung ở mọi nơi rồi gỡ; danh mục khác còn ẩn; của riêng A.
    let banned =
        on_sale(app, "ada", with(simple("Cấm", "CAM"), json!({"org_id": unit(tree.a)}))).await;
    restrict(app, &format!("/products/{}", id(&banned)), complaint()).await;
    restrict(
        app,
        &format!("/products/{}", id(&common)),
        with(complaint(), json!({"org_id": unit(tree.a1)})),
    )
    .await;
    let kin = category_at(app, "ada", "Kín", tree.root.as_uuid(), None).await;
    on_sale(
        app,
        "ada",
        with(simple("Trong kín", "TK"), json!({"org_id": unit(tree.a), "category_ids": [kin]})),
    )
    .await;
    restrict(app, &format!("/categories/{kin}"), complaint()).await;
    let half = category_at(app, "ada", "Nửa", tree.root.as_uuid(), None).await;
    on_sale(
        app,
        "ada",
        with(simple("Trong nửa", "TN"), json!({"org_id": unit(tree.a), "category_ids": [half]})),
    )
    .await;
    for org in [tree.a, tree.b, tree.a1] {
        restrict(
            app,
            &format!("/categories/{half}"),
            with(complaint(), json!({"org_id": unit(org)})),
        )
        .await;
    }
    settle(app).await;
    let made = ok(app, "GET", &uri, None).await;
    Full { shared, own, pan: made, cup, common, mixed, paired, book }
}

/// Mọi trang công khai đáng xem ở khách `tenant`, website `site`.
pub(super) async fn pages(
    app: &TestApp,
    tenant: &str,
    site: &str,
) -> BTreeMap<String, (u16, Value)> {
    let mut all = BTreeMap::new();
    let site = if site.is_empty() { String::new() } else { format!("&site={site}") };
    let uris = [
        "/products?locale=vi&limit=100",
        "/products?locale=vi&limit=100&sort=price",
        "/products?locale=vi&limit=100&q=pan",
        "/products?locale=vi&limit=100&attributes=mau:do",
        "/products?locale=vi&limit=100&attributes=mau:xanh;nang:2..5",
        "/products?locale=vi&limit=100&attributes=size:24",
        "/products?locale=vi&limit=100&price_max=400000&sort=price",
        "/product-filters?locale=vi",
        "/product-suggestions?locale=vi&q=ch",
        "/products/chao?locale=vi",
        "/products/cast-iron-pan?locale=en",
        "/products/chao/related?locale=vi",
        "/products/hang-chung?locale=vi",
        "/products/coc-a1?locale=vi",
        "/products/bo-lai?locale=vi",
        "/products/bo-rieng?locale=vi",
        "/products/sach?locale=vi",
        "/products/cam?locale=vi",
        "/products/hang-b?locale=vi",
        "/categories?locale=vi",
        "/categories/chung?locale=vi",
        "/categories/cua-a?locale=vi",
        "/categories/kin?locale=vi",
        "/categories/nua?locale=vi",
        "/brands/hang?locale=vi",
        "/collections?locale=vi",
        "/collections/tay-a?locale=vi",
        "/collections/tay-a/products?locale=vi",
        "/collections/tay-a/products?locale=vi&sort=price",
        "/collections/luat-a/products?locale=vi",
        "/collections/tay-goc/products?locale=vi",
        "/resolve?path=/san-pham/chao-gang",
        "/resolve?path=/san-pham/chao",
        "/resolve?path=/p/chao",
        "/resolve?path=/q/chao",
        "/sitemap.xml?locale=vi",
    ];
    for uri in uris {
        all.insert(uri.to_owned(), page(app, tenant, &format!("{uri}{site}")).await);
    }
    all
}

pub(super) fn changed(
    before: &BTreeMap<String, (u16, Value)>,
    after: &BTreeMap<String, (u16, Value)>,
) -> Vec<String> {
    let mut found = Vec::new();
    for (uri, old) in before {
        let new = &after[uri];
        if old != new {
            found
                .push(format!("{uri}\n   trước {} {}\n   sau   {} {}", old.0, old.1, new.0, new.1));
        }
    }
    found
}

/// Dữ liệu không được đổi sau tách rồi gộp. Bỏ: ID dòng dẫn xuất.
const DERIVED_IDS: [&str; 2] = ["catalog_price_span.id", "catalog_facet.id"];

/// File bán: người của cửa hàng mở được, không ai công khai được.
async fn files_stay_locked(
    app: &TestApp,
    who: &str,
    book: &Value,
    step: &str,
    problems: &mut Vec<String>,
) {
    let slot =
        format!("/products/{}/variants/{}/digital-files", id(book), id(&book["variants"][0]));
    let rows = ok_as(app, who, "GET", &slot, None).await;
    assert_eq!(rows.as_array().unwrap().len(), 2, "{step}: {rows}");
    for row in rows.as_array().unwrap() {
        let uri = format!("/api/v1/catalog{slot}/{}/content", id(row));
        let got = app.get(&uri).token(who).send().await.unwrap();
        if got.status_code().as_u16() != 200 || !got.body().starts_with(b"%PDF") {
            problems.push(format!("{step}: không mở được file bán: {}", got.text()));
        }
        let file = row["file_id"].as_str().unwrap();
        let open =
            app.put(&format!("/api/v1/files/{file}/public")).token(who).send().await.unwrap();
        if open.status_code().as_u16() != 409 {
            problems.push(format!(
                "{step}: file bán công khai được: {} {}",
                open.status_code().as_u16(),
                open.text()
            ));
        }
    }
}

#[tokio::test]
async fn tach_gop_nhieu_lan_khong_doi_gi() {
    TestDatabase::run(async |test| {
        test.clock().set(at(8, 0));
        let (app, tree) = acme(test).await;
        let above = nest(&app, &tree).await;
        let full = fill(&app, &tree).await;
        let acme = app.tenant("acme").await.unwrap();
        exact(&acme, "ban đầu").await;
        let data = dump(&acme, &DERIVED_IDS).await;
        for (table, rows) in &data {
            if !["catalog_sale_issue"].contains(&table.as_str()) {
                assert!(!rows.is_empty(), "bảng {table} chưa có dữ liệu: test chưa phủ");
            }
        }
        let mut before = Vec::new();
        for site in ["", "a", "a1", "b"] {
            before.push((site, pages(&app, "acme", site).await));
        }
        assert_eq!(page(&app, "acme", "/products/bo-lai?locale=vi").await.0, 200);
        let mut first: Option<Dump> = None;
        let mut problems = Vec::new();
        let rounds = [(0, tree.a1, tree.a), (1, tree.a, above), (2, above, tree.root)];
        for (round, branch, under) in rounds {
            let slug = format!("acme-a{round}");
            // Đồng hồ đứng yên thì khoá của phần job nối tiếp (theo giờ) trùng giữa các lượt: chỉ là chuyện của test.
            app.clock().advance(autoxide_kernel::time::Duration::from_secs(5));
            let north = app.split_tenant("acme", branch, &slug, "spare").await.unwrap();
            let who = format!("north{round}");
            app.users().set(&who, boss().in_tenant(north.id()));
            settle(&app).await;
            exact(&app.tenant("acme").await.unwrap(), "khách cũ").await;
            exact(&app.tenant(&slug).await.unwrap(), "khách mới").await;
            if round > 0 {
                // Website cả khách của khách mới như website A trước đó, trừ hàng ở nút trên.
                let now = pages(&app, &slug, "").await;
                for uri in [
                    "/products/chao?locale=vi",
                    "/products/cast-iron-pan?locale=en",
                    "/products/bo-rieng?locale=vi",
                    "/products/sach?locale=vi",
                    "/products/cam?locale=vi",
                    "/categories/chung?locale=vi",
                    "/categories/cua-a?locale=vi",
                    "/categories/kin?locale=vi",
                    "/brands/hang?locale=vi",
                    "/products?locale=vi&limit=100&q=pan",
                    "/products?locale=vi&limit=100&attributes=mau:do",
                    "/products?locale=vi&limit=100&attributes=mau:xanh;nang:2..5",
                ] {
                    let old = &before[1].1[uri];
                    let new = &now[uri];
                    let clean = |one: &(u16, Value)| {
                        // Địa chỉ ảnh, tiền tố đổi theo khách.
                        let text = one.1.to_string().replace("/q/", "/san-pham/");
                        let mut parts = text.split("/files/public/t");
                        let first = parts.next().unwrap().to_owned();
                        let rest: Vec<&str> =
                            parts.map(|part| part.split_once('.').unwrap().1).collect();
                        (one.0, format!("{first}{}", rest.join("")))
                    };
                    if clean(old) != clean(new) {
                        problems.push(format!(
                            "lượt {round}, khách mới {uri}\n   trước {} {}\n   sau   {} {}",
                            old.0, old.1, new.0, new.1
                        ));
                    }
                }
                assert_eq!(
                    page(&app, &slug, "/products/bo-lai?locale=vi").await.1["data"]["sale_status"],
                    "unavailable"
                );
                assert_eq!(page(&app, &slug, "/products/hang-chung?locale=vi").await.0, 404);
                assert_eq!(page(&app, &slug, "/products/hang-b?locale=vi").await.0, 404);
                assert_eq!(page(&app, "acme", "/products/chao?locale=vi").await.0, 404);
                assert_eq!(page(&app, "acme", "/products/hang-b?locale=vi").await.0, 200);
                files_stay_locked(&app, &who, &full.book, &slug, &mut problems).await;
            }
            app.clock().advance(autoxide_kernel::time::Duration::from_secs(5));
            app.merge_tenant(&slug, "acme", under).await.unwrap();
            settle(&app).await;
            files_stay_locked(&app, "ada", &full.book, "gộp lại", &mut problems).await;
            let acme = app.tenant("acme").await.unwrap();
            exact(&acme, "gộp lại").await;
            let now = dump(&acme, &DERIVED_IDS).await;
            // Combo mất món lúc ở riêng thì có thêm bản đã đăng; bản đang công khai phải lại như đầu.
            let kept =
                ok(&app, "GET", &format!("/products/{}/versions?limit=100", id(&full.mixed)), None)
                    .await;
            let last = format!("/products/{}/versions/{}", id(&full.mixed), id(&kept[0]));
            let last = ok(&app, "GET", &last, None).await;
            for part in last["content"]["variants"][0]["components"].as_array().unwrap() {
                if part["sku"].is_null() {
                    problems.push(format!(
                        "lượt {round}: bản đang công khai của combo thiếu món: {last}"
                    ));
                }
            }
            // Sổ lệnh ẩn: mỗi nhánh giữ bản riêng của lệnh cả khách (đã chốt), nên không so từng dòng; trang công khai bên dưới so thay.
            let skip = |line: &String| {
                // Danh mục chép sang có bản đã đăng của riêng khách mới; gộp về thì bản đó thôi công khai và ở lại làm lịch sử.
                let apart = line.starts_with("+ catalog_version")
                    && line.replace('\'', "").contains("target_kind=category")
                    && !line.contains("shown_to=NULL");
                apart
                    || line[2..].starts_with("catalog_restriction")
                    || (line[2..].starts_with("catalog_version") && line.contains("Bo lai"))
            };
            for line in differences(&data, &now).into_iter().filter(|line| !skip(line)) {
                problems.push(format!("lượt {round}, dữ liệu so với đầu: {line}"));
            }
            if let Some(first) = &first {
                for line in differences(first, &now).into_iter().filter(|line| !skip(line)) {
                    problems.push(format!("lượt {round}, dữ liệu so với lượt đầu: {line}"));
                }
            }
            first.get_or_insert(now);
            for (site, old) in &before {
                for line in changed(old, &pages(&app, "acme", site).await) {
                    problems.push(format!("lượt {round}, website `{site}`: {line}"));
                }
            }
        }
        for product in [&full.pan, &full.cup, &full.common, &full.mixed, &full.paired, &full.book] {
            ok(&app, "GET", &format!("/products/{}", id(product)), None).await;
        }
        let _ = (&full.shared, &full.own);
        let text: Vec<String> =
            problems.iter().map(|one| one.chars().take(1500).collect()).collect();
        assert!(problems.is_empty(), "{} khác biệt:\n{}", problems.len(), text.join("\n"));
    })
    .await
    .unwrap();
}
