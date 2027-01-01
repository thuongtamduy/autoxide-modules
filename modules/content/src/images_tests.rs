//! Test ảnh công khai (C13b, `images.rs`) với module `files` thật của core: đăng bài đòi mọi ảnh (thân bài, chia sẻ, đại
//! diện) đang công khai, người đăng không cần quyền trên file; endpoint công khai trả địa chỉ tải được ngay và thôi trả
//! khi file thôi công khai; lịch đăng; ảnh đổi giữa lúc kiểm và lúc đăng; số câu SQL; cách ly khách. Chạy trên cả SQLite
//! và PostgreSQL.

use autoxide_kernel::access::Principal;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{call, made};
use crate::publish::Action;
use crate::schedules_tests::{at, entry, later, schedule, service, stored, uuid};
use crate::seo_tests::{PNG, new_post, put_seo, upload};

const ADA: u128 = 0xada;
const EDITOR: [&str; 8] = [
    "content.read",
    "content.write",
    "content.manage",
    "content.publish",
    "content.placements.manage",
    "files.upload",
    "files.share",
    "files.share_permanent",
];

/// `ada`: soạn, đăng, tải file và công khai file; `pat`: chỉ đọc và đăng bài, không quyền nào trên file; `cam`: viết, không
/// đăng.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &EDITOR)
        .user("pat", 0x9a7, &["content.read", "content.publish"])
        .user("cam", 0xca3, &["content.read", "content.write"])
        .publish_users()
        .module(autoxide_files::module())
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

pub(crate) async fn image(app: &TestApp, name: &str) -> String {
    upload(app, "ada", name, "image/png", PNG).await
}

