//! Đóng / mở ảnh theo bản ghi (`closing.rs`) với module `files` thật: bài lưu trữ, bị ẩn, bị xoá, tác giả và banner bị xoá thì ảnh
//! không còn tải được bằng địa chỉ cũ; khôi phục thì tải được lại; ảnh nơi khác còn dùng thì ở lại. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::event::Actor;
use autoxide_kernel::job::JobQueue;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::closing::{Closer, SettleFiles};
use crate::images_tests::{downloads, image, public, publish, set_body, set_public, set_seo};
use crate::org_tests::{ALL, call, id, made};
use crate::restrictions_public_tests::{complaint, lift, restrict};
use crate::schedules_tests::{at, entry, later, uuid};
use crate::seo_tests::{PNG, new_post, upload};
use crate::support_tests::{SqlQueries as _, deliver};

const FILES: [&str; 3] = ["files.upload", "files.share", "files.share_permanent"];

/// `ada`: mọi quyền của module, tải và công khai file; `eve`: y như vậy, là người khác; `cam`: mọi quyền của module, không quyền nào
/// của `files`.
async fn app(test: &TestDatabase) -> TestApp {
    let editor = [ALL.as_slice(), &FILES].concat();
    TestApp::builder(test)
        .user("ada", 0xada, &editor)
        .user("eve", 0xe7e, &editor)
        .user("cam", 0xca3, &ALL)
        .publish_users()
        .module(autoxide_files::module())
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Ảnh của `ada`, đã công khai: (id, địa chỉ).
async fn shown(app: &TestApp, name: &str) -> (String, Value) {
    let file = image(app, name).await;
    set_public(app, "ada", &file, true).await;
    let address = address(app, &file).await.expect("vừa công khai");
    (file, address)
}

/// Địa chỉ công khai của file, `None` khi không công khai.
async fn address(app: &TestApp, file: &str) -> Option<Value> {
    let files = app.api::<dyn autoxide_files::api::Files>().unwrap();
    let mut found = files.public_files(&app.default_tenant(), &[uuid(file)]).await.unwrap();
    found.remove(&uuid(file)).map(|file| json!(file.url))
}

/// Bài đang đăng có ảnh trong thân bài, ảnh chia sẻ, ảnh đại diện.
async fn illustrated(
    app: &TestApp,
    title: &str,
    body: &[&str],
    og: &str,
    featured: &str,
) -> String {
    let (post, _) = new_post(app, "ada", title).await;
    set_seo(app, &post, Some(og), Some(featured)).await;
    set_body(app, "ada", &post, body).await;
    let (status, answer) = publish(app, "ada", &post).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    post
}

async fn act(app: &TestApp, post: &str, action: &str) -> (StatusCode, Value) {
    call(app, "POST", &format!("/entries/{post}/{action}"), "ada", None).await
}

async fn done(app: &TestApp, post: &str, action: &str) {
    let (status, answer) = act(app, post, action).await;
    assert_eq!(status, StatusCode::OK, "{action}: {answer}");
}

/// Ảnh nào trong `images` tải được.
async fn open(app: &TestApp, images: &[&(String, Value)]) -> Vec<bool> {
    let mut all = Vec::new();
    for (_, address) in images {
        all.push(downloads(app, address).await);
    }
    all
}

/// Cho mọi event và job đang chờ chạy: kết quả phải y như ngay sau lệnh.
async fn settle(app: &TestApp) {
    deliver(app).await;
    later(app, 6).await;
}

/// Lưu trữ thì mọi ảnh của bài đóng ngay; khôi phục thì mở lại đúng ảnh trước đó công khai. Gỡ về nháp thì không đóng. Ảnh bài khác
/// còn hiện thì không đóng.
#[tokio::test]
async fn luu_tru_dong_anh_khoi_phuc_mo_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (inside, og, both) = (
            shown(&app, "than.png").await,
            shown(&app, "og.png").await,
            shown(&app, "chung.png").await,
        );
        let post = illustrated(&app, "Một", &[&inside.0, &both.0], &og.0, &inside.0).await;
        let other = illustrated(&app, "Hai", &[&both.0], &both.0, &both.0).await;
        // Bản nháp còn một ảnh riêng tư: khôi phục không được làm nó thành công khai.
        let private = image(&app, "rieng.png").await;
        set_body(&app, "ada", &post, &[&inside.0, &both.0, &private]).await;
        let images = [&inside, &og, &both];

        done(&app, &post, "unpublish").await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [true; 3], "bản nháp giữ ảnh mở để đăng lại");

        done(&app, &post, "archive").await;
        assert_eq!(open(&app, &images).await, [false, false, true], "đóng ngay, không chờ job");
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, false, true]);
        let entry = public(&app, "/resolve?locale=vi&path=/bai-viet/hai").await["entry"].clone();
        assert_eq!(entry["body_images"][0]["url"], both.1);

        // Bài kia cũng lưu trữ: ảnh chung không còn ai hiện. Khôi phục một bài là mở lại ảnh của bài đó.
        done(&app, &other, "archive").await;
        assert_eq!(open(&app, &images).await, [false; 3]);
        done(&app, &other, "unarchive").await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, false, true]);
        done(&app, &post, "unarchive").await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [true; 3]);
        assert_eq!(address(&app, &private).await, None);
        set_public(&app, "ada", &private, true).await;
    })
    .await
    .unwrap();
}

