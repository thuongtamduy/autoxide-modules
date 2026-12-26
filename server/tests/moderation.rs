//! Bộ quét nội dung ghép với mọi module thật: mọi trường nhập của server đều đã khai, và lưu ở module nào cũng ra mục cần xem lại.

// Cả file dưới `tests/` là mã test: hỏng thì dừng ngay và nói rõ chỗ, như `cli.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;
use std::sync::Arc;

use autoxide_address::api::{
    Address, AddressInput, AdministrativeUnit, AdministrativeUnits, UnitMapping,
};
use autoxide_kernel::access::AccountVerification;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::mail::Mailer;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{
    FakeAccountVerification, FakeMailer, TestApp, TestAppBuilder, TestDatabase,
};
use moderation::api::Source;
use moderation::api::testing::{Sources, modules_with_input, undeclared};
use serde_json::{Value, json};

/// Module của core: trường nhập của chúng (tài khoản, mật khẩu, địa chỉ…) không do repo này khai và không bao giờ được quét ở đây.
const CORE: [&str; 14] = [
    "address",
    "antispam",
    "audit",
    "auth",
    "files",
    "graphql",
    "kernel",
    "mail",
    "mcp",
    "me",
    "notifications",
    "organizations",
    "privacy",
    "webhooks",
];

/// Các module của repo, đúng thứ tự `server/src/main.rs`. Module mới thì thêm vào cả hai chỗ.
fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    modules(TestApp::builder(test))
}

fn modules(builder: TestAppBuilder<'_>) -> TestAppBuilder<'_> {
    builder
        .provide::<dyn Mailer>(Arc::new(FakeMailer::new()))
        .provide::<dyn AccountVerification>(Arc::new(FakeAccountVerification::default()))
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
        // Chỉ dùng trong test.
        .setting("AUTOXIDE_SECRET_KEY", "khoa-chi-dung-trong-test-0123456789-abcdef")
        .module(content::module())
        .module(menus::module())
        .module(engage::module())
        .module(catalog::module())
        .provide::<dyn AdministrativeUnits>(Arc::new(NoUnits))
        .module(customers::module())
        .module(inventory::module())
        .module(orders::module())
        .module(moderation::module())
}

/// Danh mục hành chính của core, `customers` cần để khởi động. Test này không ghi địa chỉ nào.
struct NoUnits;

#[autoxide_kernel::async_trait]
impl AdministrativeUnits for NoUnits {
    async fn provinces(&self, _: &str, _: Option<&str>) -> Result<Vec<AdministrativeUnit>, Error> {
        Ok(Vec::new())
    }

    async fn communes(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<Vec<AdministrativeUnit>, Error> {
        Ok(Vec::new())
    }

    async fn replacements(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Vec<UnitMapping>, Error> {
        Ok(Vec::new())
    }

    async fn validate(
        &self,
        _: AddressInput,
        _: &str,
        _: Option<&str>,
    ) -> Result<Result<Address, Vec<FieldError>>, Error> {
        Ok(Err(Vec::new()))
    }
}

/// Tài liệu OpenAPI của chính chương trình `axm`, tức là mọi module trong `main.rs`, kể cả module mà test này chưa biết.
fn openapi(database: &str) -> Value {
    let place = std::env::temp_dir().join(format!("axm-moderation-{}", std::process::id()));
    std::fs::create_dir_all(&place).unwrap();
    let answer = Command::new(env!("CARGO_BIN_EXE_axm"))
        .arg("openapi")
        .current_dir(&place)
        .env("DATABASE_URL", database)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&place);
    assert!(answer.status.success(), "{}", String::from_utf8_lossy(&answer.stderr));
    serde_json::from_slice(&answer.stdout).unwrap()
}

#[tokio::test]
async fn moi_truong_nhap_cua_server_da_duoc_khai() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        let sources = app.api::<Sources>().unwrap();
        let sources: Vec<&dyn Source> = sources.0.iter().map(AsRef::as_ref).collect();
        let document = openapi(test.url());
        let modules = modules_with_input(&document);
        for of_repo in [
            "catalog",
            "content",
            "customers",
            "engage",
            "inventory",
            "menus",
            "moderation",
            "orders",
        ] {
            assert!(modules.contains(of_repo), "{of_repo}: {modules:?}");
        }
        let mut found = Vec::new();
        for module in modules.iter().filter(|module| !CORE.contains(&module.as_str())) {
            found.extend(undeclared(&document, module, &sources));
        }
        assert_eq!(found, Vec::<String>::new());
        // Module chưa khai gì thì đỏ, và câu báo chỉ đúng file phải sửa.
        let silent = undeclared(&document, "catalog", &[]);
        let name = silent.iter().find(|line| line.contains("`ProductTextRequest.name`")).unwrap();
        assert!(name.contains("modules/catalog/src/moderation.rs"), "{name}");
    })
    .await
    .unwrap();
}

