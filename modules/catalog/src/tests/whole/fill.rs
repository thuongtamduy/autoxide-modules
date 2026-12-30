//! Khách có MỌI thứ của module cùng lúc: dữ liệu cho các test khác của thư mục này.

use super::*;
use crate::price_plans::tests::{at, variant};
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
    pub common: Value,
    pub mixed: Value,
    pub book: Value,
}

pub(super) async fn put_setting(app: &TestApp, name: &str, value: &str) {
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
    Full { shared, own, pan: made, common, mixed, book }
}
