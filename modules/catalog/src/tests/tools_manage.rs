//! Tool sửa, xoá và đọc phần còn lại của module: kết quả như REST, agent chờ duyệt lệnh không lấy lại được, chi nhánh và khách khác không
//! thấy, không chạm được.

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::images::{PNG, set_public, upload};
use super::tools::{approved_call, call, done};
use super::{ALL, Tree, id, ok, ok_as, on_sale, pan, problems, refused, simple};
use crate::rules::tests::World;

/// Tên tool và đầu vào của mọi tool nhận id, trỏ vào `seeds`.
struct Seeds {
    category: Value,
    brand: Value,
    attribute: Value,
    collection: Value,
    document: Value,
    price_list: Value,
    /// Sản phẩm nháp có hai biến thể.
    product: Value,
    trashed: Value,
    restriction: Value,
    category_version: Value,
}

const MARK: &str = "bi-mat-cua-ben-kia";

impl Seeds {
    async fn new(app: &TestApp, who: &str) -> Seeds {
        let make = async |uri: &str, body: Value| ok_as(app, who, "POST", uri, Some(body)).await;
        let text = json!([{"locale": "vi", "name": MARK}]);
        let category = make("/categories", json!({ "translations": text })).await;
        let uri = format!("/categories/{}/versions", id(&category));
        // Danh mục có bản đã đăng khi website dựng trang của nó: ép bằng một hàng đang bán trong đó.
        let mut shown = simple(MARK, "MK-1");
        shown["category_ids"] = json!([category["id"]]);
        let shown = on_sale(app, who, shown).await;
        let versions = ok_as(app, who, "GET", &uri, None).await;
        let mut two = pan();
        two["translations"] = json!([{"locale": "vi", "name": MARK, "slug": "hai-co"}]);
        two["options"][0]["names"] = json!({"vi": "Cỡ"});
        let trashed = make("/products", simple(MARK, "MK-2")).await;
        let trash = format!("/products/{}", id(&trashed));
        ok_as(app, who, "DELETE", &trash, None).await;
        let hide = format!("/products/{}/restrictions", id(&shown));
        let hidden = make(&hide, crate::restrictions::tests::complaint()).await;
        Seeds {
            brand: make("/brands", json!({ "name": MARK })).await,
            attribute: make("/attributes", json!({"kind": "text", "names": {"vi": MARK}})).await,
            collection: make("/collections", json!({ "translations": text })).await,
            document: make("/documents", json!({"kind": "giay", "number": MARK, "issuer": "x"}))
                .await,
            price_list: make("/price-lists", json!({ "name": MARK })).await,
            product: make("/products", two).await,
            trashed,
            restriction: hidden["restriction"].clone(),
            category_version: versions[0]["id"].clone(),
            category,
        }
    }

    /// Tool mà agent phải chờ người duyệt.
    fn approved(&self) -> Vec<(&'static str, Value)> {
        let at = |one: &Value| json!({"id": one["id"], "version": "*"});
        let variant = &self.product["variants"][0]["id"];
        let why = |one: &Value| json!({"id": one["id"], "erase_reason": "Yêu cầu số 3"});
        vec![
            ("delete_category", at(&self.category)),
            ("delete_brand", at(&self.brand)),
            ("delete_attribute", at(&self.attribute)),
            ("delete_collection", at(&self.collection)),
            ("delete_document", at(&self.document)),
            ("delete_price_list", at(&self.price_list)),
            (
                "delete_variant",
                json!({"id": self.product["id"], "version": "*", "variant_id": variant}),
            ),
            ("purge_product", json!({"id": self.trashed["id"]})),
            (
                "recall_digital_file",
                json!({"id": self.product["id"], "version": "*", "variant_id": variant, "digital_file_id": Uuid::now_v7()}),
            ),
            ("erase_document_holder", why(&self.document)),
            ("erase_catalog_restriction_evidence", why(&self.restriction)),
        ]
    }

