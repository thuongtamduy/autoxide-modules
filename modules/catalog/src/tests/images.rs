//! Ảnh sản phẩm với module `files` thật của core.

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::pagination::{Order, PageRequest};

use super::*;

pub(crate) const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    let mut ada = ALL.to_vec();
    ada.extend(["files.upload", "files.share", "files.share_permanent"]);
    TestApp::builder(test)
        .user("ada", ADA, &ada)
        .user("cam", 0xca3, &["catalog.read", "catalog.write", "files.upload"])
        .user("bob", 0xb0b, &["catalog.read", "files.upload"])
        .module(autoxide_files::module())
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Tải lên một file của `who`, trả id.
pub(crate) async fn upload(app: &TestApp, who: &str, content_type: &str, content: &[u8]) -> String {
    let start = json!({"name": "anh.png", "content_type": content_type, "size": content.len()});
    let answer = app.post("/api/v1/files/uploads").token(who).json(start).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    let upload = id(&answer.json()["data"]);
    let uri = format!("/api/v1/files/uploads/{upload}");
    let parts = app.get(&format!("{uri}/parts")).token(who).send().await.unwrap().json();
    let url = parts["data"][0]["target"]["url"].as_str().unwrap();
    let sent = app.put(url).bytes(content.to_vec()).send().await.unwrap();
    assert_eq!(sent.status_code(), StatusCode::OK);
    let done = app.post(&format!("{uri}/complete")).token(who).send().await.unwrap();
    assert!(done.status_code().is_success(), "{}", done.text());
    id(&done.json()["data"])
}