/// Công khai (`PUT`) hay thôi công khai (`DELETE`) file `id`.
pub(crate) async fn set_public(app: &TestApp, token: &str, id: &str, public: bool) {
    let uri = format!("/api/v1/files/{id}/public");
    let request = if public { app.put(&uri) } else { app.delete(&uri) };
    let answer = request.token(token).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// Đăng mục `id` bằng `token`; trả (mã, thân).
pub(crate) async fn publish(app: &TestApp, token: &str, id: &str) -> (StatusCode, Value) {
    let uri = format!("/api/v1/content/entries/{id}/publish");
    let answer = app.post(&uri).token(token).header("if-match", "*").send().await.unwrap();
    (answer.status_code(), answer.json())
}

pub(crate) async fn set_seo(app: &TestApp, id: &str, og: Option<&str>, featured: Option<&str>) {
    let body = json!({"og_file_id": og, "featured_file_id": featured});
    let (status, answer, _) = put_seo(app, "ada", id, "*", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

pub(crate) async fn set_body(app: &TestApp, token: &str, id: &str, images: &[&str]) {
    let nodes: Vec<Value> = images
        .iter()
        .map(|file| json!({"type": "image", "attrs": {"fileId": file, "alt": "Ảnh"}}))
        .collect();
    // Một ảnh nằm sâu trong trích dẫn: phải được tìm thấy như ảnh ở ngoài.
    let body = json!({"type": "doc", "content": [{"type": "blockquote", "content": nodes}]});
    let answer = app
        .patch(&format!("/api/v1/content/entries/{id}"))
        .token(token)
        .header("if-match", "*")
        .json(json!({"body": body}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

pub(crate) async fn public(app: &TestApp, uri: &str) -> Value {
    let answer = app.get(&format!("/api/v1/content/public{uri}")).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{uri}: {}", answer.json());
    answer.json()["data"].clone()
}

/// Địa chỉ `url` tải được khi không đăng nhập.
pub(crate) async fn downloads(app: &TestApp, url: &Value) -> bool {
    let answer = app.get(url.as_str().unwrap()).send().await.unwrap();
    answer.status_code() == StatusCode::OK && answer.header("content-type") == "image/png"
}

/// Còn ảnh chưa công khai thì không đăng được, lỗi nêu đúng ảnh đó; công khai rồi thì người chỉ có quyền đăng (không quyền
/// nào trên file) đăng được. Endpoint công khai trả địa chỉ của từng ảnh, tải được khi không đăng nhập; file thôi công
/// khai thì địa chỉ biến mất, ID còn.
#[tokio::test]
async fn dang_doi_anh_cong_khai_va_tra_dia_chi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, _) = new_post(&app, "ada", "Có ảnh").await;
        let (og, featured, inside) = (
            image(&app, "og.png").await,
            image(&app, "dai-dien.png").await,
            image(&app, "than.png").await,
        );
        set_seo(&app, &id, Some(&og), Some(&featured)).await;
        set_body(&app, "ada", &id, &[&inside, &inside]).await;

        let (status, problem) = publish(&app, "pat", &id).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.image_not_public");
        for file in [&og, &featured, &inside] {
            assert!(problem["detail"].as_str().unwrap().contains(file), "{problem}");
        }
        // Từng ảnh một: còn thiếu ảnh nào nêu đúng ảnh đó.
        set_public(&app, "ada", &og, true).await;
        set_public(&app, "ada", &featured, true).await;
        let (status, problem) = publish(&app, "pat", &id).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains(&inside) && !detail.contains(&og), "{detail}");
        set_public(&app, "ada", &inside, true).await;
        let (status, answer) = publish(&app, "pat", &id).await;
        assert_eq!(status, StatusCode::OK, "{answer}");

        let resolve = "/resolve?locale=vi&path=/bai-viet/co-anh";
        let shown = public(&app, resolve).await["entry"].clone();
        assert_eq!(shown["seo"]["og_file_id"], json!(og));
        assert_eq!(
            shown["body_images"].as_array().unwrap().len(),
            1,
            "ảnh lặp chỉ liệt kê một lần"
        );
        assert_eq!(shown["body_images"][0]["file_id"], json!(inside));
        for url in [
            &shown["seo"]["og_image_url"],
            &shown["seo"]["featured_image_url"],
            &shown["body_images"][0]["url"],
        ] {
            assert!(downloads(&app, url).await, "{url}");
        }
        let listed = public(&app, "/entries?locale=vi").await;
        assert_eq!(listed[0]["featured_file_id"], json!(featured));
        assert_eq!(listed[0]["featured_image_url"], shown["seo"]["featured_image_url"]);

        // Thôi công khai sau khi đăng: bài vẫn đăng, ID còn, địa chỉ không còn (và không tải được).
        set_public(&app, "ada", &featured, false).await;
        set_public(&app, "ada", &inside, false).await;
        let after = public(&app, resolve).await["entry"].clone();
        assert_eq!(after["seo"]["featured_file_id"], json!(featured));
        assert_eq!(after["seo"]["featured_image_url"], Value::Null);
        assert_eq!(after["seo"]["og_image_url"], shown["seo"]["og_image_url"]);
        assert_eq!(after["body_images"], json!([]));
        assert_eq!(public(&app, "/entries?locale=vi").await[0]["featured_image_url"], Value::Null);
        assert!(!downloads(&app, &shown["seo"]["featured_image_url"]).await);
        // Đăng lại thì đòi như lần đầu; gỡ bài thì không.
        assert_eq!(publish(&app, "ada", &id).await.0, StatusCode::CONFLICT);
        let uri = format!("/api/v1/content/entries/{id}/unpublish");
        let down = app.post(&uri).token("pat").header("if-match", "*").send().await.unwrap();
        assert_eq!(down.status_code(), StatusCode::OK, "{}", down.json());
    })
    .await
    .unwrap();
}

/// Người không có quyền đăng nhận lỗi quyền, không phải lỗi ảnh (không lộ bài có ảnh gì). ID bịa trong thân bài cũng là
/// "không công khai".
#[tokio::test]
async fn loi_quyen_truoc_loi_anh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, _) = new_post(&app, "ada", "Quyền").await;
        let made_up = Uuid::now_v7().to_string();
        set_body(&app, "cam", &id, &[&made_up]).await;
        let (status, problem) = publish(&app, "cam", &id).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!problem.to_string().contains(&made_up), "{problem}");
        // Quyền ở nút khác, hay bài không có: cũng không nói gì về ảnh.
        let (status, problem) = publish(&app, "ada", &Uuid::now_v7().to_string()).await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::NOT_FOUND, &json!("content.entry_not_found"))
        );
        let (status, problem) = publish(&app, "ada", &id).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(problem["detail"].as_str().unwrap().contains(&made_up), "{problem}");
    })
    .await
    .unwrap();
}

