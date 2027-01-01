//! Ảnh gửi cho AI: trần, ảnh nào được gửi, kho file hỏng, ảnh thôi công khai.

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::access::Principal;
use autoxide_kernel::time::Duration;

use super::ai_kit::*;
use super::*;

#[tokio::test]
async fn anh_co_tran_va_chi_gui_khi_anh_doi() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        let id = stage.shelf.put(&stage.tenant, root(&stage.app), "Bình giữ nhiệt");
        let files: Vec<Uuid> = (0..5).map(|_| Uuid::now_v7()).collect();
        let key = format!("shop.item:{id}");
        {
            let mut drawer = stage.drawer.0.lock().unwrap();
            // Ảnh quá lớn, ảnh lạ kiểu, ảnh gắn dưới khoá khác, ảnh thứ tư: không gửi.
            drawer.push((key.clone(), files[0], "image/jpeg", vec![2; 4 * 1024 * 1024 + 1]));
            drawer.push((key.clone(), files[1], "image/avif", vec![1]));
            drawer.push(("shop.cover".to_owned() + &key[9..], files[2], "image/png", vec![1, 9]));
            drawer.push((key.clone(), files[3], "image/png", vec![1]));
        }
        stage.shelf.edit(&stage.tenant, id, |record| {
            for file in &files[..2] {
                record.picture("photo", *file);
            }
            record.picture_held_by("photo", files[2], "shop.cover");
            record.picture("photo", files[3]);
        });
        // Chỉ bật chữ: không ảnh nào được đọc hay gửi.
        stage.turn_on(json!({})).await;
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!((calls.len(), calls[0].images), (1, 0));
        // Thêm ảnh: gửi đúng phần ảnh, không gửi lại chữ.
        stage.turn_on(json!({"pictures": true})).await;
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!((calls.len(), calls[0].images), (1, 1));
        assert!(!calls[0].data.contains("Bình"));
        let item = only(&stage.app).await;
        assert_eq!(item["ai_matches"][0]["picture_file_id"], json!(files[2]));
        assert_eq!(item["ai_matches"][0]["excerpt"], Value::Null);
        // Sửa chữ: không gửi lại ảnh, kết luận về ảnh vẫn còn.
        stage.shelf.edit(&stage.tenant, id, |record| {
            record.texts.clear();
            record.text("name", Some("vi"), "Bình nước");
        });
        saved(&stage.tenant, id).await;
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!((calls.len(), calls[0].images), (1, 0));
        assert_eq!(only(&stage.app).await["id"], item["id"]);
        // Bỏ ảnh đó: mục đóng ngay.
        stage.shelf.edit(&stage.tenant, id, |record| record.pictures.clear());
        saved(&stage.tenant, id).await;
        settle(&stage.app).await;
        assert_eq!(titles(&stage.app, "ada", "").await, Vec::<String>::new());
        stage.wait(Duration::from_secs(31)).await;
        assert!(stage.robot.take().is_empty(), "không còn ảnh thì không có gì để hỏi");

        // Ảnh đang chờ quét virus: quay lại sau, không tính là đã xem.
        let late = Uuid::now_v7();
        stage.drawer.0.lock().unwrap().push((key.clone(), late, "pending", vec![1]));
        stage.shelf.edit(&stage.tenant, id, |record| record.picture("photo", late));
        saved(&stage.tenant, id).await;
        stage.wait(Duration::from_secs(31)).await;
        assert!(stage.robot.take().is_empty());
        stage.drawer.0.lock().unwrap().last_mut().unwrap().2 = "image/webp";
        stage.wait(Duration::from_mins(6)).await;
        assert_eq!(stage.robot.take().len(), 1);
        assert_eq!(only(&stage.app).await["ai_matches"][0]["picture_file_id"], json!(late));

        // Kho file hỏng: thử lại sau chứ không coi ảnh là đã xem.
        let lost = Uuid::now_v7();
        stage.drawer.0.lock().unwrap().push((key.clone(), lost, "broken", vec![1]));
        stage.shelf.edit(&stage.tenant, id, |record| {
            record.pictures.clear();
            record.picture("photo", lost);
        });
        saved(&stage.tenant, id).await;
        stage.wait(Duration::from_secs(31)).await;
        assert!(stage.robot.take().is_empty());
        stage.drawer.0.lock().unwrap().last_mut().unwrap().2 = "image/png";
        stage.wait(Duration::from_hours(2)).await;
        assert_eq!(only(&stage.app).await["ai_matches"][0]["picture_file_id"], json!(lost));
        stage.robot.take();

        // File hỏng hẳn: phần chữ vẫn được xem, ở lần thử cuối.
        let dead = Uuid::now_v7();
        stage.drawer.0.lock().unwrap().push((key.clone(), dead, "broken", vec![1]));
        stage.shelf.edit(&stage.tenant, id, |record| {
            record.pictures.clear();
            record.picture("photo", dead);
            record.texts.clear();
            record.text("name", Some("vi"), "Chữ XẤU");
        });
        saved(&stage.tenant, id).await;
        stage.wait(Duration::from_secs(31)).await;
        for _ in 0..3 {
            stage.wait(Duration::from_hours(3)).await;
        }
        let calls = stage.robot.take();
        assert_eq!((calls.len(), calls[0].images), (1, 0));
        assert_eq!(only(&stage.app).await["ai_matches"][0]["excerpt"], json!("Chữ XẤU"));
    })
    .await
    .unwrap();
}

