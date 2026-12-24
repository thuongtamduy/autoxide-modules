//! File giấy tờ bị khoá: giấy tờ giữ file nào thì đúng file đó gắn và khoá; không tờ nào giữ nữa thì người tải lên dùng lại được.

use std::time::Duration as Wait;

use autoxide_kernel::time::Duration;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::tests::closing::settle;
use crate::tests::images::{PNG, app, attached_to, set_public, upload};
use crate::tests::{id, ok, on_sale, send, simple};

/// Mã trả lời khi người tải lên đặt file công khai (409: đang bị giấy tờ khoá). Đặt được thì đóng lại ngay.
async fn publish(app: &TestApp, file: &str) -> u16 {
    let answer =
        app.put(&format!("/api/v1/files/{file}/public")).token("ada").send().await.unwrap();
    let status = answer.status_code().as_u16();
    if status < 300 {
        set_public(app, file, false).await;
    }
    status
}

fn paper(file: Option<&str>) -> Value {
    json!({"kind": "giay", "number": "1", "issuer": "x", "file_id": file})
}

/// Lệnh thêm giấy tờ chết giữa chừng (máy chủ tắt, kết nối đứt), kể cả sau khi đã khoá file mà chưa ghi dòng: file phải trở lại với người tải
/// lên. Ở đây lệnh "chết" bằng cách bỏ future của nó, mỗi lần muộn hơn một chút.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lenh_chet_giua_chung_tra_file_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut files = Vec::new();
        for late in 0..24 {
            let file = upload(&app, "ada", "image/png", PNG).await;
            let add = send(&app, "ada", "POST", "/documents", "*", Some(paper(Some(&file))));
            if tokio::time::timeout(Wait::from_millis(late), add).await.is_err() {
                files.push(file);
            }
        }
        // Câu lệnh đã gửi tới database trước khi bỏ thì vẫn chạy nốt.
        tokio::time::sleep(Wait::from_millis(200)).await;
        app.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        let papers = ok(&app, "GET", "/documents?limit=100", None).await;
        let kept: Vec<&str> =
            papers.as_array().unwrap().iter().filter_map(|one| one["file_id"].as_str()).collect();
        for file in &files {
            let expected = if kept.contains(&file.as_str()) { 409 } else { 200 };
            assert_eq!(publish(&app, file).await, expected, "file {file}, các tờ giữ {kept:?}");
        }
    })
    .await
    .unwrap();
}

/// Cùng một file ở hai giấy tờ; đổi file rồi đổi lại; bỏ hết, hay xoá tờ cuối, thì người tải lên dùng lại được.
#[tokio::test]
async fn hai_giay_chung_file_va_doi_qua_doi_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let one = upload(&app, "ada", "image/png", PNG).await;
        let two = upload(&app, "ada", "image/png", PNG).await;
        let first = id(&ok(&app, "POST", "/documents", Some(paper(Some(&one)))).await);
        let second = id(&ok(&app, "POST", "/documents", Some(paper(Some(&one)))).await);
        let set = async |paper: &str, file: Value| {
            let uri = format!("/documents/{paper}");
            ok(&app, "PATCH", &uri, Some(json!({"file_id": file}))).await;
        };
        set(&first, json!(two)).await;
        assert_eq!(publish(&app, &one).await, 409, "giấy thứ hai còn giữ");
        assert_eq!(publish(&app, &two).await, 409);
        set(&first, json!(one)).await;
        assert_eq!(publish(&app, &two).await, 200);
        set(&second, Value::Null).await;
        assert_eq!(publish(&app, &one).await, 409, "giấy thứ nhất còn giữ");
        // Các job "thả file" xếp từ những lần đổi trước không được đụng file đang giữ.
        app.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        assert_eq!(attached_to(&app, "catalog.document", &first).await, std::slice::from_ref(&one));
        let uri = format!("/api/v1/catalog/documents/{first}/file");
        let got = app.get(&uri).token("ada").send().await.unwrap();
        assert_eq!(got.body(), PNG);
        set(&first, Value::Null).await;
        assert_eq!(publish(&app, &one).await, 200);
    })
    .await
    .unwrap();
}