/// Ảnh mới chen vào bản nháp giữa lúc hỏi `files` và lúc khoá mục (người đăng gửi `If-Match: *`): 412, không đăng ảnh chưa
/// kiểm.
#[tokio::test]
async fn anh_doi_giua_luc_kiem_va_luc_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "ada", "Tranh nhau").await;
        let service = service(&app);
        let service = std::sync::Arc::into_inner(service)
            .unwrap()
            .with_files(app.api::<dyn autoxide_files::api::Files>());
        let checked = service.images_for(&tenant, uuid(&id), Action::Publish).await.unwrap();
        set_body(&app, "cam", &id, &[&image(&app, "chen.png").await]).await;
        let ada = Principal::new(Uuid::from_u128(ADA), EDITOR.map(str::to_owned));
        let write = tenant.db().begin_write().await.unwrap();
        let error = service
            .change_status_in(&write, &tenant, &ada, uuid(&id), Action::Publish, None, &checked)
            .await
            .unwrap_err();
        write.rollback().await.unwrap();
        assert_eq!(error.code(), "precondition_failed");
        assert_eq!(entry(&tenant, &id).await.status, "draft");
    })
    .await
    .unwrap();
}

/// Lịch đăng kiểm ảnh đúng lúc chạy: ảnh thôi công khai sau khi hẹn thì lịch hỏng với mã rõ ràng, bài không lên.
#[tokio::test]
async fn lich_dang_kiem_anh_luc_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let mut made = Vec::new();
        for (name, keep) in [("Còn", true), ("Mất", false)] {
            let (id, _) = new_post(&app, "ada", name).await;
            let file = image(&app, "anh.png").await;
            set_seo(&app, &id, None, Some(&file)).await;
            set_public(&app, "ada", &file, true).await;
            let body = json!({"action": "publish", "run_at": at(30)});
            let (status, created) = schedule(&app, "pat", &id, Some("*"), body).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            if !keep {
                set_public(&app, "ada", &file, false).await;
            }
            made.push((id, created["data"]["id"].as_str().unwrap().to_owned()));
        }
        later(&app, 31).await;
        assert_eq!(stored(&tenant, &made[0].1).await.status, "done");
        assert_eq!(entry(&tenant, &made[0].0).await.status, "published");
        let failed = stored(&tenant, &made[1].1).await;
        assert_eq!(failed.error_code.as_deref(), Some("content.image_not_public"));
        assert_eq!(entry(&tenant, &made[1].0).await.status, "draft");
    })
    .await
    .unwrap();
}

/// Chân dung tác giả và ảnh banner: địa chỉ có khi file công khai, `null` khi không; đặt ảnh chưa công khai vẫn được.
#[tokio::test]
async fn anh_tac_gia_va_banner() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let photo = image(&app, "chan-dung.png").await;
        let made = app
            .post("/api/v1/content/authors")
            .token("ada")
            .json(json!({"name": "Tác giả", "slug": "tac-gia", "photo_file_id": photo}))
            .send()
            .await
            .unwrap();
        assert_eq!(made.status_code(), StatusCode::CREATED, "{}", made.json());
        let (id, _) = new_post(&app, "ada", "Của tác giả").await;
        let set = app
            .put(&format!("/api/v1/content/entries/{id}/authors"))
            .token("ada")
            .header("if-match", "*")
            .json(json!({"author_ids": [made.json()["data"]["id"]]}))
            .send()
            .await
            .unwrap();
        assert_eq!(set.status_code(), StatusCode::OK, "{}", set.json());
        assert_eq!(publish(&app, "ada", &id).await.0, StatusCode::OK);
        let picture = image(&app, "banner.png").await;
        crate::banners_tests::placement(&app, "ada", "home.hero", "Trang chủ").await;
        let body = json!({"title": "B", "image_file_id": picture});
        crate::banners_tests::banner(&app, "ada", "home.hero", body).await;

        let (author, place) = ("/authors/tac-gia?locale=vi", "/placements/home.hero?locale=vi");
        for shown in [false, true, false] {
            set_public(&app, "ada", &photo, shown).await;
            set_public(&app, "ada", &picture, shown).await;
            let page = public(&app, author).await;
            assert_eq!(page["author"]["photo_file_id"], json!(photo));
            assert_eq!(page["entries"][0]["authors"][0]["photo_url"], page["author"]["photo_url"]);
            let banner = public(&app, place).await["banners"][0].clone();
            assert_eq!(banner["image_file_id"], json!(picture));
            for url in [&page["author"]["photo_url"], &banner["image_url"]] {
                assert_eq!(url.is_string(), shown, "{url}");
                assert!(!shown || downloads(&app, url).await);
            }
        }
    })
    .await
    .unwrap();
}

