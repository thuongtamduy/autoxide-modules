//! Ảnh của nội dung ở lại khi tài khoản người tải lên bị xoá (`held_files.rs`): thân bài, chân dung tác giả — với module
//! `files` thật và event "tài khoản bị xoá" đi qua bộ phát thật của kernel. Chạy trên SQLite và PostgreSQL.

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::images_tests::{downloads, image, public, publish, set_body, set_public, set_seo};
use crate::org_tests::{call, id, made};
use crate::publish_tests::payloads;
use crate::schedules_tests::uuid;
use crate::seo_tests::new_post;
use crate::support_tests::{Auth, delete_account, deliver};

const ADA: u128 = 0xada;
const EDITOR: [&str; 7] = [
    "content.read",
    "content.write",
    "content.manage",
    "content.publish",
    "files.upload",
    "files.share",
    "files.share_permanent",
];

/// `ada`: soạn, đăng, tải và công khai file (sẽ bị xoá tài khoản); `eve`: y như vậy, ở lại; `cam`: viết, đăng, không quyền
/// nào của `files`.
async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &EDITOR)
        .user("eve", 0xe7e, &EDITOR)
        .user("cam", 0xca3, &["content.read", "content.write", "content.publish"])
        .publish_users()
        .module(Auth)
        .module(autoxide_files::module())
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Ảnh do `ada` tải lên, đã công khai; trả id.
async fn shown(app: &TestApp, name: &str) -> String {
    let file = image(app, name).await;
    set_public(app, "ada", &file, true).await;
    file
}

/// Các file đang gắn vào bản ghi `kind:id`.
async fn held(app: &TestApp, kind: &str, id: &str) -> Vec<String> {
    let attachments = app.api::<dyn Attachments>().unwrap();
    let record = RecordKey::new(kind, id).unwrap();
    let tenant = app.default_tenant();
    let found = crate::held_files::linked(attachments.as_ref(), &tenant, &record).await;
    found.unwrap().iter().map(Uuid::to_string).collect()
}

const BODY: &str = "content.entry_body";

async fn body_images(app: &TestApp, slug: &str) -> Value {
    public(app, &format!("/resolve?locale=vi&path=/bai-viet/{slug}")).await["entry"]["body_images"]
        .clone()
}

/// Người tải ảnh bị xoá tài khoản: ảnh trong bài đang đăng và ảnh tác giả vẫn tải được, đăng lại được; ảnh không gắn vào
/// đâu thì mất theo tài khoản. Bài thôi dùng ảnh thì ảnh không còn ai giữ cũng đi.
#[tokio::test]
async fn xoa_tai_khoan_nguoi_tai_len_thi_bai_van_con_anh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (inside, photo, spare) = (
            shown(&app, "than.png").await,
            shown(&app, "chan-dung.png").await,
            shown(&app, "thua.png").await,
        );
        let (post, _) = new_post(&app, "ada", "Có ảnh").await;
        set_body(&app, "ada", &post, &[&inside]).await;
        let guest = json!({"name": "Khách mời", "slug": "khach-moi", "photo_file_id": photo});
        let author = id(&made(&app, "/authors", "ada", guest).await);
        let uri = format!("/entries/{post}/authors");
        let set = call(&app, "PUT", &uri, "ada", Some(json!({"author_ids": [author]}))).await;
        assert_eq!(set.0, StatusCode::OK, "{}", set.1);
        assert_eq!(publish(&app, "ada", &post).await.0, StatusCode::OK);
        let before = body_images(&app, "co-anh").await;
        let spare_url = {
            set_body(&app, "eve", &post, &[&inside]).await;
            let urls = app.api::<dyn autoxide_files::api::Files>().unwrap();
            let found = urls.public_files(&app.default_tenant(), &[uuid(&spare)]).await.unwrap();
            json!(found[&uuid(&spare)].url)
        };

        delete_account(&app, ADA).await;

        let after = body_images(&app, "co-anh").await;
        assert_eq!(after, before, "ảnh trong bài đang đăng ở lại");
        assert!(downloads(&app, &after[0]["url"]).await);
        let page = public(&app, "/authors/khach-moi?locale=vi").await;
        assert!(downloads(&app, &page["author"]["photo_url"]).await, "{page}");
        assert!(!downloads(&app, &spare_url).await, "ảnh không gắn vào đâu đi theo tài khoản");
        let (status, answer) = publish(&app, "eve", &post).await;
        assert_eq!(status, StatusCode::OK, "đăng lại được: {answer}");

        // Bỏ ảnh khỏi nháp: bản đang đăng còn dùng nên còn giữ; đăng lại rồi thì thôi giữ, ảnh không chủ vào thùng rác.
        set_body(&app, "eve", &post, &[]).await;
        deliver(&app).await;
        assert_eq!(held(&app, BODY, &post).await, std::slice::from_ref(&inside));
        assert!(downloads(&app, &before[0]["url"]).await);
        assert_eq!(publish(&app, "eve", &post).await.0, StatusCode::OK);
        deliver(&app).await;
        assert!(held(&app, BODY, &post).await.is_empty());
        assert!(!downloads(&app, &before[0]["url"]).await);
    })
    .await
    .unwrap();
}

