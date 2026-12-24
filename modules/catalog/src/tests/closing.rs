//! Đóng / mở ảnh theo bản ghi (`closing.rs`) với module `files` thật: hàng bị xoá, danh mục bị ẩn hay xoá, thương hiệu bị xoá thì ảnh không
//! còn tải được bằng địa chỉ cũ; khôi phục, hiện lại thì tải được lại; ảnh nơi khác còn dùng thì ở lại.

use super::images::{PNG, app, attached_to, set_public, upload};
use super::*;

/// Ảnh của `ada`, đã công khai: (id, địa chỉ).
pub(crate) async fn shown(app: &TestApp) -> (String, String) {
    let file = upload(app, "ada", "image/png", PNG).await;
    set_public(app, &file, true).await;
    let address = address(app, &file).await.expect("vừa công khai");
    (file, address)
}

/// Địa chỉ công khai của file, `None` khi không công khai.
pub(crate) async fn address(app: &TestApp, file: &str) -> Option<String> {
    let files = app.api::<dyn autoxide_files::api::Files>().unwrap();
    let file: Uuid = file.parse().unwrap();
    let mut found = files.public_files(&app.default_tenant(), &[file]).await.unwrap();
    found.remove(&file).map(|file| file.url)
}

/// Ảnh nào trong `images` tải được khi không đăng nhập.
pub(crate) async fn open(app: &TestApp, images: &[&(String, String)]) -> Vec<bool> {
    let mut all = Vec::new();
    for (_, address) in images {
        let answer = app.get(address).send().await.unwrap();
        all.push(answer.status_code() == StatusCode::OK);
    }
    all
}

/// Cho mọi event và job đang chờ chạy: kết quả phải y như ngay sau lệnh.
pub(crate) async fn settle(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
    while app.run_jobs().await.unwrap() > 0 {}
}

async fn pictured(app: &TestApp, sku: &str, images: &[&(String, String)]) -> String {
    let made = id(&ok(app, "POST", "/products", Some(simple(sku, sku))).await);
    let files: Vec<&String> = images.iter().map(|(file, _)| file).collect();
    ok(app, "PUT", &format!("/products/{made}/images"), Some(json!({"file_ids": files}))).await;
    made
}

/// Vào thùng rác thì ảnh đóng ngay, khôi phục thì mở lại đúng ảnh trước đó công khai, xoá hẳn thì đóng hẳn. Ảnh hàng khác còn dùng thì không
/// đóng. Ngừng bán thì trang còn mở nên ảnh cũng còn.
#[tokio::test]
async fn san_pham_bi_xoa_thi_anh_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (own, both) = (shown(&app).await, shown(&app).await);
        let private = upload(&app, "ada", "image/png", PNG).await;
        let one = pictured(&app, "MOT", &[&own, &both, &(private.clone(), String::new())]).await;
        let two = pictured(&app, "HAI", &[&both]).await;
        let images = [&own, &both];
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [true, true], "bản nháp: ảnh như người tải lên để");

        ok(&app, "DELETE", &format!("/products/{one}"), None).await;
        assert_eq!(open(&app, &images).await, [false, true], "đóng ngay, không chờ job");
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true]);
        ok(&app, "POST", &format!("/trash/products/{one}/restore"), None).await;
        assert_eq!(open(&app, &images).await, [true, true]);
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [true, true]);
        assert_eq!(address(&app, &private).await, None, "ảnh riêng tư không thành công khai");
        set_public(&app, &private, true).await;

        ok(&app, "DELETE", &format!("/products/{one}"), None).await;
        ok(&app, "DELETE", &format!("/trash/products/{one}"), None).await;
        assert_eq!(open(&app, &images).await, [false, true]);
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true]);
        assert_eq!(attached_to(&app, "catalog.product", &one).await, Vec::<String>::new());

        for step in ["put-on-sale", "stop-selling"] {
            ok(&app, "POST", &format!("/products/{two}/{step}"), None).await;
            settle(&app).await;
            assert_eq!(open(&app, &images).await, [false, true], "{step}");
        }
    })
    .await
    .unwrap();
}

/// Ẩn một danh mục là đóng ảnh của nó và của mọi danh mục dưới nó; hiện lại hay chuyển ra chỗ đang hiện thì mở. Danh mục đang ẩn mà ảnh còn
/// riêng tư thì vẫn công khai ảnh được. Xoá danh mục, thương hiệu thì đóng hẳn.
#[tokio::test]
async fn danh_muc_an_thi_anh_ca_nhanh_dong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let add = async |name: &str, parent: Option<&String>, visible: bool| {
            let body = json!({"parent_id": parent, "visible": visible, "translations": [{"locale": "vi", "name": name}]});
            id(&ok(&app, "POST", "/categories", Some(body)).await)
        };
        let put = async |kind: &str, record: &str, file: &str| {
            let uri = if kind == "brands" { "logo" } else { "image" };
            ok(&app, "PUT", &format!("/{kind}/{record}/{uri}"), Some(json!({"file_id": file}))).await;
        };
        let (top, middle) = (add("Trên", None, true).await, add("Giữa", None, true).await);
        let below = add("Dưới", Some(&middle), true).await;
        let (first, second, logo) = (shown(&app).await, shown(&app).await, shown(&app).await);
        put("categories", &middle, &first.0).await;
        put("categories", &below, &second.0).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Hãng"}))).await);
        put("brands", &brand, &logo.0).await;
        let images = [&first, &second, &logo];
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [true; 3]);

        let show = async |category: &str, visible: bool| {
            ok(&app, "PATCH", &format!("/categories/{category}"), Some(json!({"visible": visible}))).await;
        };
        show(&middle, false).await;
        assert!(!open(&app, &[&first]).await[0], "đóng ngay, không chờ job");
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, false, true]);
        show(&middle, true).await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [true; 3]);
        // Chuyển vào dưới một danh mục ẩn, rồi chuyển ra.
        show(&top, false).await;
        for (parent, expected) in [(json!(top), false), (Value::Null, true)] {
            ok(&app, "POST", &format!("/categories/{middle}/move"), Some(json!({"parent_id": parent}))).await;
            settle(&app).await;
            assert_eq!(open(&app, &[&first, &second]).await, [expected; 2]);
        }
        // Danh mục đang chuẩn bị: ảnh riêng tư không bị giữ lại, ảnh đã công khai thì đóng khi vừa gắn.
        let private = upload(&app, "ada", "image/png", PNG).await;
        put("categories", &top, &private).await;
        settle(&app).await;
        set_public(&app, &private, true).await;
        let early = shown(&app).await;
        put("categories", &top, &early.0).await;
        assert_eq!(open(&app, &[&early]).await, [false]);
        show(&top, true).await;
        assert_eq!(open(&app, &[&early]).await, [true]);

        ok(&app, "DELETE", &format!("/categories/{below}"), None).await;
        ok(&app, "DELETE", &format!("/brands/{brand}"), None).await;
        assert_eq!(open(&app, &images).await, [true, false, false]);
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [true, false, false]);
        assert_eq!(attached_to(&app, "catalog.brand", &brand).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}