/// Ảnh mà file của nó chưa công khai thì website không hiện, nên cũng không gửi; công khai rồi thì lượt xét sau gửi.
#[tokio::test]
async fn anh_chua_cong_khai_thi_khong_gui() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        let id = stage.shelf.put(&stage.tenant, root(&stage.app), "Bình giữ nhiệt");
        let (open, private) = (Uuid::now_v7(), Uuid::now_v7());
        let key = format!("shop.item:{id}");
        for file in [open, private] {
            let sheet = (key.clone(), file, "image/png", vec![1]);
            stage.drawer.0.lock().unwrap().push(sheet);
        }
        stage.drawer.1.lock().unwrap().push(private);
        stage.shelf.edit(&stage.tenant, id, |record| {
            record.picture("photo", private);
            record.picture("photo", open);
        });
        stage.turn_on(json!({"pictures": true})).await;
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!((calls.len(), calls[0].images), (1, 1));
        // Xem xong là hết việc: ảnh chưa công khai không làm bản ghi tự xếp hàng lại.
        for _ in 0..2 {
            assert!(stage.checks().await.iter().all(|row| row.due_at.is_none()));
            stage.wait(Duration::from_secs(31)).await;
            assert!(stage.robot.take().is_empty());
        }
        stage.drawer.1.lock().unwrap().clear();
        saved(&stage.tenant, id).await;
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!((calls.len(), calls[0].images), (1, 2));
    })
    .await
    .unwrap();
}

/// Ảnh thôi công khai trong lúc đang được đọc để gửi: không gửi nó, và lượt sau vẫn xem phần còn lại của bản ghi.
#[tokio::test]
async fn anh_vua_thoi_cong_khai_thi_khong_gui() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        let id = stage.shelf.put(&stage.tenant, root(&stage.app), "Bình giữ nhiệt");
        let (open, closing) = (Uuid::now_v7(), Uuid::now_v7());
        let key = format!("shop.item:{id}");
        for (file, byte) in [(open, 1), (closing, 2)] {
            let sheet = (key.clone(), file, "image/png", vec![byte]);
            stage.drawer.0.lock().unwrap().push(sheet);
            stage.shelf.edit(&stage.tenant, id, |record| record.picture("photo", file));
        }
        *stage.drawer.2.lock().unwrap() = Some(closing);
        stage.turn_on(json!({"pictures": true})).await;
        stage.wait(Duration::from_secs(31)).await;
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!(calls.iter().map(|call| call.images).collect::<Vec<_>>(), [1]);
        assert!(stage.checks().await.iter().all(|row| row.due_at.is_none()));
    })
    .await
    .unwrap();
}

/// Ảnh mà `files` không bao giờ đưa ra được (không bỏ được thông tin kèm trong ảnh): bỏ qua ảnh đó ngay, phần chữ được xem ở lần đầu.
#[tokio::test]
async fn anh_khong_dua_ra_duoc_thi_bo_qua() {
    TestDatabase::run(async |test| {
        let stage = stage(test).await;
        let id = stage.shelf.put(&stage.tenant, root(&stage.app), "Chữ XẤU");
        let sealed = Uuid::now_v7();
        let key = format!("shop.item:{id}");
        stage.drawer.0.lock().unwrap().push((key, sealed, "sealed", vec![1]));
        stage.shelf.edit(&stage.tenant, id, |record| record.picture("photo", sealed));
        stage.turn_on(json!({"pictures": true})).await;
        stage.wait(Duration::from_secs(31)).await;
        let calls = stage.robot.take();
        assert_eq!((calls.len(), calls[0].images), (1, 0));
        assert_eq!(only(&stage.app).await["ai_matches"][0]["excerpt"], json!("Chữ XẤU"));
    })
    .await
    .unwrap();
}