/// Một ảnh vừa là ảnh đại diện vừa nằm trong thân bài: đổi ảnh đại diện không làm mất ảnh trong thân bài. Bản dịch chép
/// thân bài giữ ảnh cho riêng nó; xoá bài thì thôi giữ.
#[tokio::test]
async fn anh_dung_o_hai_cho_va_ban_dich() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let both = shown(&app, "hai-cho.png").await;
        let (post, _) = new_post(&app, "ada", "Hai chỗ").await;
        set_seo(&app, &post, None, Some(&both)).await;
        set_body(&app, "ada", &post, &[&both]).await;
        let new = json!({"locale": "en", "title": "Two places"});
        let english = id(&made(&app, &format!("/entries/{post}/translations"), "ada", new).await);
        assert_eq!(held(&app, BODY, &english).await, std::slice::from_ref(&both));
        assert_eq!(publish(&app, "ada", &post).await.0, StatusCode::OK);
        delete_account(&app, ADA).await;

        let uri = format!("/entries/{post}/seo");
        let none = json!({"meta_title": "Không ảnh"});
        assert_eq!(call(&app, "PUT", &uri, "eve", Some(none)).await.0, StatusCode::OK);
        assert_eq!(publish(&app, "eve", &post).await.0, StatusCode::OK);
        deliver(&app).await;
        let images = body_images(&app, "hai-cho").await;
        assert!(downloads(&app, &images[0]["url"]).await, "{images}");

        // Hai bài giữ cùng một ảnh: hết bài thứ nhất ảnh vẫn còn, hết cả hai mới đi.
        let url = images[0]["url"].clone();
        for (entry, still) in [(&post, true), (&english, false)] {
            // Xoá bằng service: test này không cấp `content.delete` (cần xác nhận lại).
            let tenant = app.default_tenant();
            let boss = autoxide_kernel::access::Principal::new(
                Uuid::from_u128(1),
                ["content.read", "content.delete"].map(str::to_owned),
            );
            let service = crate::schedules_tests::service(&app);
            service.delete(&tenant, &boss, uuid(entry), None).await.unwrap();
            deliver(&app).await;
            assert!(held(&app, BODY, entry).await.is_empty());
            assert_eq!(downloads(&app, &url).await, still);
        }
    })
    .await
    .unwrap();
}