async fn call(app: &TestApp, method: &str, uri: &str, body: Option<Value>) -> Value {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1{uri}")).token("ada");
    request = request.header("if-match", "*");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    if answer.status_code() == StatusCode::NO_CONTENT { Value::Null } else { answer.json() }
}

async fn made(app: &TestApp, uri: &str, body: Value) -> String {
    call(app, "POST", uri, Some(body)).await["data"]["id"].as_str().unwrap().to_owned()
}

async fn settle(app: &TestApp) {
    loop {
        while app.deliver_events().await.unwrap() > 0 {}
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
}

/// (loại, tên, trường khớp) của mọi mục đang chờ mà `who` thấy, đã sắp.
async fn waiting(app: &TestApp, who: &str) -> Vec<(String, String, String)> {
    let answer = app.get("/api/v1/moderation/items").token(who).send().await.unwrap();
    let mut rows: Vec<(String, String, String)> = answer.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            (text(&row["kind"]), text(&row["title"]), text(&row["matches"][0]["field"]))
        })
        .collect();
    rows.sort();
    rows
}

#[tokio::test]
async fn luu_o_module_nao_cung_ra_muc_can_xem() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .user(
                "ada",
                0xada,
                &[
                    "catalog.read",
                    "catalog.write",
                    "catalog.manage",
                    "catalog.delete",
                    "content.read",
                    "content.write",
                    "content.manage",
                    "content.placements.manage",
                    "menus.read",
                    "menus.write",
                    "engage.newsletter.read",
                    "engage.newsletter.manage",
                    "moderation.read",
                    "moderation.review",
                    "moderation.manage",
                ],
            )
            .user("bob", 0xb0b, &["moderation.read", "content.read"])
            .build()
            .await
            .unwrap();
        // Hỏi trước khi lưu, qua đường thật từ `catalog` tới `moderation` (khởi động sau nó): từ khoá trả lời, AI chưa bật.
        let draft = json!({"texts": [{"locale": "vi", "name": "Pod vị nho"}]});
        let advice = call(&app, "POST", "/catalog/products/group-suggestions", Some(draft)).await;
        assert_eq!((&advice["data"]["checked"], &advice["data"]["ai"]), (&json!(true), &json!("off")));
        assert_eq!(advice["data"]["groups"][0]["group"], json!("e-cigarettes"));
        assert_eq!(advice["data"]["groups"][0]["places"][0]["matched"], json!("Pod"));
        // Hàng xếp nhầm vào "Phụ kiện": quy tắc theo nhóm không thấy, bộ quét thấy.
        let category = made(&app, "/catalog/categories", json!({"translations": [{"locale": "vi", "name": "Phụ kiện"}]})).await;
        let product = json!({"kind": "physical", "category_ids": [category], "translations": [
            {"locale": "vi", "name": "Máy cầm tay A1", "description": "Dòng đầu.\nThuốc lá điện tử vị nho."}]});
        let product = made(&app, "/catalog/products", product).await;
        made(&app, "/catalog/brands", json!({"name": "Vape House"})).await;
        let post = json!({"kind": "post", "locale": "vi", "title": "Mẹo bếp", "body": {"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "Quán có shisha."}]}]}});
        let post = made(&app, "/content/entries", post).await;
        call(&app, "POST", "/content/placements", Some(json!({"key": "home.hero", "name": "Đầu trang"}))).await;
        made(&app, "/content/placements/home.hero/banners", json!({"title": "Pod giảm giá"})).await;
        let menu = made(&app, "/menus", json!({"name": "Chính", "location": "header", "locale": "vi"})).await;
        call(&app, "POST", &format!("/menus/{menu}/items"), Some(json!({"label": "Bóng cười", "url": "/x"}))).await;
        let list = json!({"key": "tin", "name": "Tin", "locale": "vi", "consent_text": "Tôi đồng ý."});
        let list = made(&app, "/engage/newsletter/lists", list).await;
        let mail = json!({"list_id": list, "subject": "Tuần này", "body_text": "Có túi ngậm nicotine."});
        made(&app, "/engage/newsletter/campaigns", mail).await;
        settle(&app).await;

        let row = |kind: &str, title: &str, field: &str| (kind.to_owned(), title.to_owned(), field.to_owned());
        let expected = vec![
            row("catalog.brand", "Vape House", "name"),
            row("catalog.product", "Máy cầm tay A1", "description"),
            row("content.banner", "Pod giảm giá", "title"),
            row("content.entry", "Mẹo bếp", "body"),
            row("engage.newsletter_campaign", "Tuần này", "body"),
            row("menus.menu", "Chính", "label"),
        ];
        assert_eq!(waiting(&app, "ada").await, expected);
        // Người chỉ đọc được bài viết thì chỉ thấy mục của bài viết và banner.
        let of_content: Vec<_> = expected.iter().filter(|(kind, ..)| kind.starts_with("content.")).cloned().collect();
        assert_eq!(waiting(&app, "bob").await, of_content);

        // Sửa ở module gốc thì mục tự đóng; xoá cũng vậy.
        let fixed = json!({"translations": [{"locale": "vi", "name": "Máy cầm tay A1", "description": "Quạt mini."}]});
        call(&app, "PATCH", &format!("/catalog/products/{product}"), Some(fixed)).await;
        settle(&app).await;
        assert!(waiting(&app, "ada").await.iter().all(|(kind, ..)| kind != "catalog.product"));
        // SKU là trường của biến thể: event của biến thể mang ID sản phẩm.
        let variant = json!({"sku": "POD-01", "options": {}});
        call(&app, "POST", &format!("/catalog/products/{product}/variants"), Some(variant)).await;
        settle(&app).await;
        assert!(waiting(&app, "ada").await.contains(&row("catalog.product", "Máy cầm tay A1", "sku")));
        call(&app, "DELETE", &format!("/catalog/products/{product}"), None).await;
        settle(&app).await;
        assert!(waiting(&app, "ada").await.iter().all(|(kind, ..)| kind != "catalog.product"));
        // Bài đã đánh dấu không sao thì sửa đoạn khác không làm nó sống lại.
        let page = call(&app, "GET", "/moderation/items?kind=content.entry", None).await;
        let item = page["data"][0]["id"].as_str().unwrap();
        assert_eq!(page["data"][0]["record_id"], json!(post));
        call(&app, "POST", &format!("/moderation/items/{item}/dismiss"), None).await;
        let body = json!({"title": "Mẹo bếp hay", "body": {"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "Đoạn mới."}]},
            {"type": "paragraph", "content": [{"type": "text", "text": "Quán có shisha."}]}]}});
        call(&app, "PATCH", &format!("/content/entries/{post}"), Some(body)).await;
        settle(&app).await;
        assert!(waiting(&app, "ada").await.iter().all(|(kind, ..)| kind != "content.entry"));
    })
    .await
    .unwrap();
}

