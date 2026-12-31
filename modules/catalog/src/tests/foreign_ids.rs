//! Tool MCP so với REST, ID con của nhánh khác, và quyền `_own` trên mọi đường ghi.

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::{MemoryStorage, TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::digital::tests::book;
use crate::tests::images::upload;
use crate::tests::tools::{approved_call, call};
use crate::tests::{ALL, Tree, id, ok, ok_as, send, simple};

use self::lab::Storage;

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod lab {
    pub(super) use autoxide_kernel::unstable::storage::Storage;
}

const MARK: &str = "Kín của A";

/// `ada`: cả khách; `north`: mọi quyền ở A; `south`: mọi quyền ở B; `pen`: agent chỉ có quyền `_own` và đặt giá.
async fn world(test: &TestDatabase) -> (TestApp, Tree) {
    let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
    let mut all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
    all.push(("files.upload", Scope::Subtree));
    let mut ada = ALL.to_vec();
    ada.extend(["files.upload", "files.share", "files.share_permanent"]);
    let own = ["catalog.read", "catalog.write_own", "catalog.delete_own", "catalog.prices.write"];
    let pen = Principal::new(Uuid::from_u128(0x9e0), own.map(str::to_owned))
        .via_api_key(Uuid::from_u128(1))
        .with_actor_kind(ActorKind::Agent);
    let app = TestApp::builder(test)
        .user("ada", 0xada, &ada)
        .member("north", 1, tree.a, &all)
        .member("south", 2, tree.b, &all)
        .principal("pen", pen)
        .publish_users()
        .module(autoxide_files::module())
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tree = tree.plant(&app, None).await;
    (app, tree)
}

/// Mọi thứ của A, và một bộ tương tự của B.
struct Things {
    product: Value,
    book: Value,
    digital: String,
    category: String,
    brand: String,
    attribute: String,
    collection: String,
    document: String,
    list: String,
    plan: String,
    restriction: String,
}

async fn things(app: &TestApp, who: &str, tag: &str) -> Things {
    let post = async |uri: &str, body: Value| ok_as(app, who, "POST", uri, Some(body)).await;
    let named = json!([{"locale": "vi", "name": format!("{MARK} {tag}")}]);
    let category = id(&post("/categories", json!({"translations": named})).await);
    let brand = id(&post("/brands", json!({"name": format!("{MARK} {tag}")})).await);
    let code = format!("thuoc-{tag}");
    let attribute = id(&post(
        "/attributes",
        json!({"code": code, "kind": "text", "names": {"vi": format!("{MARK} {tag}")}}),
    )
    .await);
    let mut body = simple(&format!("{MARK} {tag}"), &format!("SKU-{tag}"));
    body["category_ids"] = json!([category]);
    let made = post("/products", body).await;
    let product = post(&format!("/products/{}/put-on-sale", id(&made)), json!(null)).await;
    let book = post("/products", book(&format!("Sách {MARK} {tag}"), &format!("BOOK-{tag}"))).await;
    let file = upload(app, who, "application/pdf", format!("%PDF-1.4 {tag}").as_bytes()).await;
    let slot =
        format!("/products/{}/variants/{}/digital-files", id(&book), id(&book["variants"][0]));
    post(&slot, json!({"file_id": file})).await;
    let digital = id(&ok_as(app, who, "GET", &slot, None).await[0]);
    let collection =
        id(&post("/collections", json!({"translations": named, "product_ids": [product["id"]]}))
            .await);
    let document = json!({"kind": "giay", "number": format!("{MARK} {tag}"), "issuer": "x", "product_ids": [product["id"]]});
    let document = id(&post("/documents", document).await);
    let list = id(&post("/price-lists", json!({"name": format!("{MARK} {tag}")})).await);
    let plan = json!({"price_list_id": list, "items": [{"variant_id": product["variants"][0]["id"], "amount_minor": 90_000}]});
    let plan =
        post("/price-changes", plan).await["changes"][0]["plan"]["id"].as_str().unwrap().to_owned();
    let restriction = post(
        &format!("/categories/{category}/restrictions"),
        crate::restrictions::tests::complaint(),
    )
    .await;
    let restriction = id(&restriction["restriction"]);
    Things {
        product,
        book,
        digital,
        category,
        brand,
        attribute,
        collection,
        document,
        list,
        plan,
        restriction,
    }
}

/// `south` gọi từng tool, và từng endpoint nhận ID con, với ID của A: không việc nào chạy, không chữ nào của A trong câu trả lời.
#[tokio::test]
async fn id_cua_nhanh_khac() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let a = things(&app, "north", "a").await;
        let b = things(&app, "south", "b").await;
        let (pa, pb) = (id(&a.product), id(&b.product));
        let (va, vb) = (id(&a.product["variants"][0]), id(&b.product["variants"][0]));
        let (ba, bb) = (id(&a.book), id(&b.book));
        let (bva, bvb) = (id(&a.book["variants"][0]), id(&b.book["variants"][0]));
        let v = "*";
        let tools = [
            ("get_product", json!({"id": pa})),
            ("update_product", json!({"id": pa, "version": v, "tax_category": "x"})),
            ("update_product", json!({"id": pb, "version": v, "category_ids": [a.category]})),
            ("update_product", json!({"id": pb, "version": v, "brand_id": a.brand})),
            ("add_variant", json!({"id": pa, "version": v})),
            ("set_price", json!({"id": pa, "version": v, "variant_id": va, "amount_minor": 1})),
            ("set_price", json!({"id": pb, "version": v, "variant_id": va, "amount_minor": 1})),
            ("put_on_sale", json!({"id": pa, "version": v})),
            ("stop_selling", json!({"id": pa, "version": v})),
            ("delete_product", json!({"id": pa, "version": v})),
            ("create_product", json!({"locale": "vi", "name": "x", "org_id": tree.a.as_uuid()})),
            ("create_product", json!({"locale": "vi", "name": "x", "category_ids": [a.category]})),
            ("get_category", json!({"id": a.category})),
            ("create_category", json!({"locale": "vi", "name": "x", "parent_id": a.category})),
            ("create_category", json!({"locale": "vi", "name": "x", "org_id": tree.a.as_uuid()})),
            ("create_brand", json!({"name": "x", "org_id": tree.a.as_uuid()})),
            ("list_attributes", json!({"usable_in": tree.a.as_uuid()})),
            ("get_attribute", json!({"id": a.attribute})),
            ("create_attribute", json!({"kind": "text", "locale": "vi", "name": "x", "org_id": tree.a.as_uuid()})),
            ("set_attributes", json!({"id": pa, "version": v, "values": {}})),
            ("set_attributes", json!({"id": pb, "version": v, "values": {"thuoc-a": {"vi": "x"}}})),
            ("set_bundle_components", json!({"id": pa, "version": v, "variant_id": va, "component_ids": []})),
            ("get_collection", json!({"id": a.collection})),
            ("update_collection", json!({"id": a.collection, "version": v, "visible": false})),
            ("update_collection", json!({"id": b.collection, "version": v, "product_ids": [pa]})),
            ("create_collection", json!({"locale": "vi", "name": "x", "product_ids": [pa]})),
            ("create_collection", json!({"locale": "vi", "name": "x", "category_ids": [a.category]})),
            ("list_digital_files", json!({"id": ba, "variant_id": bva})),
            ("stop_digital_file", json!({"id": ba, "version": v, "variant_id": bva, "digital_file_id": a.digital})),
            ("stop_digital_file", json!({"id": bb, "version": v, "variant_id": bvb, "digital_file_id": a.digital})),
            ("set_download_terms", json!({"id": ba, "version": v, "variant_id": bva, "valid_days": 3})),
            ("set_download_terms", json!({"id": bb, "version": v, "variant_id": bva, "valid_days": 3})),
            ("add_digital_file", json!({"id": bb, "version": v, "variant_id": bvb, "file_id": Uuid::now_v7(), "item_id": a.digital})),
            ("draft_product_document", json!({"kind": "giay", "number": "1", "issuer": "x", "product_ids": [pa]})),
            ("plan_price", json!({"variant_id": va, "amount_minor": 1})),
            ("plan_price", json!({"variant_id": va, "amount_minor": 1, "org_id": tree.b.as_uuid()})),
            ("plan_price", json!({"variant_id": vb, "amount_minor": 1, "org_id": tree.a.as_uuid()})),
            ("plan_price", json!({"variant_id": vb, "amount_minor": 1, "price_list_id": a.list})),
            ("stop_price_plan", json!({"id": a.plan})),
            ("get_unit_prices", json!({"product_id": pa, "org_id": tree.b.as_uuid()})),
            ("get_unit_prices", json!({"product_id": pb, "org_id": tree.a.as_uuid()})),
            ("check_product_sale", json!({"id": pa})),
            ("set_related_products", json!({"id": pb, "version": v, "similar": [pa]})),
            ("restrict_product", json!({"id": pa, "version": v, "source": "complaint", "reason": "intellectual_property", "basis": "x"})),
            ("restrict_category", json!({"id": a.category, "version": v, "source": "complaint", "reason": "intellectual_property", "basis": "x"})),
            ("lift_catalog_restriction", json!({"id": a.restriction, "version": b.product["version"], "lift_reason": "x"})),
            ("get_category_rules", json!({"category_id": a.category})),
            ("get_category_rules", json!({"category_id": b.category, "org_id": tree.a.as_uuid()})),
            ("prepare_rule_attributes", json!({"groups": [], "org_id": tree.a.as_uuid()})),
            ("set_product_seo", json!({"id": pa, "version": v, "locale": "vi", "meta_title": "x"})),
            ("set_category_seo", json!({"id": a.category, "version": v, "locale": "vi", "meta_title": "x"})),
            ("set_variant_measures", json!({"id": pb, "version": v, "variant_id": va, "net_value": 1, "net_unit": "g"})),
            ("set_warranty", json!({"id": pa, "version": v, "covered": false})),
            ("list_product_versions", json!({"id": pa})),
            ("get_product_at", json!({"id": pa, "at": "2030-01-01T00:00:00Z"})),
            ("get_product_at", json!({"id": pb, "at": "2030-01-01T00:00:00Z", "org_id": tree.a.as_uuid()})),
        ];
        let mut wrong = Vec::new();
        let marks = [format!("{MARK} a"), "SKU-a".to_owned(), "BOOK-a".to_owned(), "anh.png".to_owned()];
        let south = app.mcp("south").await.unwrap();
        for (name, args) in tools {
            let (error, answer) = approved_call(&app, "south", &south, name, args.clone()).await;
            let text = answer.to_string();
            // Lệnh gỡ ẩn đã được duyệt mà vẫn không thấy gì của A.
            if name == "lift_catalog_restriction" {
                assert!(text.contains("not_found"), "{text}");
            }
            // Lỗi đầu vào do test gõ sai tham số thì không chứng minh gì.
            let mistyped = answer["code"] == "invalid_body";
            if !error || mistyped || marks.iter().any(|mark| text.contains(mark)) {
                wrong.push(format!("{name} {args}: lỗi {error}, {text}"));
            }
        }
        for (name, args) in [
            ("list_products", json!({})), ("list_products", json!({"category_id": a.category})), ("list_products", json!({"brand_id": a.brand})),
            ("list_categories", json!({"parent_id": a.category})), ("list_categories", json!({})), ("list_brands", json!({})), ("list_attributes", json!({})),
            ("list_bundles", json!({"product_id": pa})), ("list_collections", json!({})), ("list_product_documents", json!({"product_id": pa})),
            ("list_product_documents", json!({})), ("list_price_plans", json!({"variant_id": va})), ("list_price_plans", json!({"price_list_id": a.list})),
            ("list_sale_issues", json!({})), ("list_catalog_restrictions", json!({"category_id": a.category})), ("list_catalog_restrictions", json!({})),
        ] {
            let (error, answer) = call(&south, name, args.clone()).await;
            let text = answer.to_string();
            if error || marks.iter().any(|mark| text.contains(mark)) || text.contains(&pa) || text.contains(&a.plan) {
                wrong.push(format!("{name} {args}: lỗi {error}, {text}"));
            }
        }
        south.cancel().await.unwrap();

        // REST: ID con của A đi trong đường dẫn hay thân của thứ thuộc B.
        let own = format!("/products/{pb}");
        let mine = format!("/products/{bb}/variants/{bvb}/digital-files");
        for (method, uri, body) in [
            ("PATCH", format!("{own}/variants/{va}"), Some(json!({"active": false}))),
            ("DELETE", format!("{own}/variants/{va}"), None),
            ("PUT", format!("{own}/variants/{va}/price"), Some(json!({"amount_minor": 1}))),
            ("PATCH", format!("{own}/variants/{va}/attributes"), Some(json!({"values": {}}))),
            ("PATCH", format!("{own}/attributes"), Some(json!({"values": {a.attribute.clone(): {"vi": "x"}}}))),
            ("GET", format!("{mine}/{}/content", a.digital), None),
            ("GET", format!("/products/{ba}/variants/{bva}/digital-files/{}/content", a.digital), None),
            ("POST", format!("{mine}/{}/recall", a.digital), None),
            ("GET", format!("/documents/{}", a.document), None),
            ("PATCH", format!("/documents/{}", a.document), Some(json!({"note": "x"}))),
            ("PATCH", format!("/documents/{}", b.document), Some(json!({"add_product_ids": [pa]}))),
            ("POST", format!("/documents/{}/erase-holder", a.document), Some(json!({"erase_reason": "x"}))),
            ("PATCH", format!("/price-lists/{}", a.list), Some(json!({"active": false}))),
            ("DELETE", format!("/price-lists/{}", a.list), None),
            ("POST", "/price-plans/stop".to_owned(), Some(json!({"ids": [b.plan, a.plan]}))),
            ("GET", format!("/unit-prices?product_id={pb}&org_id={}", tree.a.as_uuid()), None),
            ("POST", format!("/categories/{}/move", b.category), Some(json!({"parent_id": a.category}))),
            ("POST", "/rules".to_owned(), Some(json!({"kind": "min_age", "years": 3, "reason": "x", "category_id": a.category}))),
            ("GET", format!("/categories/{}/versions", a.category), None),
            ("GET", format!("/categories/{}/shown-at?at=2030-01-01T00:00:00Z", a.category), None),
            ("GET", format!("/restrictions/{}", a.restriction), None),
            ("POST", format!("/restrictions/{}/erase-evidence", a.restriction), Some(json!({"erase_reason": "x"}))),
            ("PUT", format!("/collections/{}/products", b.collection), Some(json!({"product_ids": [pa]}))),
            ("PUT", format!("/categories/{}/rule-groups", b.category), Some(json!({"groups": [], "org_id": tree.a.as_uuid()}))),
        ] {
            let (status, answer) = send(&app, "south", method, &uri, "*", body).await;
            let text = answer.to_string();
            // 403 với thứ của A là nói ra rằng nó có thật.
            let tells = status == 403 && !uri.contains("org_id") && !text.contains("org_");
            if status.is_success() || tells || marks.iter().any(|mark| text.contains(mark)) {
                wrong.push(format!("{method} {uri}: {status} {text}"));
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
        assert_eq!(ok(&app, "GET", &format!("/products/{pa}"), None).await, ok_as(&app, "north", "GET", &format!("/products/{pa}"), None).await);
    })
    .await
    .unwrap();
}

