//! Test của tác giả (C8): CRUD, gắn vào mục theo thứ tự, xoá tài khoản, dữ liệu cá nhân, cách ly khách, ghi đồng thời.
//! Chạy trên cả SQLite và PostgreSQL như `tests.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::privacy::PersonalData;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::authors::{Author, AuthorChanges, AuthorService, EntryAuthor, NewAuthor};
use crate::held_files::HeldFiles;
use crate::people::People;

const EDITOR: [&str; 4] = ["content.read", "content.write", "content.delete", "content.manage"];
/// Viết và xoá bài nhưng không quản lý: không tạo / sửa / xoá được hồ sơ tác giả (tên, ảnh hiện trên bài đã đăng).
const WRITER: [&str; 3] = ["content.read", "content.write", "content.delete"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;
/// Người dùng `cam` của test (khác `CAM`: id đó là tài khoản gắn với hồ sơ trong các test xoá tài khoản).
const WRITER_ID: u128 = 0xc0de;

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &EDITOR)
        .user("bob", BOB, &["content.read"])
        .user("cam", WRITER_ID, &WRITER)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

async fn post(app: &TestApp, token: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let answer = app.post(uri).token(token).json(body).send().await.unwrap();
    (answer.status_code(), answer.json())
}

async fn new_author(app: &TestApp, token: &str, body: Value) -> Value {
    let (status, created) = post(app, token, "/api/v1/content/authors", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"].clone()
}

async fn new_entry(app: &TestApp, token: &str, title: &str) -> String {
    let body = json!({"kind": "post", "locale": "vi", "title": title});
    let (status, created) = post(app, token, "/api/v1/content/entries", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

async fn set_authors(app: &TestApp, entry: &str, ids: &[&str]) -> (StatusCode, Value) {
    let answer = app
        .put(&format!("/api/v1/content/entries/{entry}/authors"))
        .token("ada")
        .header("if-match", "*")
        .json(json!({ "author_ids": ids }))
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

fn slugs(list: &Value) -> Vec<String> {
    list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["slug"].as_str().unwrap().to_owned())
        .collect()
}

/// Mọi dòng nối trong mọi khách: để kiểm không còn dòng mồ côi.
async fn all_links(app: &TestApp) -> Vec<EntryAuthor> {
    autoxide_testkit::all_tenants(app.database()).read().find::<EntryAuthor>().all().await.unwrap()
}

async fn all_authors(app: &TestApp) -> Vec<Author> {
    autoxide_testkit::all_tenants(app.database()).read().find::<Author>().all().await.unwrap()
}

#[tokio::test]
async fn tao_xem_sua_xoa_tac_gia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let created = new_author(
            &app,
            "ada",
            json!({"name": "Nguyễn Văn An", "bio": "Nhà báo.", "photo_file_id": Uuid::from_u128(7)}),
        )
        .await;
        assert_eq!(created["slug"], "nguyen-van-an");
        assert_eq!(created["bio"], "Nhà báo.");
        assert_eq!(created["user_id"], Value::Null);
        let uri = format!("/api/v1/content/authors/{}", created["id"].as_str().unwrap());

        // Người chỉ đọc xem được nhưng không tạo / sửa / xoá được.
        let read = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(read.status_code(), StatusCode::OK);
        let etag = read.header("etag").to_owned();
        let (status, _) =
            post(&app, "bob", "/api/v1/content/authors", json!({"name": "Bob"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let denied = app
            .patch(&uri)
            .token("bob")
            .header("if-match", &etag)
            .json(json!({"name": "X"}))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let denied = app.delete(&uri).token("bob").header("if-match", "*").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        // Có `content.write` / `content.delete` nhưng không có `content.manage`: cũng không tạo / sửa / xoá được hồ sơ.
        let (status, problem) =
            post(&app, "cam", "/api/v1/content/authors", json!({"name": "Cam"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(problem["code"], "permission_denied");
        let denied = app
            .patch(&uri)
            .token("cam")
            .header("if-match", "*")
            .json(json!({"name": "Đổi tên"}))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let denied = app.delete(&uri).token("cam").header("if-match", "*").send().await.unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);
        let still = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(still.header("etag"), etag, "bị từ chối thì không đổi gì");

        // Sửa thiếu `If-Match`: 428; đúng phiên bản: được; phiên bản cũ: 412.
        let change = json!({"name": "An Nguyễn", "clear_photo": true, "user_id": Uuid::from_u128(ADA)});
        let missing = app.patch(&uri).token("ada").json(change.clone()).send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::PRECONDITION_REQUIRED);
        let updated = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(change.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(updated.status_code(), StatusCode::OK, "{}", updated.json());
        let body = updated.json();
        assert_eq!(body["data"]["name"], "An Nguyễn");
        assert_eq!(body["data"]["slug"], "nguyen-van-an");
        assert_eq!(body["data"]["photo_file_id"], Value::Null);
        assert_eq!(body["data"]["user_id"], Uuid::from_u128(ADA).to_string());
        let stale = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"bio": "Cũ"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);

        // `clear_photo` đi cùng `photo_file_id`: 422.
        let both = app
            .patch(&uri)
            .token("ada")
            .header("if-match", "*")
            .json(json!({"clear_photo": true, "photo_file_id": Uuid::from_u128(1)}))
            .send()
            .await
            .unwrap();
        assert_eq!(both.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

        // Xoá; xoá lại: 404.
        let removed = app.delete(&uri).token("ada").header("if-match", "*").send().await.unwrap();
        assert_eq!(removed.status_code(), StatusCode::OK);
        let gone = app.get(&uri).token("ada").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(gone.json()["code"], "content.author_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn du_lieu_sai_slug_trung_va_mot_tai_khoan_mot_ho_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, bad) = post(
            &app,
            "ada",
            "/api/v1/content/authors",
            json!({"name": "   ", "slug": "Sai Slug", "bio": "x".repeat(2001)}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<_> =
            bad["errors"].as_array().unwrap().iter().map(|e| e["field"].clone()).collect();
        assert_eq!(fields, [json!("name"), json!("slug"), json!("bio")], "{bad}");

        // Ký tự NUL: PostgreSQL không lưu được, nên từ chối ở cả hai database (không 500 ở một bên).
        let (status, _) =
            post(&app, "ada", "/api/v1/content/authors", json!({"name": "A\u{0}n", "slug": "a-n"}))
                .await;
        // Core đã chặn NUL ở lớp JSON (400); kiểm của module là lớp phòng thủ thứ hai.
        assert_eq!(status, StatusCode::BAD_REQUEST);

        new_author(&app, "ada", json!({"name": "An", "user_id": Uuid::from_u128(CAM)})).await;
        // Cùng slug (tạo từ tên): 409; cùng tài khoản: 409.
        let (status, taken) =
            post(&app, "ada", "/api/v1/content/authors", json!({"name": "An"})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(taken["code"], "content.author_conflict");
        let (status, _) = post(
            &app,
            "ada",
            "/api/v1/content/authors",
            json!({"name": "Khác", "user_id": Uuid::from_u128(CAM)}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        // Hai hồ sơ không gắn tài khoản thì được (NULL không coi là trùng).
        new_author(&app, "ada", json!({"name": "Bình"})).await;
        new_author(&app, "ada", json!({"name": "Chi"})).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_sach_phan_trang_keyset() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for name in ["a", "b", "c"] {
            new_author(&app, "ada", json!({ "name": name })).await;
        }
        let first = app.get("/api/v1/content/authors?limit=2").token("bob").send().await.unwrap();
        assert_eq!(first.status_code(), StatusCode::OK);
        let first = first.json();
        assert_eq!(slugs(&first), ["c", "b"], "{first}");
        let cursor = first["pagination"]["next_cursor"].as_str().expect("còn trang sau");
        let second = app
            .get(&format!("/api/v1/content/authors?limit=2&cursor={cursor}"))
            .token("bob")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(slugs(&second), ["a"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gan_tac_gia_vao_bai_theo_thu_tu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let [a, b, c] = ["an", "binh", "chi"].map(|name| name.to_owned());
        let mut ids = Vec::new();
        for name in [&a, &b, &c] {
            ids.push(
                new_author(&app, "ada", json!({ "name": name })).await["id"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            );
        }
        let entry = new_entry(&app, "ada", "Bài có tác giả").await;
        let read = |entry: String| {
            let app = &app;
            async move {
                app.get(&format!("/api/v1/content/entries/{entry}/authors"))
                    .token("bob")
                    .send()
                    .await
                    .unwrap()
                    .json()
            }
        };

        // Mới tạo: chưa có tác giả.
        assert_eq!(slugs(&read(entry.clone()).await), Vec::<String>::new());
        // Đặt theo thứ tự c, a; đọc lại đúng thứ tự đó.
        let (status, set) = set_authors(&app, &entry, &[&ids[2], &ids[0]]).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        assert_eq!(slugs(&set), ["chi", "an"]);
        assert_eq!(slugs(&read(entry.clone()).await), ["chi", "an"]);
        // Đảo thứ tự và thêm một người: thay hẳn danh sách cũ.
        let (_, set) = set_authors(&app, &entry, &[&ids[0], &ids[1], &ids[2]]).await;
        assert_eq!(slugs(&set), ["an", "binh", "chi"]);
        // Người chỉ đọc không đặt được.
        let denied = app
            .put(&format!("/api/v1/content/entries/{entry}/authors"))
            .token("bob")
            .header("if-match", "*")
            .json(json!({"author_ids": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status_code(), StatusCode::FORBIDDEN);

        // Lặp một người, tác giả không có, mục không có, quá 20 người.
        let (status, _) = set_authors(&app, &entry, &[&ids[0], &ids[0]]).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let ghost = Uuid::now_v7().to_string();
        let (status, missing) = set_authors(&app, &entry, &[&ids[0], &ghost]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(missing["code"], "content.author_not_found");
        let (status, missing) = set_authors(&app, &ghost, &[&ids[0]]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(missing["code"], "content.entry_not_found");
        let many: Vec<String> = (0..21).map(|_| Uuid::now_v7().to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let (status, _) = set_authors(&app, &entry, &many).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // Lỗi không đổi gì: vẫn danh sách cũ.
        assert_eq!(slugs(&read(entry.clone()).await), ["an", "binh", "chi"]);

        // Xoá một tác giả: mất khỏi bài, bài và người còn lại ở nguyên.
        let removed = app
            .delete(&format!("/api/v1/content/authors/{}", ids[1]))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::OK);
        assert_eq!(slugs(&read(entry.clone()).await), ["an", "chi"]);
        // Đặt lại sau khi xoá: vị trí bắt đầu lại từ 0, không đụng unique index.
        let (_, set) = set_authors(&app, &entry, &[&ids[2], &ids[0]]).await;
        assert_eq!(slugs(&set), ["chi", "an"]);

        // Xoá bài: dòng nối đi theo, tác giả ở lại.
        let removed = app
            .delete(&format!("/api/v1/content/entries/{entry}"))
            .token("ada")
            .header("if-match", "*")
            .send()
            .await
            .unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
        assert!(all_links(&app).await.is_empty());
        assert_eq!(all_authors(&app).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá (event của `auth`): hồ sơ liên kết bị xoá hẳn và gỡ khỏi bài; hồ sơ của người khác và hồ sơ
/// không liên kết ở nguyên. Nhận event lần hai không đổi gì. Khách khác có cùng id người dùng không bị đụng.
#[tokio::test]
async fn xoa_tai_khoan_xoa_ho_so_tac_gia() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &EDITOR)
            .user_in("own", "token-own", ADA, &EDITOR)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mut entries = Vec::new();
        for token in ["token-shared", "token-own"] {
            let mine = new_author(
                &app,
                token,
                json!({"name": "Của Ada", "user_id": Uuid::from_u128(ADA)}),
            )
            .await;
            let other = new_author(
                &app,
                token,
                json!({"name": "Của Cam", "user_id": Uuid::from_u128(CAM)}),
            )
            .await;
            let free = new_author(&app, token, json!({"name": "Không tài khoản"})).await;
            let entry = new_entry(&app, token, "Bài chung").await;
            let ids = [&mine, &other, &free].map(|a| a["id"].as_str().unwrap().to_owned());
            let answer = app
                .put(&format!("/api/v1/content/entries/{entry}/authors"))
                .token(token)
                .header("if-match", "*")
                .json(json!({ "author_ids": ids }))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
            entries.push(entry);
        }

        let deleted = Delivered::new(
            app.tenant("shared").await.unwrap(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(ADA)}}),
        );
        People::offline().handle(&deleted).await.unwrap();
        People::offline().handle(&deleted).await.unwrap();

        let read = |token: &'static str, entry: String| {
            let app = &app;
            async move {
                app.get(&format!("/api/v1/content/entries/{entry}/authors"))
                    .token(token)
                    .send()
                    .await
                    .unwrap()
                    .json()
            }
        };
        // Khách `shared`: mất hồ sơ của Ada, còn hai hồ sơ kia, theo đúng thứ tự.
        let shared = read("token-shared", entries[0].clone()).await;
        assert_eq!(slugs(&shared), ["cua-cam", "khong-tai-khoan"]);
        // Khách `own` (cùng id người dùng, tài khoản khác) không bị đụng.
        let own = read("token-own", entries[1].clone()).await;
        assert_eq!(slugs(&own), ["cua-ada", "cua-cam", "khong-tai-khoan"]);
        // Không còn dòng nối trỏ vào hồ sơ đã xoá (`all_tenants` chỉ thấy database chung: khách `shared`).
        let authors: Vec<Uuid> = all_authors(&app).await.iter().map(|a| a.id).collect();
        assert_eq!(authors.len(), 2);
        assert_eq!(all_links(&app).await.len(), 2);
        assert!(all_links(&app).await.iter().all(|link| authors.contains(&link.author_id)));
    })
    .await
    .unwrap();
}

/// Bản xuất dữ liệu cá nhân của một người gồm hồ sơ tác giả liên kết với tài khoản của họ, và chỉ của họ.
#[tokio::test]
async fn xuat_du_lieu_ca_nhan_cua_tac_gia() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        new_author(
            &app,
            "ada",
            json!({"name": "Của Ada", "bio": "Tiểu sử.", "user_id": Uuid::from_u128(ADA)}),
        )
        .await;
        new_author(&app, "ada", json!({"name": "Của Cam", "user_id": Uuid::from_u128(CAM)})).await;
        let tenant = app.default_tenant();
        // Gọi thẳng bộ xuất của module (đường `app.modules()` của testkit thuộc API chưa ổn định).
        let exported =
            PersonalData::export(&People::offline(), &tenant, Uuid::from_u128(ADA)).await.unwrap();
        let mine = exported["authors"].as_array().unwrap();
        assert_eq!(mine.len(), 1, "{exported}");
        assert_eq!(mine[0]["name"], "Của Ada");
        assert_eq!(mine[0]["bio"], "Tiểu sử.");
        let nobody =
            PersonalData::export(&People::offline(), &tenant, Uuid::from_u128(BOB)).await.unwrap();
        let nothing = json!({
            "authors": [], "entries": [], "schedules": [], "review_requests": [], "restrictions": [],
            "revisions": [],
        });
        assert_eq!(nobody, nothing);
    })
    .await
    .unwrap();
}

/// Hai khách (một ở database chung, một ở database riêng), cùng id người dùng: không thấy tác giả của nhau qua route
/// đọc nào; không gắn được tác giả của khách khác vào bài của mình; cùng slug ở hai khách vẫn được.
#[tokio::test]
async fn khach_khong_thay_tac_gia_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &EDITOR)
            .user_in("own", "token-own", ADA, &EDITOR)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let marker = format!("LEAK-{owner}");
            let author = new_author(&app, owner, json!({"name": marker, "bio": marker})).await;
            let id = author["id"].as_str().unwrap().to_owned();
            let entry = new_entry(&app, owner, &format!("bài {owner}")).await;
            let (status, _) =
                post(&app, owner, "/api/v1/content/authors", json!({"name": "x"})).await;
            // `x` đã có ở khách kia hay chưa không quan trọng: lần đầu của mỗi khách là 201, lần hai 409.
            assert!(status == StatusCode::CREATED || status == StatusCode::CONFLICT);

            let leaks = leak_check(
                &app,
                other,
                &marker,
                &[("id", id.clone()), ("entry_id", entry.clone())],
            )
            .await
            .unwrap();
            assert_eq!(leaks, Vec::<String>::new());

            let uri = format!("/api/v1/content/authors/{id}");
            let removed =
                app.delete(&uri).token(other).header("if-match", "*").send().await.unwrap();
            assert_eq!(removed.status_code(), StatusCode::NOT_FOUND);
            let patched = app
                .patch(&uri)
                .token(other)
                .header("if-match", "*")
                .json(json!({"name": "Chiếm"}))
                .send()
                .await
                .unwrap();
            assert_eq!(patched.status_code(), StatusCode::NOT_FOUND);
            // Bài của khách kia: 404; gắn tác giả của khách này vào bài của khách mình: 404.
            let theirs = app
                .put(&format!("/api/v1/content/entries/{entry}/authors"))
                .token(other)
                .header("if-match", "*")
                .json(json!({"author_ids": []}))
                .send()
                .await
                .unwrap();
            assert_eq!(theirs.status_code(), StatusCode::NOT_FOUND);
            let my_entry = new_entry(&app, other, &format!("bài của {other}")).await;
            let (status, _) = set_authors_with(&app, other, &my_entry, &[&id]).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let mine = app.get(&uri).token(owner).send().await.unwrap();
            assert_eq!(mine.json()["data"]["name"], marker);
        }
    })
    .await
    .unwrap();
}

async fn set_authors_with(
    app: &TestApp,
    token: &str,
    entry: &str,
    ids: &[&str],
) -> (StatusCode, Value) {
    let answer = app
        .put(&format!("/api/v1/content/entries/{entry}/authors"))
        .token(token)
        .header("if-match", "*")
        .json(json!({ "author_ids": ids }))
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// Mười request cùng tạo một slug: unique index chỉ cho một qua.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_slug_tac_gia_cung_luc_chi_mot() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let attempts: Vec<_> = (0..10)
            .map(|_| {
                let app = app.clone();
                tokio::spawn(async move {
                    post(&app, "ada", "/api/v1/content/authors", json!({"name": "Cùng lúc"}))
                        .await
                        .0
                })
            })
            .collect();
        let mut created = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                StatusCode::CREATED => created += 1,
                status => assert_eq!(status, StatusCode::CONFLICT),
            }
        }
        assert_eq!(created, 1);
    })
    .await
    .unwrap();
}

/// Một tài khoản chỉ một hồ sơ, kể cả khi nhiều request cùng tạo.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_tai_khoan_cung_luc_chi_mot_ho_so() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let attempts: Vec<_> = (0..8)
            .map(|index| {
                let app = app.clone();
                tokio::spawn(async move {
                    let body =
                        json!({"name": format!("Tên {index}"), "user_id": Uuid::from_u128(CAM)});
                    post(&app, "ada", "/api/v1/content/authors", body).await.0
                })
            })
            .collect();
        let mut created = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                StatusCode::CREATED => created += 1,
                status => assert_eq!(status, StatusCode::CONFLICT),
            }
        }
        assert_eq!(created, 1);
    })
    .await
    .unwrap();
}