    /// Các tool nhận id còn lại.
    fn others(&self) -> Vec<(&'static str, Value)> {
        let with = |one: &Value, more: Value| {
            let mut input = json!({"id": one["id"], "version": "*"});
            input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            input
        };
        let variant = &self.product["variants"][0]["id"];
        let category = &self.category["id"];
        vec![
            ("update_category", with(&self.category, json!({"sort_order": 5}))),
            ("move_category", with(&self.category, json!({}))),
            ("set_category_image", with(&self.category, json!({}))),
            ("list_category_versions", json!({"id": category})),
            ("get_category_version", json!({"id": category, "version_id": self.category_version})),
            ("get_category_at", json!({"id": category, "at": "2030-01-01T00:00:00Z"})),
            ("update_brand", with(&self.brand, json!({"name": "Đổi"}))),
            ("set_brand_logo", with(&self.brand, json!({}))),
            ("update_attribute", with(&self.attribute, json!({"names": {"vi": "Đổi"}}))),
            ("set_collection_products", with(&self.collection, json!({"product_ids": []}))),
            ("update_document", with(&self.document, json!({"number": "Đổi"}))),
            ("update_price_list", with(&self.price_list, json!({"active": false}))),
            ("set_images", with(&self.product, json!({"file_ids": []}))),
            (
                "set_product_image_alts",
                with(&self.product, json!({"file_id": Uuid::now_v7(), "alts": {}})),
            ),
            ("remove_price", with(&self.product, json!({"variant_id": variant}))),
            ("remove_warranty", with(&self.product, json!({}))),
            ("restore_product", json!({"id": self.trashed["id"]})),
            ("get_catalog_restriction", json!({"id": self.restriction["id"]})),
        ]
    }

    /// `who` có đủ quyền ở chỗ của mình, và không thấy, không chạm được gì của bên kia.
    async fn locked_out(&self, app: &TestApp, who: &str) {
        let client = app.mcp(who).await.unwrap();
        for (name, args) in self.approved().into_iter().chain(self.others()) {
            let (error, answer) = approved_call(app, who, &client, name, args).await;
            let answer = answer.to_string();
            assert!(error && answer.contains("not_found"), "{name}: {answer}");
            assert!(!answer.contains(MARK), "{name}: {answer}");
        }
        for (name, args) in [
            ("list_trashed_products", json!({})),
            ("list_price_lists", json!({})),
            ("list_price_history", json!({})),
            ("list_price_history", json!({"product_id": self.product["id"]})),
        ] {
            let found = done(&client, name, args).await;
            assert_eq!(found["data"], json!([]), "{name}");
        }
        // SKU của bên kia: như không có.
        let codes = json!({"codes": ["MK-1", "CG24", "MK-1"]});
        let found = done(&client, "lookup_variants", codes.clone()).await;
        let nothing = |code: &str| json!({"code": code, "variants": []});
        assert_eq!(found["data"], json!([nothing("MK-1"), nothing("CG24")]));
        assert_eq!(ok_as(app, who, "POST", "/variants/lookup", Some(codes)).await, found["data"]);
        client.cancel().await.unwrap();
    }
}

/// Kết quả của tool là đúng thứ REST trả ngay sau đó.
async fn same(app: &TestApp, client: &McpClient, name: &str, args: Value, uri: &str) -> Value {
    let answer = done(client, name, args).await;
    let read = ok(app, "GET", uri, None).await;
    if answer["data"].is_array() {
        assert_eq!(answer["data"], read, "{name}");
        assert!(answer["pagination"].is_object(), "{name}: {answer}");
    } else {
        assert_eq!(answer, read, "{name}");
    }
    answer
}