/// Không N+1: danh sách công khai tốn thêm đúng một câu để đổi mọi ID ảnh của trang thành địa chỉ, dù 2 hay 12 bài.
#[tokio::test]
async fn so_truy_van_anh_khong_tang_theo_so_bai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let add = async |index: usize| {
            let (id, _) = new_post(&app, "ada", &format!("Bài {index}")).await;
            let file = image(&app, "anh.png").await;
            set_public(&app, "ada", &file, true).await;
            set_seo(&app, &id, None, Some(&file)).await;
            assert_eq!(publish(&app, "ada", &id).await.0, StatusCode::OK);
        };
        let measure = async |expected: usize| {
            let uri = "/api/v1/content/public/entries?locale=vi&limit=50";
            // Lần đầu nạp cache cài đặt theo khách của core; đo lần sau.
            app.get(uri).send().await.unwrap();
            let (answer, statements) = app.statements(app.get(uri).send()).await;
            let answer = answer.unwrap().json();
            let rows = answer["data"].as_array().unwrap();
            assert_eq!(rows.len(), expected);
            assert!(rows.iter().all(|row| row["featured_image_url"].is_string()), "{answer}");
            let files = statements.iter().filter(|sql| sql.contains("files_file")).count();
            assert_eq!(files, 1, "{statements:#?}");
            statements.len()
        };
        for index in 0..2 {
            add(index).await;
        }
        let few = measure(2).await;
        for index in 2..12 {
            add(index).await;
        }
        assert_eq!(measure(12).await, few, "số câu SQL tăng theo số bài (N+1)");
    })
    .await
    .unwrap();
}

/// File công khai của khách khác đặt vào thân bài: không phải ảnh công khai của khách này — không đăng được, không lộ địa
/// chỉ.
#[tokio::test]
async fn anh_cong_khai_cua_khach_khac_khong_dung_duoc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("neighbour")
            .tenant("own")
            .user_in("shared", "token-shared", ADA, &EDITOR)
            .user_in("neighbour", "token-neighbour", ADA, &EDITOR)
            .user_in("own", "token-own", ADA, &EDITOR)
            .module(autoxide_files::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let theirs = upload(&app, "token-shared", "a.png", "image/png", PNG).await;
        set_public(&app, "token-shared", &theirs, true).await;
        for (token, expected) in [
            ("token-shared", StatusCode::OK),
            ("token-neighbour", StatusCode::CONFLICT),
            ("token-own", StatusCode::CONFLICT),
        ] {
            let (id, _) = new_post(&app, token, "Mượn ảnh").await;
            set_body(&app, token, &id, &[&theirs]).await;
            let (status, answer) = publish(&app, token, &id).await;
            assert_eq!(status, expected, "{token}: {answer}");
        }
    })
    .await
    .unwrap();
}