/// Agent chỉ có quyền `_own`: mọi đường ghi trên hàng người khác tạo đều bị từ chối, kể cả đường thêm sau (combo, gợi ý, bảo hành, file bán).
#[tokio::test]
async fn own_tren_hang_nguoi_khac() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let theirs = ok(&app, "POST", "/products", Some(simple("Mũ", "MU"))).await;
        let mut combo = simple("Combo", "COMBO");
        combo["kind"] = json!("bundle");
        let combo = ok(&app, "POST", "/products", Some(combo)).await;
        let (uri, variant) = (format!("/products/{}", id(&theirs)), id(&theirs["variants"][0]));
        let slot = format!("/products/{}/variants/{}", id(&combo), id(&combo["variants"][0]));
        let before = ok(&app, "GET", &uri, None).await;
        let mut wrong = Vec::new();
        for (method, target, body) in [
            ("PATCH", uri.clone(), Some(json!({"tax_category": "x"}))),
            ("PATCH", format!("{uri}/attributes"), Some(json!({"values": {}}))),
            ("PATCH", format!("{uri}/variants/{variant}/attributes"), Some(json!({"values": {}}))),
            ("PUT", format!("{slot}/components"), Some(json!({"components": []}))),
            ("PUT", format!("{uri}/related"), Some(json!({"similar": []}))),
            ("PUT", format!("{uri}/warranty"), Some(json!({"covered": false}))),
            ("DELETE", format!("{uri}/warranty"), None),
            ("PUT", format!("{uri}/seo/vi"), Some(json!({}))),
            ("PUT", format!("{uri}/images"), Some(json!({"file_ids": []}))),
            ("PUT", format!("{uri}/images/{}/alts", Uuid::now_v7()), Some(json!({"alts": {}}))),
            ("POST", format!("{uri}/variants"), Some(json!({}))),
            ("PATCH", format!("{uri}/variants/{variant}"), Some(json!({"active": false}))),
            ("DELETE", format!("{uri}/variants/{variant}"), None),
            ("PATCH", format!("{slot}/download-terms"), Some(json!({"valid_days": 1}))),
            ("POST", format!("{slot}/digital-files"), Some(json!({"file_id": Uuid::now_v7()}))),
            ("DELETE", uri.clone(), None),
            ("PUT", format!("{uri}/label-exemption"), Some(json!({"reason": null}))),
        ] {
            let (status, answer) = send(&app, "pen", method, &target, "*", body).await;
            // Xoá biến thể: agent phải chờ duyệt trước đã, và chưa đụng tới gì.
            let waits = answer["code"] == "kernel.approval_version_required";
            if status != 403 && !(waits && target.ends_with(&variant)) {
                wrong.push(format!("{method} {target}: {status} {answer}"));
            }
        }
        // Nhập file cần `catalog.write`: agent `_own` không mở được lượt nhập nào.
        let request = app
            .post("/api/v1/kernel/imports?importer=catalog.products&dry_run=false")
            .token("pen")
            .bytes(b"sku,name\nMU,x\n".to_vec());
        let status = request.send().await.unwrap().status_code();
        if status != 403 {
            wrong.push(format!("import: {status}"));
        }
        assert_eq!(wrong, Vec::<String>::new());
        assert_eq!(ok(&app, "GET", &uri, None).await, before);
    })
    .await
    .unwrap();
}