/// Đăng thẳng từ lưu trữ — tay và theo lịch — được dù ảnh đang đóng, và ảnh mở lại. Không đăng được thì ảnh đóng như cũ; ảnh riêng tư mới
/// thêm không bị giữ lại, nên công khai nó rồi đăng được. Người không được đăng không mở được ảnh nào.
#[tokio::test]
async fn dang_thang_tu_luu_tru() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let inside = shown(&app, "than.png").await;
        let post = illustrated(&app, "Kho", &[&inside.0], &inside.0, &inside.0).await;
        done(&app, &post, "archive").await;
        done(&app, &post, "publish").await;
        assert_eq!(open(&app, &[&inside]).await, [true]);
        settle(&app).await;
        assert_eq!(open(&app, &[&inside]).await, [true]);

        done(&app, &post, "archive").await;
        settle(&app).await;
        let private = image(&app, "moi.png").await;
        set_body(&app, "ada", &post, &[&inside.0, &private]).await;
        let (status, problem) = act(&app, &post, "publish").await;
        assert_eq!(
            (status, &problem["code"]),
            (StatusCode::CONFLICT, &json!("content.image_not_public"))
        );
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.contains(&private) && !detail.contains(&inside.0), "{detail}");
        assert_eq!(open(&app, &[&inside]).await, [false]);
        settle(&app).await;
        assert_eq!(open(&app, &[&inside]).await, [false]);
        set_public(&app, "ada", &private, true).await;
        done(&app, &post, "publish").await;
        assert_eq!(open(&app, &[&inside]).await, [true]);

        done(&app, &post, "archive").await;
        app.users().set(
            "dan",
            autoxide_kernel::access::Principal::new(
                Uuid::from_u128(0xda),
                ["content.read".to_owned(), "content.write".to_owned()],
            ),
        );
        let (status, _) =
            call(&app, "POST", &format!("/entries/{post}/publish"), "dan", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(open(&app, &[&inside]).await, [false]);

        let when = json!({"action": "publish", "run_at": at(30)});
        made(&app, &format!("/entries/{post}/schedules"), "ada", when).await;
        later(&app, 31).await;
        assert_eq!(entry(&app.default_tenant(), &post).await.status, "published");
        settle(&app).await;
        assert_eq!(open(&app, &[&inside]).await, [true]);
    })
    .await
    .unwrap();
}