/// Ảnh PNG xám `width` × `height`, dựng tay (khối nén "để nguyên"): đủ lớn để `files` làm ảnh thu nhỏ.
pub(crate) fn picture(width: u32, height: u32) -> Vec<u8> {
    let crc = |bytes: &[u8]| {
        !bytes.iter().fold(!0u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 }
            })
        })
    };
    let chunk = |kind: &[u8], data: &[u8]| {
        let body = [kind, data].concat();
        let (size, sum) = ((data.len() as u32).to_be_bytes(), crc(&body).to_be_bytes());
        [&size[..], &body, &sum].concat()
    };
    let raw: Vec<u8> =
        (0..height).flat_map(|_| std::iter::once(0).chain((0..width).map(|x| x as u8))).collect();
    let mut packed = vec![0x78, 0x01];
    let blocks = raw.chunks(0xFFFF);
    let last = blocks.len() - 1;
    for (at, block) in blocks.enumerate() {
        let size = block.len() as u16;
        packed.push(u8::from(at == last));
        packed.extend([size.to_le_bytes(), (!size).to_le_bytes()].concat());
        packed.extend(block);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), byte| {
        let a = (a + u32::from(*byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    packed.extend(((b << 16) | a).to_be_bytes());
    let head = [&width.to_be_bytes()[..], &height.to_be_bytes(), &[8, 0, 0, 0, 0]].concat();
    let signature = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n'];
    [&signature[..], &chunk(b"IHDR", &head), &chunk(b"IDAT", &packed), &chunk(b"IEND", &[])]
        .concat()
}

/// Mọi chỗ công khai trả ảnh kèm rộng, cao và các cỡ nhỏ hơn đang có, từ hẹp tới rộng, cỡ nào cũng tải được; không thêm câu SQL theo
/// số ảnh. Ảnh chưa xử lý xong: chỉ địa chỉ.
#[tokio::test]
async fn anh_cong_khai_kem_cac_co() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, _) = new_post(&app, "ada", "Nhiều cỡ").await;
        let big = upload(&app, "ada", "to.png", "image/png", &picture(600, 400)).await;
        set_public(&app, "ada", &big, true).await;
        set_seo(&app, &id, Some(&big), Some(&big)).await;
        set_body(&app, "ada", &id, &[&big]).await;
        let author = json!({"name": "An", "slug": "an", "photo_file_id": big});
        let author = made(&app, "/authors", "ada", author).await["id"].clone();
        let uri = format!("/entries/{id}/authors");
        call(&app, "PUT", &uri, "ada", Some(json!({"author_ids": [author]}))).await;
        made(&app, "/placements", "ada", json!({"key": "home.hero", "name": "Đầu trang"})).await;
        let banner = json!({"title": "Lớn", "locale": "vi", "image_file_id": big});
        made(&app, "/placements/home.hero/banners", "ada", banner).await;
        let term =
            json!({"kind": "tag", "translations": [{"locale": "vi", "name": "T", "slug": "t"}]});
        let term = made(&app, "/terms", "ada", term).await["id"].clone();
        let term = term.as_str().unwrap();
        call(
            &app,
            "PUT",
            &format!("/entries/{id}/terms"),
            "ada",
            Some(json!({"term_ids": [term]})),
        )
        .await;
        call(
            &app,
            "PUT",
            &format!("/terms/{term}/seo/vi"),
            "ada",
            Some(json!({"og_file_id": big})),
        )
        .await;
        assert_eq!(publish(&app, "ada", &id).await.0, StatusCode::OK);

        let resolve = "/resolve?locale=vi&path=/bai-viet/nhieu-co";
        let all = async || {
            let entry = public(&app, resolve).await["entry"].clone();
            let list = public(&app, "/entries?locale=vi").await[0].clone();
            let banner =
                public(&app, "/placements/home.hero?locale=vi").await["banners"][0].clone();
            let term = public(&app, "/terms/tag/t?locale=vi").await["term"]["seo"].clone();
            [
                entry["body_images"][0].clone(),
                entry["seo"]["og_image"].clone(),
                entry["seo"]["featured_image"].clone(),
                entry["authors"][0]["photo"].clone(),
                list["featured_image"].clone(),
                list["authors"][0]["photo"].clone(),
                banner["image"].clone(),
                banner["mobile_image"].clone(),
                term["og_image"].clone(),
            ]
        };
        // Vừa tải lên: đã biết rộng, cao; các cỡ nhỏ thì chờ job dựng.
        for image in all().await {
            assert!(image["url"].is_string(), "{image}");
            assert_eq!((&image["width"], &image["height"]), (&json!(600), &json!(400)), "{image}");
            assert_eq!(image["sizes"], json!([]), "{image}");
        }
        let (_, before) =
            app.statements(app.get(&format!("/api/v1/content/public{resolve}")).send()).await;
        while app.run_jobs().await.unwrap() > 0 {}
        for image in all().await {
            assert_eq!((&image["width"], &image["height"]), (&json!(600), &json!(400)), "{image}");
            let sizes = image["sizes"].as_array().unwrap();
            let widths: Vec<u64> =
                sizes.iter().map(|size| size["width"].as_u64().unwrap()).collect();
            assert!(
                !widths.is_empty() && widths.is_sorted() && widths.iter().all(|width| *width < 600),
                "{image}"
            );
            for size in sizes {
                let answer = app.get(size["url"].as_str().unwrap()).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{size}");
                assert!(size["height"].as_u64().unwrap() > 0);
            }
        }
        let (_, after) =
            app.statements(app.get(&format!("/api/v1/content/public{resolve}")).send()).await;
        assert_eq!(before.len(), after.len(), "số câu không theo số cỡ: {after:?}");
    })
    .await
    .unwrap();
}