/// Hai lệnh cùng lúc đặt hai file khác nhau cho một giấy: file được lưu phải còn gắn và còn khoá, file kia phải được trả.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_lenh_cung_luc_dat_file() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut wrong = Vec::new();
        for round in 0..40_u64 {
            let made = ok(&app, "POST", "/documents", Some(paper(None))).await;
            let uri = format!("/documents/{}", id(&made));
            let one = upload(&app, "ada", "image/png", PNG).await;
            let two = upload(&app, "ada", "image/png", PNG).await;
            let set = |file: &str| Some(json!({"file_id": file}));
            tokio::join!(send(&app, "ada", "PATCH", &uri, "*", set(&one)), async {
                tokio::time::sleep(Wait::from_millis(round % 8)).await;
                send(&app, "ada", "PATCH", &uri, "*", set(&two)).await
            });
            let kept = ok(&app, "GET", &uri, None).await["file_id"].as_str().unwrap().to_owned();
            let full = format!("/api/v1/catalog{uri}/file");
            let got = app.get(&full).token("ada").send().await.unwrap().status_code();
            if !got.is_success() {
                wrong.push(format!("vòng {round}: giấy tờ giữ file mà tải về {got}"));
            }
            let attached = attached_to(&app, "catalog.document", &id(&made)).await;
            for file in [&one, &two] {
                let (mine, locked) = (*file == kept, publish(&app, file).await == 409);
                let linked = attached.contains(file);
                if mine != locked || mine != linked {
                    wrong.push(format!(
                        "vòng {round}: được lưu {mine}, bị khoá {locked}, gắn {linked}"
                    ));
                }
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// File vừa là ảnh của sản phẩm vừa thành file giấy tờ: chỉ nhận khi nó không công khai; giấy thả ra rồi thì đặt công khai lại được.
#[tokio::test]
async fn file_vua_la_anh_san_pham() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", simple("Hộp", "HOP")).await;
        let file = upload(&app, "ada", "image/png", PNG).await;
        let images = format!("/products/{}/images", id(&made));
        ok(&app, "PUT", &images, Some(json!({"file_ids": [file]}))).await;
        set_public(&app, &file, true).await;
        let refused = send(&app, "ada", "POST", "/documents", "*", Some(paper(Some(&file)))).await;
        assert_eq!(refused.0.as_u16(), 422);
        set_public(&app, &file, false).await;
        let doc = id(&ok(&app, "POST", "/documents", Some(paper(Some(&file)))).await);
        assert_eq!(publish(&app, &file).await, 409);
        ok(&app, "PATCH", &format!("/documents/{doc}"), Some(json!({"file_id": null}))).await;
        settle(&app).await;
        let attached = attached_to(&app, "catalog.product", &id(&made)).await;
        assert_eq!(attached, std::slice::from_ref(&file));
        assert_eq!(publish(&app, &file).await, 200);
    })
    .await
    .unwrap();
}

/// Giấy đã xác nhận không ghi ai đứng tên mà bản quét có tên người: thôi dùng rồi, người đó đòi xoá thì bản quét xoá được.
#[tokio::test]
async fn giay_khong_ghi_ten_van_tha_ban_quet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let file = upload(&app, "ada", "image/png", PNG).await;
        let uri = format!(
            "/documents/{}",
            id(&ok(&app, "POST", "/documents", Some(paper(Some(&file)))).await)
        );
        ok(&app, "POST", &format!("{uri}/confirm"), None).await;
        let delete = async || {
            let answer = app.delete(&format!("/api/v1/files/{file}")).token("ada").send().await;
            answer.unwrap().status_code().as_u16()
        };
        let erase = async || {
            let why = Some(json!({"erase_reason": "Yêu cầu số 5"}));
            ok(&app, "POST", &format!("{uri}/erase-holder"), why).await["erased"].clone()
        };
        // Giấy còn dùng: tên người chưa xoá được, bản quét cũng vậy.
        assert_eq!(erase().await, 0);
        settle(&app).await;
        assert_eq!(delete().await, 409);
        ok(&app, "POST", &format!("{uri}/withdraw"), None).await;
        app.clock().advance(Duration::from_hours(2));
        settle(&app).await;
        assert_eq!(erase().await, 0);
        settle(&app).await;
        assert!(delete().await < 300);
    })
    .await
    .unwrap();
}