/// Bỏ ảnh khỏi bài đang lưu trữ, khôi phục, rồi thêm lại đúng ảnh đó: vẫn đăng được, dù ảnh đang mang dấu đóng.
#[tokio::test]
async fn them_lai_anh_da_bo_luc_luu_tru() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (inside, stays) = (shown(&app, "bo.png").await, shown(&app, "o.png").await);
        let post = illustrated(&app, "Lại", &[&inside.0, &stays.0], &stays.0, &stays.0).await;
        done(&app, &post, "archive").await;
        set_body(&app, "ada", &post, &[&stays.0]).await;
        done(&app, &post, "unarchive").await;
        set_body(&app, "ada", &post, &[&stays.0, &inside.0]).await;
        settle(&app).await;
        done(&app, &post, "publish").await;
        assert_eq!(open(&app, &[&inside, &stays]).await, [true, true]);
        settle(&app).await;
        assert_eq!(open(&app, &[&inside, &stays]).await, [true, true]);
    })
    .await
    .unwrap();
}

/// Ẩn vì lý do pháp lý đóng ảnh, kể cả ảnh người viết không gắn được mà người ẩn gắn được; câu trả lời nêu ảnh còn mở vì bài khác
/// dùng. Còn lệnh ẩn khác hay còn lưu trữ thì gỡ một lệnh không mở ảnh; job tới muộn cũng không.
#[tokio::test]
async fn an_vi_phap_ly_dong_anh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (inside, both, borrowed) = (
            shown(&app, "than.png").await,
            shown(&app, "chung.png").await,
            shown(&app, "muon.png").await,
        );
        let images = [&inside, &both, &borrowed];
        let (post, _) = new_post(&app, "cam", "Vi phạm").await;
        set_seo(&app, &post, None, Some(&both.0)).await;
        set_body(&app, "cam", &post, &[&inside.0, &borrowed.0]).await;
        assert_eq!(publish(&app, "cam", &post).await.0, StatusCode::OK);
        illustrated(&app, "Khác", &[&both.0], &both.0, &both.0).await;

        let uri = format!("/entries/{post}/restrictions");
        let hidden = made(&app, &uri, "ada", complaint()).await;
        assert_eq!(
            hidden["visible_images"],
            json!([{"file_id": both.0, "url": both.1}]),
            "{hidden}"
        );
        assert_eq!(open(&app, &images).await, [false, true, false]);
        let first = id(&hidden["restriction"]);
        let second = restrict(&app, "ada", &post).await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true, false]);

        // Người tải lên không tự mở lại được.
        let put = app.put(&format!("/api/v1/files/{}/public", inside.0)).token("ada");
        assert_eq!(put.send().await.unwrap().status_code(), StatusCode::CONFLICT);

        lift(&app, "ada", &first).await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true, false], "còn lệnh ẩn thứ hai");
        done(&app, &post, "archive").await;
        lift(&app, "ada", &second).await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true, false], "còn lưu trữ");
        done(&app, &post, "unarchive").await;
        assert_eq!(open(&app, &images).await, [true; 3]);

        // Job của lần mở tới muộn, sau khi bài lại bị ẩn: đọc bài như lúc chạy nên không mở.
        restrict(&app, "ada", &post).await;
        let tenant = app.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let job = SettleFiles { entry_id: uuid(&post), if_open: Vec::new() };
        JobQueue::new("content").enqueue(&write, &tenant, &job, Default::default()).await.unwrap();
        write.commit().await.unwrap();
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true, false]);
    })
    .await
    .unwrap();
}

/// Ảnh không gắn được vào bài (cả người viết lẫn người ẩn đều không xem được file) thì không đóng được: câu trả lời phải nêu nó.
#[tokio::test]
async fn an_neu_anh_khong_dong_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let inside = shown(&app, "than.png").await;
        let (post, _) = new_post(&app, "cam", "Mượn").await;
        set_body(&app, "cam", &post, &[&inside.0]).await;
        assert_eq!(publish(&app, "cam", &post).await.0, StatusCode::OK);
        let uri = format!("/entries/{post}/restrictions");
        let hidden = made(&app, &uri, "cam", complaint()).await;
        assert_eq!(hidden["visible_images"], json!([{"file_id": inside.0, "url": inside.1}]));
        assert_eq!(open(&app, &[&inside]).await, [true]);
    })
    .await
    .unwrap();
}