/// Sửa cùng phiên bản đồng thời: đúng một người thắng.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sua_tac_gia_dong_thoi_cung_phien_ban_chi_mot_nguoi_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let principal = Principal::new(Uuid::from_u128(ADA), EDITOR.map(str::to_owned));
        let service = Arc::new(AuthorService::new(
            Outbox::standalone("content", crate::authors::events()),
            HeldFiles::default(),
        ));
        let author = service
            .create(
                &tenant,
                &principal,
                NewAuthor {
                    org_id: None,
                    name: "Chung".into(),
                    slug: None,
                    bio: None,
                    photo_file_id: None,
                    user_id: None,
                    ai_label: None,
                },
            )
            .await
            .unwrap();
        let attempts: Vec<_> = (0..8)
            .map(|index| {
                let (service, tenant, principal) =
                    (service.clone(), tenant.clone(), principal.clone());
                let changes =
                    AuthorChanges { name: Some(format!("Sửa {index}")), ..Default::default() };
                tokio::spawn(async move {
                    service
                        .update(&tenant, &principal, author.id, changes, Some(author.updated_at))
                        .await
                })
            })
            .collect();
        let mut won = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(_) => won += 1,
                Err(error) => assert_eq!(error.code(), "precondition_failed"),
            }
        }
        assert_eq!(won, 1);
    })
    .await
    .unwrap();
}