/// Việc đưa hàng ra khỏi quy tắc phải do một người làm, kể cả khi agent hay API key đi bằng file danh mục; chữ danh mục trong file của agent
/// thì mang nhãn.
#[tokio::test]
async fn file_danh_muc_cua_agent() {
    use crate::transfers::tests::import;
    TestDatabase::run(async |test| {
        let world = crate::rules::tests::World::new(test).await;
        let app = &world.app;
        world.grouped("Rượu", &["label-other"]).await;
        let under = id(&ok(app, "POST", "/categories", Some(json!({"parent_id": id(&ok(app, "GET", "/categories?root=true", None).await[0]), "translations": [{"locale": "vi", "name": "Vang"}]}))).await);
        ok(app, "POST", "/categories", Some(json!({"translations": [{"locale": "vi", "name": "Thường"}]}))).await;
        for who in ["bot", "key"] {
            let (_, errors) = import(app, who, "catalog.categories", "category,locale,parent\nvang,vi,thuong\n", false).await;
            assert!(errors.len() == 1 && errors[0].2.contains("person_required"), "{who}: {errors:?}");
        }
        let uri = format!("/categories/{under}");
        let mut wrong = Vec::new();
        for column in ["description", "meta_title"] {
            let clear = json!({"translations": [{"locale": "vi", "name": "Vang", "ai_label": "none"}]});
            ok(app, "PATCH", &uri, Some(clear)).await;
            let csv = format!("category,locale,{column}\nvang,vi,Máy viết {column}\n");
            assert_eq!(import(app, "bot", "catalog.categories", &csv, false).await.1, []);
            let label = ok(app, "GET", &uri, None).await["translations"][0]["ai_label"].clone();
            if label != "ai_generated" {
                wrong.push(format!("{column}: {label}"));
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// File bán bị khoá suốt: lệnh thêm hỏng ở sản phẩm khác, xoá biến thể nháp, dùng chung làm ảnh hàng đang bán, ảnh đó vào ra thùng rác, đều không
/// mở nó ra.
#[tokio::test]
async fn file_ban_dung_chung_van_khoa() {
    TestDatabase::run(async |test| {
        let (app, _) = world(test).await;
        let slot = |one: &Value| {
            format!("/products/{}/variants/{}/digital-files", id(one), id(&one["variants"][0]))
        };
        let first = ok(&app, "POST", "/products", Some(book("Một", "MOT"))).await;
        let second = ok(&app, "POST", "/products", Some(book("Hai", "HAI"))).await;
        let file = upload(&app, "ada", "image/png", crate::tests::images::PNG).await;
        let give = || Some(json!({"file_id": file}));
        ok(&app, "POST", &slot(&first), give()).await;
        let locked = async |step: &str| {
            let answer =
                app.put(&format!("/api/v1/files/{file}/public")).token("ada").send().await.unwrap();
            assert_eq!(answer.json()["code"], "files.file_withheld", "{step}: {}", answer.text());
            let share = app
                .post(&format!("/api/v1/files/{file}/share-links"))
                .token("ada")
                .json(json!({"permanent": true}))
                .send()
                .await
                .unwrap();
            assert_eq!(share.json()["code"], "files.file_withheld", "{step}: {}", share.text());
        };
        locked("gắn").await;
        // Phiên bản cũ, biến thể sai: lệnh hỏng sau khi đã gắn và khoá.
        let (status, _) = send(&app, "ada", "POST", &slot(&second), "1", give()).await;
        assert_eq!(status, 412);
        locked("412 ở sản phẩm khác").await;
        ok(&app, "POST", &slot(&second), give()).await;
        ok(&app, "DELETE", &format!("/products/{}", id(&second)), None).await;
        ok(&app, "DELETE", &format!("/trash/products/{}", id(&second)), None).await;
        while app.run_jobs().await.unwrap() > 0 {}
        locked("xoá hẳn sản phẩm kia").await;
        let shown = ok(&app, "POST", "/products", Some(simple("Tranh", "TRANH"))).await;
        let uri = format!("/products/{}", id(&shown));
        ok(&app, "PUT", &format!("{uri}/images"), Some(json!({"file_ids": [file]}))).await;
        locked("làm ảnh").await;
        ok(&app, "DELETE", &uri, None).await;
        ok(&app, "POST", &format!("/trash{uri}/restore"), None).await;
        while app.run_jobs().await.unwrap() > 0 {}
        locked("ảnh ra khỏi thùng rác").await;
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let (_, page) = crate::tests::public(&app, "/products/tranh?locale=vi").await;
        assert_eq!(page["data"]["images"], json!([]), "{page}");
        // Lệnh hỏng khi file chưa thuộc ai: trả lại nguyên cho người tải lên.
        let free = upload(&app, "ada", "application/pdf", b"%PDF-1.4 x").await;
        let (status, _) =
            send(&app, "ada", "POST", &slot(&first), "1", Some(json!({"file_id": free}))).await;
        assert_eq!(status, 412);
        let answer =
            app.put(&format!("/api/v1/files/{free}/public")).token("ada").send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
    })
    .await
    .unwrap();
}

/// File xuất của cả khách, tải lại bằng quyền hẹp hơn của CÙNG tài khoản (khoá, grant chỉ ở A): core từ chối.
#[tokio::test]
async fn file_xuat_va_quyen_hep_hon() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
        let read = [("catalog.read", Scope::Subtree)];
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .member("narrow", 0xada, tree.a, &read)
            .publish_users()
            .provide::<dyn Storage>(std::sync::Arc::new(MemoryStorage::new()))
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let mut far = simple("Của B", "SKU-B");
        far["org_id"] = json!(tree.b.as_uuid());
        ok(&app, "POST", "/products", Some(far)).await;
        let ask = json!({"exporter": "catalog.products"});
        let made = app.post("/api/v1/kernel/exports").token("ada").json(ask).send().await.unwrap();
        let export = id(&made.json()["data"]);
        while app.run_jobs().await.unwrap() > 0 {}
        let get = async |who: &str| {
            let answer = app
                .get(&format!("/api/v1/kernel/exports/{export}/download"))
                .token(who)
                .send()
                .await
                .unwrap();
            (answer.status_code().as_u16(), answer.text().contains("SKU-B"))
        };
        assert_eq!(get("ada").await, (200, true));
        assert_eq!(get("narrow").await, (403, false));
    })
    .await
    .unwrap();
}