/// Gỡ ẩn kèm đăng bản đã sửa: chỉ ảnh của bản mới mở lại, ảnh đã bỏ khỏi bài vẫn đóng. Không gỡ được thì không ảnh nào mở.
#[tokio::test]
async fn go_an_kem_dang_ban_da_sua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (bad, good) = (shown(&app, "vi-pham.png").await, shown(&app, "tot.png").await);
        let images = [&bad, &good];
        let post = illustrated(&app, "Sửa", &[&bad.0, &good.0], &good.0, &good.0).await;
        let first = restrict(&app, "ada", &post).await;
        let second = restrict(&app, "ada", &post).await;
        assert_eq!(open(&app, &images).await, [false, false]);
        set_body(&app, "ada", &post, &[&good.0]).await;
        let publish_as = async |who: &str, restriction: &str| {
            let uri = format!("/restrictions/{restriction}/lift-and-publish");
            let why = json!({"lift_reason": "Đã sửa"});
            call(&app, "POST", &uri, who, Some(why)).await
        };
        let (status, _) = publish_as("ada", &first).await;
        assert_eq!(status, StatusCode::CONFLICT, "còn lệnh ẩn thứ hai");
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, false]);
        lift(&app, "ada", &first).await;
        let (status, answer) = publish_as("ada", &second).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(open(&app, &images).await, [false, true]);
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true]);
        // Ảnh vi phạm đã rời bài và thôi công khai hẳn: lưu trữ rồi khôi phục không làm nó trở lại.
        done(&app, &post, "archive").await;
        done(&app, &post, "unarchive").await;
        settle(&app).await;
        assert_eq!(open(&app, &images).await, [false, true]);
    })
    .await
    .unwrap();
}

/// Xoá hẳn bài, tác giả, banner, chuyên mục: ảnh của chúng thôi công khai, trừ ảnh nơi khác còn dùng. Đổi ảnh chân dung thì ảnh cũ
/// đóng; đổi ảnh trong bài thì ảnh cũ vẫn là của thư viện.
#[tokio::test]
async fn xoa_han_thi_anh_thoi_cong_khai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let mut all = Vec::new();
        for name in ["bai", "chung", "cu", "tac-gia", "tac-gia-cu", "banner", "nho", "muc"] {
            all.push(shown(&app, &format!("{name}.png")).await);
        }
        let [post_image, both, replaced, face, old_face, wide, small, term_image] = &all[..] else {
            panic!("đủ tám ảnh")
        };
        let post = illustrated(&app, "Xoá", &[&replaced.0], &both.0, &post_image.0).await;
        set_body(&app, "ada", &post, &[&post_image.0]).await;
        assert_eq!(publish(&app, "ada", &post).await.0, StatusCode::OK);
        let author = json!({"name": "An", "slug": "an", "photo_file_id": old_face.0});
        let author = id(&made(&app, "/authors", "ada", author).await);
        let change = json!({"photo_file_id": face.0});
        let changed = call(&app, "PATCH", &format!("/authors/{author}"), "ada", Some(change)).await;
        assert_eq!(changed.0, StatusCode::OK, "{}", changed.1);
        made(&app, "/placements", "ada", json!({"key": "home.hero", "name": "Đầu trang"})).await;
        let banner = json!({"title": "Lớn", "locale": "vi", "image_file_id": wide.0, "mobile_image_file_id": small.0});
        let banner = id(&made(&app, "/placements/home.hero/banners", "ada", banner).await);
        let seconds = json!({"title": "Hai", "locale": "vi", "image_file_id": both.0});
        made(&app, "/placements/home.hero/banners", "ada", seconds).await;
        let term = json!({"kind": "tag", "translations": [{"locale": "vi", "name": "T", "slug": "t"}]});
        let term = id(&made(&app, "/terms", "ada", term).await);
        let seo = json!({"og_file_id": term_image.0});
        call(&app, "PUT", &format!("/terms/{term}/seo/vi"), "ada", Some(seo)).await;
        settle(&app).await;
        let images: Vec<&(String, Value)> = all.iter().collect();
        assert_eq!(
            open(&app, &images).await,
            [true, true, true, true, false, true, true, true],
            "chỉ ảnh chân dung cũ đóng"
        );

        for uri in [
            format!("/entries/{post}"),
            format!("/authors/{author}"),
            format!("/banners/{banner}"),
            format!("/terms/{term}"),
        ] {
            let (status, answer) = call(&app, "DELETE", &uri, "ada", None).await;
            assert!(status.is_success(), "{uri}: {status} {answer}");
            if uri.starts_with("/authors") {
                assert_eq!(answer["data"]["public_photo"], Value::Null, "{answer}");
            }
        }
        settle(&app).await;
        let left = [false, true, true, false, false, false, false, false];
        assert_eq!(open(&app, &images).await, left, "ảnh banner khác dùng và ảnh thư viện ở lại");
    })
    .await
    .unwrap();
}