/// Đặt tác giả của bài đồng thời với xoá tác giả đó: dù ai tới trước, không bao giờ còn dòng nối trỏ vào hồ sơ đã xoá.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dat_tac_gia_dong_thoi_voi_xoa_khong_con_dong_noi_mo_coi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let principal = Principal::new(Uuid::from_u128(ADA), EDITOR.map(str::to_owned));
        let service = Arc::new(AuthorService::new(
            Outbox::standalone("content", crate::authors::events()),
            HeldFiles::default(),
        ));
        let entry = Uuid::parse_str(&new_entry(&app, "ada", "Bài đua").await).unwrap();
        for round in 0..6 {
            let author = service
                .create(
                    &tenant,
                    &principal,
                    NewAuthor {
                        org_id: None,
                        name: format!("Đua {round}"),
                        slug: None,
                        bio: None,
                        photo_file_id: None,
                        user_id: None,
                        ai_label: None,
                    },
                )
                .await
                .unwrap();
            let setter = {
                let (service, tenant, principal) =
                    (service.clone(), tenant.clone(), principal.clone());
                tokio::spawn(async move {
                    service
                        .set_entry_authors(&tenant, &principal, entry, vec![author.id], None)
                        .await
                })
            };
            let deleter = {
                let (service, tenant, principal) =
                    (service.clone(), tenant.clone(), principal.clone());
                tokio::spawn(
                    async move { service.delete(&tenant, &principal, author.id, None).await },
                )
            };
            let _ = setter.await.unwrap();
            deleter.await.unwrap().unwrap();
            let authors: Vec<Uuid> = all_authors(&app).await.iter().map(|a| a.id).collect();
            for link in all_links(&app).await {
                assert!(authors.contains(&link.author_id), "dòng nối mồ côi ở vòng {round}");
            }
        }
    })
    .await
    .unwrap();
}