const PNG: &[u8] = include_bytes!("../../modules/moderation/src/ai/sample.png");

async fn upload(app: &TestApp) -> String {
    let start = json!({"name": "anh.png", "content_type": "image/png", "size": PNG.len()});
    let upload = made(app, "/files/uploads", start).await;
    let parts = call(app, "GET", &format!("/files/uploads/{upload}/parts"), None).await;
    let url = parts["data"][0]["target"]["url"].as_str().unwrap();
    let sent = app.put(url).bytes(PNG.to_vec()).send().await.unwrap();
    assert_eq!(sent.status_code(), StatusCode::OK);
    let file = made(app, &format!("/files/uploads/{upload}/complete"), json!({})).await;
    // Bài chỉ đăng được khi ảnh của nó đã công khai.
    call(app, "PUT", &format!("/files/{file}/public"), None).await;
    file
}

/// Ảnh nào các module khai cho AI thì bộ quét cũng mở được, qua đúng khoá mà module đó đã gắn file vào. Khai sai khoá thì ảnh lặng lẽ không bao giờ
/// được xem, nên phải kiểm với `files` thật.
#[tokio::test]
async fn anh_cua_moi_module_mo_duoc() {
    use autoxide_files::api::{Attachments, RecordKey};
    use moderation::api::Want;
    TestDatabase::run(async |test| {
        let all = [
            "catalog.read", "catalog.write", "catalog.manage", "catalog.publish", "content.read", "content.write", "content.publish",
            "content.manage", "content.placements.manage", "menus.read", "menus.write", "files.upload", "files.share", "files.share_permanent",
        ];
        let app = modules(TestApp::builder(test).module(autoxide_files::module()))
            .user("ada", 0xada, &all).build().await.unwrap();
        let mut files = Vec::new();
        for _ in 0..8 {
            files.push(upload(&app).await);
        }
        let text = |name: &str| json!({"translations": [{"locale": "vi", "name": name}]});
        let category = made(&app, "/catalog/categories", text("Phụ kiện")).await;
        call(&app, "PUT", &format!("/catalog/categories/{category}/image"), Some(json!({"file_id": files[0]}))).await;
        let mut product = text("Ghế");
        product["kind"] = json!("physical");
        let product = made(&app, "/catalog/products", product).await;
        call(&app, "PUT", &format!("/catalog/products/{product}/images"), Some(json!({"file_ids": [files[1]]}))).await;
        let brand = made(&app, "/catalog/brands", json!({"name": "Mộc"})).await;
        call(&app, "PUT", &format!("/catalog/brands/{brand}/logo"), Some(json!({"file_id": files[2]}))).await;
        let post = json!({"kind": "post", "locale": "vi", "title": "Mẹo bếp", "body": {"type": "doc", "content": [
            {"type": "image", "attrs": {"fileId": files[3], "alt": "Bếp"}}]}});
        let post = made(&app, "/content/entries", post).await;
        call(&app, "PUT", &format!("/content/entries/{post}/seo"), Some(json!({"featured_file_id": files[4]}))).await;
        call(&app, "POST", &format!("/content/entries/{post}/publish"), None).await;
        let term = made(&app, "/content/terms", json!({"kind": "category", "translations": [{"locale": "vi", "name": "Bếp"}]})).await;
        call(&app, "PUT", &format!("/content/terms/{term}/seo/vi"), Some(json!({"og_file_id": files[5]}))).await;
        call(&app, "POST", "/content/placements", Some(json!({"key": "home.hero", "name": "Đầu trang"}))).await;
        made(&app, "/content/placements/home.hero/banners", json!({"title": "Khai trương", "image_file_id": files[6]})).await;
        let menu = made(&app, "/menus", json!({"name": "Chính", "location": "header", "locale": "vi"})).await;
        let item = json!({"label": "Bếp", "url": "/x", "feature": {"title": "Mới", "image_file_id": files[7]}});
        call(&app, "POST", &format!("/menus/{menu}/items"), Some(item)).await;
        settle(&app).await;

        let (sources, open) = (app.api::<Sources>().unwrap(), app.api::<dyn Attachments>().unwrap());
        let tenant = app.default_tenant();
        let mut opened = Vec::new();
        for source in &sources.0 {
            for kind in source.kinds() {
                let ids = source.ids_after(&tenant, kind.key(), uuid::Uuid::nil(), 100).await.unwrap();
                let records = source.load(&tenant, kind.key(), &ids, Want::TextsAndPictures).await.unwrap();
                for record in records {
                    for picture in &record.pictures {
                        let key = RecordKey::new(picture.held_by.unwrap_or(kind.key()), record.id).unwrap();
                        let file = open.open(&tenant, &key, picture.file_id).await;
                        let file = file.unwrap_or_else(|error| panic!("{} {}: {error}", kind.key(), picture.field));
                        opened.push(file.info.id.to_string());
                    }
                }
            }
        }
        opened.sort();
        files.sort();
        assert_eq!(opened, files);
    })
    .await
    .unwrap();
}