/// `RecordFiles` chỉ chạm bản ghi của module: khoá của bài không dùng để đóng file của module khác được, và file không gắn vào bài thì
/// lệnh ẩn không chạm.
#[tokio::test]
async fn anh_khong_cua_bai_thi_khong_cham() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let outside = {
            let file = upload(&app, "eve", "ngoai.png", "image/png", PNG).await;
            set_public(&app, "eve", &file, true).await;
            let address = address(&app, &file).await.unwrap();
            (file, address)
        };
        let inside = shown(&app, "than.png").await;
        let post = illustrated(&app, "Riêng", &[&inside.0], &inside.0, &inside.0).await;
        restrict(&app, "ada", &post).await;
        settle(&app).await;
        assert_eq!(open(&app, &[&inside, &outside]).await, [false, true]);
    })
    .await
    .unwrap();
}

/// Hai bài lưu trữ dùng chung một ảnh. Đăng bài thứ nhất hỏng không được giữ ảnh khỏi bài thứ hai; đăng cả hai rồi lưu trữ lại một
/// bài thì job dự phòng của lần đăng trước không đóng ảnh bài kia đang hiện.
#[tokio::test]
async fn dang_hong_khong_giu_anh_cua_bai_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let both = shown(&app, "chung.png").await;
        let first = illustrated(&app, "Một", &[&both.0], &both.0, &both.0).await;
        let second = illustrated(&app, "Hai", &[&both.0], &both.0, &both.0).await;
        done(&app, &first, "archive").await;
        done(&app, &second, "archive").await;
        settle(&app).await;
        let private = image(&app, "rieng.png").await;
        set_body(&app, "ada", &first, &[&both.0, &private]).await;
        assert_eq!(act(&app, &first, "publish").await.0, StatusCode::CONFLICT);
        assert_eq!(open(&app, &[&both]).await, [false]);
        done(&app, &second, "publish").await;
        assert_eq!(open(&app, &[&both]).await, [true]);
        settle(&app).await;
        assert_eq!(open(&app, &[&both]).await, [true]);

        set_body(&app, "ada", &first, &[&both.0]).await;
        done(&app, &first, "publish").await;
        done(&app, &first, "archive").await;
        settle(&app).await;
        assert_eq!(open(&app, &[&both]).await, [true], "bài hai còn hiện");
        assert_eq!(address(&app, &private).await, None);
    })
    .await
    .unwrap();
}