/// Một khối của PNG, kèm mã kiểm của nó.
fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let body = [kind, data].concat();
    let mut sum = u32::MAX;
    for byte in &body {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = if sum & 1 == 1 { (sum >> 1) ^ 0xEDB8_8320 } else { sum >> 1 };
        }
    }
    [&u32::try_from(data.len()).unwrap().to_be_bytes()[..], &body, &(!sum).to_be_bytes()].concat()
}

/// Với module `files` thật: ảnh người bán tải lên ra ngoài mà không kèm nơi chụp, dù người gắn ảnh là chủ file; file không gắn vào bản ghi
/// thì không mở được, dù nó công khai và cùng chủ.
#[tokio::test]
async fn anh_ra_ngoai_khong_kem_noi_chup() {
    const PLACE: &[u8] = b"NOI-CHUP 21.0285N 105.8542E";
    TestDatabase::run(async |test| {
        let (shelf, robot) = (Arc::new(Shelf::default()), Arc::new(Robot::default()));
        let mut names = ALL.to_vec();
        names.extend(["files.upload", "files.share", "files.share_permanent"]);
        let app = TestApp::builder(test)
            .user("ada", 0xada, &names)
            .module(autoxide_files::module())
            .module(Shop(shelf.clone()))
            .module(crate::module_with(robot.clone()))
            .build()
            .await
            .unwrap();
        // PNG 1×1 có thêm một khối chữ ghi nơi chụp; `colour` (kiểu màu) để hai ảnh khác nhau ở phần không bị bỏ.
        let png = |colour: u8| {
            [
                b"\x89PNG\r\n\x1a\n".to_vec(),
                chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, colour, 0, 0, 0]),
                chunk(b"tEXt", &[b"Comment\0", PLACE].concat()),
                chunk(b"IDAT", &[0x78, 0x9C, 0x63, 0, 1, 0, 0, 5, 0, 1]),
                chunk(b"IEND", b""),
            ]
            .concat()
        };
        let mut files = Vec::new();
        for image in [png(6), png(4)] {
            let start = json!({"name": "a.png", "content_type": "image/png", "size": image.len()});
            let started = app.post("/api/v1/files/uploads").token("ada").json(start).send().await;
            let uri = format!("/api/v1/files/uploads/{}", id_of(&started.unwrap().json()["data"]));
            let parts = app.get(&format!("{uri}/parts")).token("ada").send().await.unwrap().json();
            let target = parts["data"][0]["target"]["url"].as_str().unwrap();
            app.put(target).bytes(image.clone()).send().await.unwrap();
            let done = app.post(&format!("{uri}/complete")).token("ada").send().await.unwrap();
            let file: Uuid = id_of(&done.json()["data"]).parse().unwrap();
            let public = app.put(&format!("/api/v1/files/{file}/public")).token("ada").send().await;
            assert!(public.unwrap().status_code().is_success());
            files.push(file);
        }
        // File thứ hai cũng công khai, nhưng không gắn vào bản ghi.
        let (file, stray) = (files[0], files[1]);

        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Bình giữ nhiệt");
        let ada = Principal::new(Uuid::from_u128(0xada), ["files.upload".to_owned()]);
        let key = RecordKey::new("shop.item", id).unwrap();
        let attachments = app.api::<dyn Attachments>().unwrap();
        attachments.attach(&tenant, &ada, &key, file).await.unwrap();
        shelf.edit(&tenant, id, |record| {
            record.picture("photo", stray);
            record.picture("photo", file);
        });
        let turned = settings(json!({"pictures": true}));
        ok(&app, "ada", "PUT", "/ai", Some(turned)).await;
        settle(&app).await;
        app.clock().advance(Duration::from_secs(31));
        settle(&app).await;

        let holds = |bytes: &[u8]| bytes.windows(PLACE.len()).any(|part| part == PLACE);
        assert!(holds(&png(6)));
        let calls = robot.take();
        let sent: Vec<&Vec<u8>> = calls.iter().flat_map(|call| &call.pictures).collect();
        assert_eq!(sent.len(), 1, "chỉ ảnh gắn vào bản ghi: {calls:?}");
        assert!(sent[0].starts_with(b"\x89PNG"));
        assert_eq!(sent[0][25], 6, "ảnh đi ra là ảnh gắn vào bản ghi");
        assert!(!holds(sent[0]), "nơi chụp đi ra ngoài cùng ảnh");
    })
    .await
    .unwrap();
}

fn id_of(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}