/// Đặt tác giả khác nhau cùng một phiên bản của bài cùng lúc: đúng một lệnh thắng, các lệnh khác nhận 412.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dat_tac_gia_dong_thoi_cung_phien_ban_chi_mot_lenh_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = new_entry(&app, "ada", "Bài").await;
        let uri = format!("/api/v1/content/entries/{entry}");
        let etag = app.get(&uri).token("ada").send().await.unwrap().header("etag").to_owned();
        let mut authors = Vec::new();
        for index in 0..6 {
            let made = new_author(&app, "ada", json!({"name": format!("Tác giả {index}")})).await;
            authors.push(made["id"].clone());
        }
        let app = Arc::new(app);
        let attempts: Vec<_> = authors
            .into_iter()
            .map(|author| {
                let (app, uri, etag) = (app.clone(), format!("{uri}/authors"), etag.clone());
                tokio::spawn(async move {
                    app.put(&uri)
                        .token("ada")
                        .header("if-match", &etag)
                        .json(json!({"author_ids": [author]}))
                        .send()
                        .await
                        .unwrap()
                        .status_code()
                })
            })
            .collect();
        let mut won = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                StatusCode::OK => won += 1,
                status => assert_eq!(status, StatusCode::PRECONDITION_FAILED),
            }
        }
        assert_eq!(won, 1);
        assert_eq!(all_links(&app).await.len(), 1);
    })
    .await
    .unwrap();
}