/// Người viết không xem được ảnh vẫn lưu được bài. Ảnh đang công khai thì bài giữ được dù là của người khác; ảnh còn riêng tư, id ảnh bịa thì
/// chưa, và không cản các ảnh đứng sau.
#[tokio::test]
async fn khong_xem_duoc_anh_thi_van_luu_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Id tăng dần theo lúc tạo và ảnh được gắn theo id: ảnh riêng tư đứng trước.
        let private = image(&app, "rieng-tu.png").await;
        let file = shown(&app, "cua-ada.png").await;
        let (post, _) = new_post(&app, "cam", "Mượn ảnh").await;
        set_body(&app, "cam", &post, &[&private, &file, &Uuid::now_v7().to_string()]).await;
        assert_eq!(held(&app, BODY, &post).await, std::slice::from_ref(&file));
        // Công khai rồi thì lần đăng giữ nốt.
        set_body(&app, "cam", &post, &[&private, &file]).await;
        set_public(&app, "ada", &private, true).await;
        assert_eq!(publish(&app, "cam", &post).await.0, StatusCode::OK);
        assert_eq!(held(&app, BODY, &post).await, [private, file]);

        // Người tải lên bị xoá tài khoản: bài của người không có quyền gì trên file vẫn còn ảnh.
        let images = body_images(&app, "muon-anh").await;
        delete_account(&app, ADA).await;
        assert_eq!(body_images(&app, "muon-anh").await, images);
        for one in images.as_array().unwrap() {
            assert!(downloads(&app, &one["url"]).await, "{one}");
        }
    })
    .await
    .unwrap();
}

/// Tác giả có tài khoản bị xoá tài khoản: hồ sơ mất, có event để nơi giữ bản sao biết, và ảnh chính họ tải lên cũng mất
/// — việc giữ ảnh không giữ lại dữ liệu của người đã xoá, kể cả khi `files` nhận event trước.
#[tokio::test]
async fn xoa_tai_khoan_tac_gia_thi_anh_cua_ho_mat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let photo = shown(&app, "toi.png").await;
        let me = json!({
            "name": "Ada", "slug": "ada", "photo_file_id": photo, "user_id": Uuid::from_u128(ADA),
        });
        let author = id(&made(&app, "/authors", "ada", me).await);
        assert_eq!(held(&app, "content.author", &author).await, std::slice::from_ref(&photo));
        let (post, _) = new_post(&app, "ada", "Của Ada").await;
        let uri = format!("/entries/{post}/authors");
        call(&app, "PUT", &uri, "ada", Some(json!({"author_ids": [author]}))).await;
        assert_eq!(publish(&app, "ada", &post).await.0, StatusCode::OK);
        let url = public(&app, "/authors/ada?locale=vi").await["author"]["photo_url"].clone();
        assert!(downloads(&app, &url).await);

        delete_account(&app, ADA).await;

        let (status, _) = call(&app, "GET", &format!("/authors/{author}"), "eve", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!downloads(&app, &url).await, "ảnh của người đã xoá không còn công khai");
        let gone = payloads(&app, "content.author_deleted").await;
        assert_eq!(gone.len(), 1);
        assert!(!gone[0].to_string().contains("Ada"), "event không mang tên: {}", gone[0]);
        assert_eq!(public(&app, "/entries?locale=vi").await[0]["authors"], json!([]));
    })
    .await
    .unwrap();
}