pub(crate) async fn set_public(app: &TestApp, file: &str, public: bool) {
    let uri = format!("/api/v1/files/{file}/public");
    let request = if public { app.put(&uri) } else { app.delete(&uri) };
    let answer = request.token("ada").send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// ID các file đang gắn vào sản phẩm `product`.
async fn attached(app: &TestApp, product: &str) -> Vec<String> {
    attached_to(app, "catalog.product", product).await
}

/// ID các file đang gắn vào bản ghi `kind:id`, hỏi thẳng `files`: `GET /files?attached_to=` chỉ trả lời về bản ghi người gọi còn xem được
/// (`resource.rs`), mà test cũng hỏi về bản ghi đã xoá.
pub(crate) async fn attached_to(app: &TestApp, kind: &str, record: &str) -> Vec<String> {
    let record = RecordKey::new(kind, record).unwrap();
    let all = PageRequest::first(100, Order::Asc);
    let files = app.api::<dyn Attachments>().unwrap();
    let page = files.list(&app.default_tenant(), &record, &all).await.unwrap();
    page.data.into_iter().map(|file| file.id.to_string()).collect()
}

#[tokio::test]
async fn dat_anh_va_chi_hien_anh_cong_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", pan()).await;
        let (product, uri) = (id(&made), format!("/products/{}/images", id(&made)));
        let (first, second) = (
            upload(&app, "ada", "image/png", PNG).await,
            upload(&app, "ada", "image/png", PNG).await,
        );
        let set = ok(&app, "PUT", &uri, Some(json!({"file_ids": [first, second]}))).await;
        assert_eq!(set["image_file_ids"], json!([first, second]));
        assert_eq!(attached(&app, &product).await, [first.clone(), second.clone()]);
        // Ảnh đầu chưa công khai: website dùng ảnh công khai đầu tiên, không lộ ảnh kia.
        set_public(&app, &second, true).await;
        let (_, list) = public(&app, "/products?locale=vi").await;
        assert_eq!(list["data"][0]["image"]["file_id"], json!(second));
        let (_, page) = public(&app, "/products/chao-gang?locale=vi").await;
        assert_eq!(page["data"]["images"].as_array().unwrap().len(), 1);
        assert!(!page.to_string().contains(&first), "{page}");
        let url = page["data"]["images"][0]["url"].as_str().unwrap().to_owned();
        assert_eq!(app.get(&url).send().await.unwrap().status_code(), StatusCode::OK);
        // Ảnh riêng của biến thể phải là ảnh của sản phẩm; bỏ ảnh thì biến thể cũng mất.
        let variant = format!("/products/{product}/variants/{}", id(&made["variants"][0]));
        refused(
            &app,
            "PATCH",
            &variant,
            Some(json!({"image_file_id": Uuid::now_v7()})),
            (422, "validation_failed"),
        )
        .await;
        let own = ok(&app, "PATCH", &variant, Some(json!({"image_file_id": second}))).await;
        assert_eq!(own["variants"][0]["image_file_id"], json!(second));
        let fewer = ok(&app, "PUT", &uri, Some(json!({"file_ids": [first]}))).await;
        assert_eq!(fewer["variants"][0]["image_file_id"], Value::Null);
        assert_eq!(attached(&app, &product).await, std::slice::from_ref(&first));
        set_public(&app, &first, true).await;
        set_public(&app, &first, false).await;
        let (_, page) = public(&app, "/products/chao-gang?locale=vi").await;
        assert_eq!(page["data"]["images"], json!([]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_gan_duoc_file_khong_duoc_xem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let product = id(&ok(&app, "POST", "/products", Some(pan())).await);
        let uri = format!("/products/{product}/images");
        let (private, text) = (
            upload(&app, "cam", "image/png", PNG).await,
            upload(&app, "ada", "text/plain", b"chu").await,
        );
        for (file, code) in [
            (&private, "not_found"),
            (&text, "not_image"),
            (&Uuid::now_v7().to_string(), "not_found"),
        ] {
            let answer = refused(
                &app,
                "PUT",
                &uri,
                Some(json!({"file_ids": [file]})),
                (422, "validation_failed"),
            )
            .await;
            assert_eq!(problems(&answer), [format!("file_ids:{code}")]);
        }
        // Người chỉ đọc không gắn được, và phiên bản cũ thì file mới không bị giữ lại.
        let own = upload(&app, "bob", "image/png", PNG).await;
        let (status, _) =
            send(&app, "bob", "PUT", &uri, "*", Some(json!({"file_ids": [own]}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let mine = upload(&app, "ada", "image/png", PNG).await;
        let (status, _) =
            send(&app, "ada", "PUT", &uri, "1", Some(json!({"file_ids": [mine]}))).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        assert_eq!(attached(&app, &product).await, Vec::<String>::new());
        assert_eq!(
            ok(&app, "GET", &format!("/products/{product}"), None).await["image_file_ids"],
            json!([])
        );
    })
    .await
    .unwrap();
}

/// Sản phẩm trong thùng rác vẫn giữ ảnh; xoá hẳn thì event của module gỡ liên kết.
#[tokio::test]
async fn xoa_han_thi_thoi_giu_anh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let product = id(&ok(&app, "POST", "/products", Some(pan())).await);
        let file = upload(&app, "ada", "image/png", PNG).await;
        ok(&app, "PUT", &format!("/products/{product}/images"), Some(json!({"file_ids": [file]})))
            .await;
        let deliver = async || {
            while app.deliver_events().await.unwrap() > 0 {}
        };
        ok(&app, "DELETE", &format!("/products/{product}"), None).await;
        deliver().await;
        assert_eq!(attached(&app, &product).await, [file]);
        ok(&app, "DELETE", &format!("/trash/products/{product}"), None).await;
        deliver().await;
        assert_eq!(attached(&app, &product).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Không có module `files`: chỉ việc đặt ảnh bị từ chối.
#[tokio::test]
async fn thieu_module_files() {
    TestDatabase::run(async |test| {
        let app = super::app(test).await;
        let product = id(&ok(&app, "POST", "/products", Some(pan())).await);
        let uri = format!("/products/{product}/images");
        refused(
            &app,
            "PUT",
            &uri,
            Some(json!({"file_ids": [Uuid::now_v7()]})),
            (503, "catalog.files_unavailable"),
        )
        .await;
        ok(&app, "PUT", &uri, Some(json!({"file_ids": []}))).await;
    })
    .await
    .unwrap();
}