/// Tiến trình chết ngay sau khi mở ảnh để đăng (không ai gọi đóng lại): job đóng lại.
#[tokio::test]
async fn chet_giua_chung_thi_job_dong_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let inside = shown(&app, "than.png").await;
        let post = illustrated(&app, "Chết", &[&inside.0], &inside.0, &inside.0).await;
        restrict(&app, "ada", &post).await;
        settle(&app).await;
        let tenant = app.default_tenant();
        let write = tenant.db().begin_write().await.unwrap();
        let job = SettleFiles { entry_id: uuid(&post), if_open: vec![uuid(&inside.0)] };
        JobQueue::new("content").enqueue(&write, &tenant, &job, Default::default()).await.unwrap();
        // Như `show` vừa chạy: bỏ dấu giữ file mà bài vẫn bị ẩn.
        for sql in [
            "UPDATE files_attachments SET hidden = NULL WHERE tenant_id = :tenant",
            "UPDATE files_file SET withheld_at = NULL WHERE tenant_id = :tenant",
        ] {
            write.sql(sql).execute().await.unwrap();
        }
        write.commit().await.unwrap();
        assert_eq!(open(&app, &[&inside]).await, [true]);
        settle(&app).await;
        assert_eq!(open(&app, &[&inside]).await, [false]);
    })
    .await
    .unwrap();
}

/// Hai lần đăng chồng nhau cùng hỏng: lần sau thấy ảnh lần trước đã mở mà tưởng nó chưa từng công khai. Ảnh vẫn phải đóng ngay, không chờ job;
/// ảnh riêng tư thì vẫn công khai được sau đó, kể cả khi job dự phòng đã chạy.
#[tokio::test]
async fn hai_lan_dang_chong_nhau_khong_mo_lai_anh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let inside = shown(&app, "than.png").await;
        let post = illustrated(&app, "Hai lần", &[&inside.0], &inside.0, &inside.0).await;
        done(&app, &post, "archive").await;
        settle(&app).await;
        let [one, two] = [image(&app, "mot.png").await, image(&app, "hai.png").await];
        set_body(&app, "ada", &post, &[&inside.0, &one, &two]).await;

        let tenant = app.default_tenant();
        let closer = app.api::<Closer>().unwrap();
        let wanted = [&inside.0, &one, &two].map(|id| uuid(id));
        let open_draft = async || {
            closer.open_draft(&tenant, Actor::system(), uuid(&post), &wanted).await.unwrap()
        };
        let (first, second) = (open_draft().await, open_draft().await);
        for opened in [&first, &second] {
            closer.close_again(&tenant, Actor::system(), uuid(&post), opened).await;
            assert_eq!(open(&app, &[&inside]).await, [false]);
        }

        set_public(&app, "ada", &one, true).await;
        settle(&app).await;
        assert_eq!(open(&app, &[&inside]).await, [false]);
        set_public(&app, "ada", &two, true).await;
        // Job dự phòng đóng ảnh vừa công khai của mục vẫn lưu trữ; đăng thì mở lại cả ba.
        done(&app, &post, "publish").await;
        assert_eq!(open(&app, &[&inside]).await, [true]);
        for id in [&one, &two] {
            assert!(address(&app, id).await.is_some());
        }
    })
    .await
    .unwrap();
}

/// Tạo banner hỏng thì ảnh của thư viện vẫn công khai như trước: banner chưa từng có thì không có gì để đóng.
#[tokio::test]
async fn tao_banner_hong_khong_dong_anh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let wide = shown(&app, "banner.png").await;
        made(&app, "/placements", "ada", json!({"key": "home.hero", "name": "Đầu trang"})).await;
        let uri = "/placements/home.hero/banners";
        for at in 0..100 {
            made(&app, uri, "ada", json!({"title": format!("Số {at}"), "locale": "vi"})).await;
        }
        let one_more = json!({"title": "Thừa", "locale": "vi", "image_file_id": wide.0});
        let (status, answer) = call(&app, "POST", uri, "ada", Some(one_more)).await;
        assert_eq!(
            (status, &answer["code"]),
            (StatusCode::CONFLICT, &json!("content.placement_full"))
        );
        settle(&app).await;
        assert_eq!(open(&app, &[&wide]).await, [true]);
    })
    .await
    .unwrap();
}