/// Đăng theo lịch giữ ảnh như đăng tay, bằng quyền của người hẹn. Người viết không xem được ảnh thì mỗi lần lưu không thử lại
/// ảnh cũ (mỗi lần thử là một transaction của `files`), chỉ thử ảnh mới thêm.
#[tokio::test]
async fn dang_theo_lich_giu_anh_va_luu_khong_thu_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (first, second) = (image(&app, "mot.png").await, image(&app, "hai.png").await);
        let (post, _) = new_post(&app, "eve", "Theo lịch").await;
        // `eve` không xem được ảnh còn riêng tư của `ada` (không phải người tải lên, không có `files.manage`).
        let tries = async |images: &[&str]| {
            let (_, statements) = app.statements(set_body(&app, "eve", &post, images)).await;
            // Mỗi lần thử gắn khoá dòng file: đếm câu đọc bảng file.
            statements.iter().filter(|sql| sql.contains("FROM \"files_file\"")).count()
        };
        assert_eq!(tries(&[&first]).await, 1);
        assert_eq!(tries(&[&first, &first]).await, 0, "ảnh cũ không thử lại");
        assert_eq!(tries(&[&first, &second]).await, 1, "chỉ ảnh mới");
        assert!(held(&app, BODY, &post).await.is_empty());

        for file in [&first, &second] {
            set_public(&app, "ada", file, true).await;
        }
        let when = json!({"action": "publish", "run_at": crate::schedules_tests::at(30)});
        made(&app, &format!("/entries/{post}/schedules"), "ada", when).await;
        crate::schedules_tests::later(&app, 31).await;
        assert_eq!(
            crate::schedules_tests::entry(&app.default_tenant(), &post).await.status,
            "published"
        );
        let mut kept = held(&app, BODY, &post).await;
        kept.sort_unstable();
        let mut both = [first, second];
        both.sort_unstable();
        assert_eq!(kept, both);
    })
    .await
    .unwrap();
}

/// Ảnh chân dung công khai của người khác thì hồ sơ chỉ mượn, nên biên tập viên xoá hồ sơ không đóng nó: câu trả lời của lệnh xoá — REST lẫn
/// tool — nêu đúng file đó để người xoá tự gỡ. Người trong hồ sơ đòi xoá dữ liệu thì ảnh bị đóng thật. Ảnh không công khai: `null`. Ảnh hồ sơ giữ
/// hẳn thì xem `closing_tests.rs`.
#[tokio::test]
async fn xoa_tac_gia_thi_bao_anh_con_cong_khai() {
    use autoxide_kernel::privacy::Subject;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (photo, private) =
            (shown(&app, "chan-dung.png").await, image(&app, "chua-cong-khai.png").await);
        let author = async |slug: &str, photo: &str| {
            let body = json!({"name": "Khách mời", "slug": slug, "photo_file_id": photo});
            id(&made(&app, "/authors", "eve", body).await)
        };
        let url = |photo: &str| {
            let (files, photo) =
                (app.api::<dyn autoxide_files::api::Files>().unwrap(), uuid(photo));
            let tenant = app.default_tenant();
            async move { json!(files.public_files(&tenant, &[photo]).await.unwrap()[&photo].url) }
        };
        let expected = json!({"file_id": photo, "url": url(&photo).await});

        let first = author("mot", &photo).await;
        let (status, gone) = call(&app, "DELETE", &format!("/authors/{first}"), "eve", None).await;
        assert_eq!(status, StatusCode::OK, "{gone}");
        assert_eq!(gone["data"], json!({"deleted": first, "public_photo": expected}));

        let second = author("hai", &photo).await;
        let client = app.mcp("eve").await.unwrap();
        let args = json!({"id": second, "version": "*"});
        let answer =
            client.call_tool(autoxide_testkit::tool("content.delete_author", args)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        assert_eq!(answer.structured_content.unwrap()["data"]["public_photo"], expected);
        client.cancel().await.unwrap();

        // Yêu cầu của người không có tài khoản: bản xuất nêu địa chỉ trước khi xoá.
        let third = author("ba", &photo).await;
        let person = Subject::Contact(uuid(&third));
        let tenant = app.default_tenant();
        let subjects = app.modules().personal_data();
        let export = subjects.subjects().export(&tenant, &person).await.unwrap();
        let export = serde_json::to_value(export).unwrap().to_string();
        assert!(export.contains(expected["url"].as_str().unwrap()), "{export}");
        subjects.subjects().erase(&tenant, &person).await.unwrap();
        assert!(!downloads(&app, &expected["url"]).await, "đòi xoá dữ liệu thì ảnh phải đóng");

        let fourth = author("bon", &private).await;
        let (_, gone) = call(&app, "DELETE", &format!("/authors/{fourth}"), "eve", None).await;
        assert_eq!(gone["data"]["public_photo"], Value::Null);
    })
    .await
    .unwrap();
}