#[tokio::test]
async fn tool_sua_va_doc_nhu_rest() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let ada = app.mcp("ada").await.unwrap();
        let file = upload(app, "ada", "image/png", PNG).await;
        set_public(app, &file, true).await;

        let top = done(&ada, "create_category", json!({"locale": "vi", "name": "Bếp"})).await;
        let low = done(&ada, "create_category", json!({"locale": "vi", "name": "Chảo"})).await;
        let uri = format!("/categories/{}", id(&low));
        let edit = json!({"id": low["id"], "version": low["version"], "locale": "vi", "name": "Chảo gang", "description": "Đúc", "sort_order": 3});
        let now = same(app, &ada, "update_category", edit.clone(), &uri).await;
        assert_eq!((&now["sort_order"], &now["translations"][0]["name"]), (&json!(3), &json!("Chảo gang")));
        // Phiên bản cũ; chữ mà thiếu ngôn ngữ.
        let mut stale = edit;
        stale["version"] = json!("2000-01-01T00:00:00Z");
        let (error, problem) = call(&ada, "update_category", stale).await;
        assert!(error && problem.to_string().contains("precondition_failed"), "{problem}");
        let nameless = json!({"id": low["id"], "version": "*", "description": "x"});
        let (error, problem) = call(&ada, "update_category", nameless).await;
        assert!(error && problem.to_string().contains("validation_failed"), "{problem}");
        let under = json!({"id": low["id"], "version": "*", "parent_id": top["id"]});
        let now = same(app, &ada, "move_category", under, &uri).await;
        assert_eq!(now["parent_id"], top["id"]);
        let image = json!({"id": low["id"], "version": "*", "file_id": file, "alts": {"vi": "Các loại chảo"}});
        same(app, &ada, "set_category_image", image, &uri).await;

        let brand = done(&ada, "create_brand", json!({"name": "Mộc"})).await;
        let uri = format!("/brands/{}", id(&brand));
        let edit = json!({"id": brand["id"], "version": brand["version"], "name": "Bếp Mộc"});
        same(app, &ada, "update_brand", edit, &uri).await;
        same(app, &ada, "set_brand_logo", json!({"id": brand["id"], "version": "*", "file_id": file}), &uri).await;

        let kind = json!({"kind": "choice", "locale": "vi", "name": "Chất liệu", "choices": ["Gang", "Thép"]});
        let kind = done(&ada, "create_attribute", kind).await;
        let keep = &kind["choices"][1]["code"];
        let edit = json!({"id": kind["id"], "version": kind["version"], "choices": [{"code": keep, "names": {"vi": "Thép tấm"}}, {"names": {"vi": "Nhôm"}}], "filterable": true});
        let now = same(app, &ada, "update_attribute", edit, &format!("/attributes/{}", id(&kind))).await;
        assert_eq!(now["choices"].as_array().unwrap().len(), 2, "{now}");
        assert_eq!(now["choices"][0]["code"], *keep);

        let mut draft = pan();
        draft["category_ids"] = json!([low["id"]]);
        let made = ok(app, "POST", "/products", Some(draft)).await;
        let uri = format!("/products/{}", id(&made));
        let with = |more: Value| {
            let mut input = json!({"id": made["id"], "version": "*"});
            input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            input
        };
        same(app, &ada, "set_images", with(json!({"file_ids": [file]})), &uri).await;
        let alts = with(json!({"file_id": file, "alts": {"vi": "Chảo nhìn từ trên"}}));
        let now = same(app, &ada, "set_product_image_alts", alts, &uri).await;
        assert!(now["image_alts"].to_string().contains("Chảo nhìn từ trên"), "{now}");
        done(&ada, "set_warranty", with(json!({"covered": true, "term_value": 12, "term_unit": "month"}))).await;
        let now = same(app, &ada, "remove_warranty", with(json!({})), &uri).await;
        assert_eq!(now["warranty"], Value::Null);
        let variant = |at: usize| with(json!({"variant_id": made["variants"][at]["id"]}));
        let now = same(app, &ada, "remove_price", variant(0), &uri).await;
        assert_eq!(now["variants"][0]["prices"], json!([]));
        let now = same(app, &ada, "delete_variant", variant(0), &uri).await;
        assert_eq!(now["variants"].as_array().unwrap().len(), 1);

        let codes = json!({"codes": ["cg24", "KHONG-CO"], "locale": "en"});
        let found = done(&ada, "lookup_variants", codes.clone()).await["data"].clone();
        assert_eq!(found, ok(app, "POST", "/variants/lookup", Some(codes)).await);
        assert_eq!(found[0]["variants"].as_array().unwrap().len(), 1, "{found} {now}");
        let one = &found[0]["variants"][0];
        assert_eq!((&one["variant_id"], &one["product_id"]), (&made["variants"][1]["id"], &made["id"]));
        assert_eq!((&one["name"], &one["label"], &one["sellable"]), (&json!("Cast iron pan"), &json!("24 cm"), &json!(false)));
        assert_eq!(found[1], json!({"code": "KHONG-CO", "variants": []}));
        for codes in [json!([]), json!(vec!["X"; 101])] {
            let answer = refused(app, "POST", "/variants/lookup", Some(json!({"codes": codes})), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), ["codes:length"]);
        }

        let list = done(&ada, "create_collection", json!({"locale": "vi", "name": "Quà"})).await;
        let uri = format!("/collections/{}", id(&list));
        let fill = json!({"id": list["id"], "version": list["version"], "product_ids": [made["id"]]});
        same(app, &ada, "set_collection_products", fill, &uri).await;

        let price_list = done(&ada, "create_price_list", json!({"name": "Bán buôn"})).await;
        done(&ada, "create_price_list", json!({"name": "Đại lý"})).await;
        let edit = json!({"id": price_list["id"], "version": price_list["version"], "active": false});
        assert_eq!(done(&ada, "update_price_list", edit).await["active"], false);
        same(app, &ada, "list_price_lists", json!({}), "/price-lists").await;
        let first = same(app, &ada, "list_price_lists", json!({"limit": 1, "order": "asc"}), "/price-lists?limit=1&order=asc").await;
        assert_eq!(first["data"][0]["id"], price_list["id"]);
        let next = json!({"limit": 1, "order": "asc", "cursor": first["pagination"]["next_cursor"]});
        assert_eq!(done(&ada, "list_price_lists", next).await["data"][0]["name"], "Đại lý");
        let history = format!("/price-history?product_id={}&order=asc", id(&made));
        let asked = json!({"product_id": made["id"], "order": "asc"});
        assert!(!same(app, &ada, "list_price_history", asked, &history).await["data"].as_array().unwrap().is_empty());

        let paper = json!({"kind": "giay", "number": "1", "issuer": "x", "expires_on": "2030-01-01", "product_ids": [made["id"]]});
        let paper = done(&ada, "draft_product_document", paper).await;
        let edit = json!({"id": paper["id"], "version": paper["version"], "number": "2", "expires_on": null, "remove_product_ids": [made["id"]]});
        let now = same(app, &ada, "update_document", edit, &format!("/documents/{}", id(&paper))).await;
        assert_eq!((&now["number"], &now["expires_on"]), (&json!("2"), &Value::Null));

        done(&ada, "delete_product", json!({"id": made["id"], "version": "*"})).await;
        let trash = same(app, &ada, "list_trashed_products", json!({}), "/trash/products").await;
        assert_eq!(trash["data"][0]["product"]["id"], made["id"]);
        done(&ada, "restore_product", json!({"id": made["id"]})).await;
        ok(app, "GET", &format!("/products/{}", id(&made)), None).await;
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Lệnh không lấy lại được: người thì làm ngay, agent phải chờ người duyệt ở cả tool và REST; chưa duyệt thì chưa mất gì.
#[tokio::test]
async fn agent_cho_duyet_lenh_xoa() {
    TestDatabase::run(async |test| {
        // Hai API key: mỗi key có hạn mức lượt gọi riêng.
        let bot = |key: u128| {
            Principal::new(Uuid::from_u128(0xb07), ALL.map(str::to_owned))
                .via_api_key(Uuid::from_u128(key))
                .with_actor_kind(ActorKind::Agent)
        };
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .principal("bot", bot(9))
            .principal("second", bot(10))
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let app = &app;
        let seeds = Seeds::new(app, "ada").await;
        let bot = app.mcp("bot").await.unwrap();
        for (name, args) in seeds.approved() {
            let (error, answer) = call(&bot, name, args).await;
            // Xoá chứng cứ: mọi lệnh qua MCP chờ duyệt, và tool tự xin. Các tool kia chỉ agent phải chờ, và xin ở REST.
            let asks = name == "erase_catalog_restriction_evidence";
            let code = if asks { "kernel.approval_pending" } else { "approval_required" };
            assert!(error && answer["code"] == code, "{name}: {answer}");
        }
        let item = |one: &Value| (one["version"].clone(), id(one));
        for ((version, id), path) in [
            (item(&seeds.category), "/categories/"),
            (item(&seeds.brand), "/brands/"),
            (item(&seeds.attribute), "/attributes/"),
            (item(&seeds.collection), "/collections/"),
            (item(&seeds.document), "/documents/"),
            (item(&seeds.price_list), "/price-lists/"),
            (
                (seeds.product["version"].clone(), id(&seeds.product["variants"][0])),
                &format!("/products/{}/variants/", id(&seeds.product)),
            ),
            (item(&seeds.trashed), "/trash/products/"),
        ] {
            let uri = format!("{path}{id}");
            let version = version.as_str().unwrap();
            let (status, answer) = super::send(app, "bot", "DELETE", &uri, version, None).await;
            assert_eq!(status.as_u16(), 202, "{uri}: {answer}");
        }
        // Agent vẫn làm được phần còn lại, trừ thứ cần dữ liệu mà mẫu không có.
        let second = app.mcp("second").await.unwrap();
        for (name, args) in seeds.others() {
            let (error, answer) = call(&second, name, args).await;
            let missing = matches!(
                name,
                // Giấy tờ do người lập là đã xác nhận: chỉ người sửa được.
                "set_product_image_alts" | "get_category_version" | "update_document"
            );
            assert!(!error || missing, "{name}: {answer}");
        }
        // Người: xoá thật.
        let ada = app.mcp("ada").await.unwrap();
        // Gỡ ẩn: người gọi qua MCP cũng phải nêu đúng phiên bản đã đọc và chờ duyệt.
        let shown = format!("/products/{}", seeds.restriction["product_id"].as_str().unwrap());
        let shown = ok_as(app, "ada", "GET", &shown, None).await;
        let mut lift =
            json!({"id": seeds.restriction["id"], "version": "*", "lift_reason": "Đã xử lý"});
        let (error, answer) = call(&ada, "lift_catalog_restriction", lift.clone()).await;
        assert!(error && answer["code"] == "kernel.approval_version_required", "{answer}");
        lift["version"] = shown["version"].clone();
        let (error, answer) = call(&ada, "lift_catalog_restriction", lift.clone()).await;
        assert!(error && answer["code"] == "kernel.approval_pending", "{answer}");
        let lifted = approved_call(app, "ada", &ada, "lift_catalog_restriction", lift).await;
        assert!(!lifted.0, "{}", lifted.1);
        for (name, args) in seeds.approved() {
            // `restore_product` ở trên đã lấy hàng ra khỏi thùng rác; hàng mẫu không phải hàng số; giấy tờ mẫu đã xác nhận.
            let (error, answer) = approved_call(app, "ada", &ada, name, args).await;
            let refused =
                matches!(name, "purge_product" | "recall_digital_file" | "delete_document");
            assert_eq!(error, refused, "{name}: {answer}");
        }
        for (name, args) in seeds.approved().into_iter().take(4) {
            let (error, answer) = call(&ada, name, args).await;
            assert!(error && answer.to_string().contains("not_found"), "{name}: {answer}");
        }
        for client in [bot, second, ada] {
            client.cancel().await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhanh_va_khach_khac_khong_cham_duoc() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::nil()));
        let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &[ALL.as_slice(), &["kernel.settings.manage"]].concat())
            .member("north", 1, tree.a, &all)
            .member("south", 3, tree.b, &all)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        tree.websites(&app, "ada").await;
        Seeds::new(&app, "north").await.locked_out(&app, "south").await;
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", 1, &ALL)
            .user_in("b", "bea", 2, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        Seeds::new(&app, "ada").await.locked_out(&app, "bea").await;
    })
    .await
    .unwrap();
}
