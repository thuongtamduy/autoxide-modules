//! Test đăng / gỡ / lưu trữ / khôi phục, quyền đăng trên chuyên mục / tác giả của bài đã đăng, hàm hàng loạt cho
//! module khác. Chạy trên SQLite và PostgreSQL như mọi test của module.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Outbox;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Content;
use crate::publish::Action;
use crate::service::{EntryKind, EntryService, NewEntry};
use crate::tests::{create, events};

const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền, kể cả đăng; `cam` đọc và viết nhưng không đăng; `bob` chỉ đọc.
async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &PUBLISHER)
        .user("bob", BOB, &["content.read"])
        .user("cam", CAM, &["content.read", "content.write"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// `POST /entries/{id}/<action>` với `If-Match` (bỏ trống: không gửi).
async fn act(
    app: &TestApp,
    token: &str,
    id: &str,
    action: &str,
    if_match: Option<&str>,
) -> (StatusCode, Value, String) {
    let mut request = app.post(&format!("/api/v1/content/entries/{id}/{action}")).token(token);
    if let Some(version) = if_match {
        request = request.header("if-match", version);
    }
    let answer = request.send().await.unwrap();
    let etag = answer.header("etag").to_owned();
    (answer.status_code(), answer.json(), etag)
}

async fn new_post(app: &TestApp, title: &str, slug: Option<&str>) -> (String, String) {
    let mut body = json!({"kind": "post", "locale": "vi", "title": title});
    if let Some(slug) = slug {
        body["slug"] = json!(slug);
    }
    let (status, created) = create(app, "ada", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let data = &created["data"];
    (data["id"].as_str().unwrap().to_owned(), format!("\"{}\"", data["version"].as_str().unwrap()))
}

async fn patch(app: &TestApp, id: &str, etag: &str, change: Value) -> (StatusCode, Value, String) {
    let answer = app
        .patch(&format!("/api/v1/content/entries/{id}"))
        .token("ada")
        .header("if-match", etag)
        .json(change)
        .send()
        .await
        .unwrap();
    let etag = answer.header("etag").to_owned();
    (answer.status_code(), answer.json(), etag)
}

fn uuid(id: &str) -> Uuid {
    Uuid::parse_str(id).unwrap()
}

#[tokio::test]
async fn dang_sua_dang_lai_go_luu_tru_khoi_phuc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let content = app.api::<dyn Content>().unwrap();
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "Đà Lạt", None).await;
        let entry_id = uuid(&id);

        // Thiếu `If-Match`: 428; phiên bản cũ: 412 (sau khi sửa).
        let (status, problem, _) = act(&app, "ada", &id, "publish", None).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{problem}");

        // Nháp: module khác không thấy.
        assert_eq!(content.published_entries(&tenant, &[entry_id]).await.unwrap(), vec![]);

        // Đăng: trạng thái, ngày đăng, ETag mới.
        let (status, published, etag) = act(&app, "ada", &id, "publish", Some(&etag)).await;
        assert_eq!(status, StatusCode::OK, "{published}");
        let data = &published["data"];
        assert_eq!(data["status"], "published");
        assert_eq!(data["has_unpublished_changes"], false);
        let first_published_at = data["published_at"].clone();
        assert!(first_published_at.is_string(), "{data}");
        assert_eq!(etag, format!("\"{}\"", data["version"].as_str().unwrap()));
        let seen = content.published_entries(&tenant, &[entry_id]).await.unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].title.as_str(), seen[0].slug.as_str()), ("Đà Lạt", "da-lat"));
        assert_eq!((seen[0].kind.as_str(), seen[0].locale.as_str()), ("post", "vi"));

        // Sửa bản nháp: người đọc vẫn thấy bản cũ, cờ bật.
        let (status, edited, edited_etag) =
            patch(&app, &id, &etag, json!({"title": "Đà Lạt mùa hoa", "slug": "da-lat-mua-hoa"}))
                .await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(edited["data"]["status"], "published");
        assert_eq!(edited["data"]["has_unpublished_changes"], true);
        let seen = content.published_entries(&tenant, &[entry_id]).await.unwrap();
        assert_eq!((seen[0].title.as_str(), seen[0].slug.as_str()), ("Đà Lạt", "da-lat"));

        // Phiên bản trước khi sửa: 412.
        let (status, problem, _) = act(&app, "ada", &id, "publish", Some(&etag)).await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{problem}");

        // Đăng lại: bản mới tới người đọc, ngày đăng giữ nguyên.
        let (status, again, etag) = act(&app, "ada", &id, "publish", Some(&edited_etag)).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["data"]["has_unpublished_changes"], false);
        assert_eq!(again["data"]["published_at"], first_published_at);
        let seen = content.published_entries(&tenant, &[entry_id]).await.unwrap();
        assert_eq!(
            (seen[0].title.as_str(), seen[0].slug.as_str()),
            ("Đà Lạt mùa hoa", "da-lat-mua-hoa")
        );

        // Gỡ: thành nháp, người đọc không thấy; gỡ lần hai: 409.
        let (status, down, etag) = act(&app, "ada", &id, "unpublish", Some(&etag)).await;
        assert_eq!(status, StatusCode::OK, "{down}");
        assert_eq!(down["data"]["status"], "draft");
        assert_eq!(down["data"]["published_at"], first_published_at);
        assert_eq!(content.published_entries(&tenant, &[entry_id]).await.unwrap(), vec![]);
        let (status, problem, _) = act(&app, "ada", &id, "unpublish", Some("*")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.not_published");
        // Khôi phục khi chưa lưu trữ: 409.
        let (status, problem, _) = act(&app, "ada", &id, "unarchive", Some("*")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.not_archived");

        // Đăng rồi lưu trữ: gỡ luôn bản đã đăng; lưu trữ lần hai: 409.
        let (_, _, etag) = act(&app, "ada", &id, "publish", Some(&etag)).await;
        let (status, archived, etag) = act(&app, "ada", &id, "archive", Some(&etag)).await;
        assert_eq!(status, StatusCode::OK, "{archived}");
        assert_eq!(archived["data"]["status"], "archived");
        assert_eq!(content.published_entries(&tenant, &[entry_id]).await.unwrap(), vec![]);
        let (status, problem, _) = act(&app, "ada", &id, "archive", Some("*")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.already_archived");

        // Khôi phục: về nháp, chưa đăng.
        let (status, back, etag) = act(&app, "ada", &id, "unarchive", Some(&etag)).await;
        assert_eq!(status, StatusCode::OK, "{back}");
        assert_eq!(back["data"]["status"], "draft");
        assert_eq!(content.published_entries(&tenant, &[entry_id]).await.unwrap(), vec![]);

        // Lưu trữ thẳng từ nháp, rồi đăng thẳng từ lưu trữ.
        let (_, _, etag) = act(&app, "ada", &id, "archive", Some(&etag)).await;
        let (status, published, _) = act(&app, "ada", &id, "publish", Some(&etag)).await;
        assert_eq!(status, StatusCode::OK, "{published}");
        assert_eq!(published["data"]["status"], "published");

        // Danh sách cũng trả trạng thái.
        let list = app.get("/api/v1/content/entries").token("bob").send().await.unwrap().json();
        assert_eq!(list["data"][0]["status"], "published");
        assert_eq!(list["data"][0]["has_unpublished_changes"], false);

        // Mục không có: 404.
        let (status, problem, _) =
            act(&app, "ada", &Uuid::now_v7().to_string(), "publish", Some("*")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(problem["code"], "content.entry_not_found");

        // Mỗi lần đổi trạng thái một event, cùng transaction.
        let names = events(&app).await;
        let status_events: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !matches!(*name, "content.entry_created" | "content.entry_updated"))
            // Chuyển hướng tự động có event riêng (`redirects_auto_tests.rs`).
            .filter(|name| !name.starts_with("content.redirect_"))
            .collect();
        assert_eq!(
            status_events,
            [
                "content.entry_published",
                "content.entry_published",
                // Đăng lại với slug mới: địa chỉ đã đăng đổi.
                "content.published_paths_changed",
                "content.entry_unpublished",
                "content.entry_published",
                "content.entry_archived",
                "content.entry_unarchived",
                "content.entry_archived",
                "content.entry_published",
            ]
        );
    })
    .await
    .unwrap();
}

/// Chỉ người có `content.publish` đổi được trạng thái, và đổi chuyên mục / thẻ / tác giả của bài đang đăng (chúng hiện
/// ngay cho người đọc). Bài nháp thì `content.write` là đủ.
#[tokio::test]
async fn quyen_dang_va_chuyen_muc_tac_gia_cua_bai_da_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "Bài", None).await;
        for action in ["publish", "unpublish", "archive", "unarchive"] {
            let (status, problem, _) = act(&app, "cam", &id, action, Some("*")).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{action}: {problem}");
            assert_eq!(problem["code"], "permission_denied");
        }
        let tag = app
            .post("/api/v1/content/terms")
            .token("ada")
            .json(json!({"kind": "tag", "translations": [{"locale": "vi", "name": "Thẻ"}]}))
            .send()
            .await
            .unwrap()
            .json()["data"]["id"]
            .clone();
        let author = app
            .post("/api/v1/content/authors")
            .token("ada")
            .json(json!({"name": "Tác giả"}))
            .send()
            .await
            .unwrap()
            .json()["data"]["id"]
            .clone();
        let terms_uri = format!("/api/v1/content/entries/{id}/terms");
        let authors_uri = format!("/api/v1/content/entries/{id}/authors");
        let put = |uri: &str, token: &str, if_match: Option<&str>, body: Value| {
            let mut request = app.put(uri).token(token).json(body);
            if let Some(version) = if_match {
                request = request.header("if-match", version);
            }
            async move {
                let answer = request.send().await.unwrap();
                let etag = answer.header("etag").to_owned();
                (answer.status_code(), answer.json(), etag)
            }
        };

        // Bài nháp: `cam` gắn được. Thiếu `If-Match`: 428.
        let (status, _, _) = put(&terms_uri, "cam", None, json!({"term_ids": [tag]})).await;
        assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
        let (status, set, etag) =
            put(&terms_uri, "cam", Some(&etag), json!({"term_ids": [tag]})).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        // PUT đổi phiên bản của mục: phiên bản cũ không còn dùng được; ETag mới dùng tiếp được.
        let (status, _, _) =
            put(&authors_uri, "cam", Some(&format!("\"{}\"", 1)), json!({"author_ids": [author]}))
                .await;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED);
        let (status, set, etag) =
            put(&authors_uri, "cam", Some(&etag), json!({"author_ids": [author]})).await;
        assert_eq!(status, StatusCode::OK, "{set}");
        let read =
            app.get(&format!("/api/v1/content/entries/{id}")).token("cam").send().await.unwrap();
        assert_eq!(read.header("etag"), etag);

        // Đăng; từ đây `cam` không đổi được chuyên mục / tác giả nữa, `ada` thì được.
        let (status, _, etag) = act(&app, "ada", &id, "publish", Some(&etag)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, problem, _) = put(&terms_uri, "cam", Some("*"), json!({"term_ids": []})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
        assert_eq!(problem["code"], "permission_denied");
        let (status, _, _) = put(&authors_uri, "cam", Some("*"), json!({"author_ids": []})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, etag) = put(&terms_uri, "ada", Some(&etag), json!({"term_ids": []})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = put(&authors_uri, "ada", Some(&etag), json!({"author_ids": []})).await;
        assert_eq!(status, StatusCode::OK);
        // Danh sách không đổi khi bị từ chối: chỉ lần của `ada` có hiệu lực.
        let terms = app.get(&terms_uri).token("bob").send().await.unwrap().json();
        assert_eq!(terms["data"]["terms"], json!([]));

        // Sửa bản nháp vẫn chỉ cần `content.write`.
        let edited = app
            .patch(&format!("/api/v1/content/entries/{id}"))
            .token("cam")
            .header("if-match", "*")
            .json(json!({"excerpt": "Tóm tắt."}))
            .send()
            .await
            .unwrap();
        assert_eq!(edited.status_code(), StatusCode::OK, "{}", edited.json());
        assert_eq!(edited.json()["data"]["has_unpublished_changes"], true);
    })
    .await
    .unwrap();
}

/// Bản nháp đổi slug mà chưa đăng lại: slug cũ vẫn là địa chỉ của bài đang đăng, mục khác không đăng chồng lên được.
/// Xoá bài đang đăng thì bỏ luôn bản đã đăng, slug thành trống.
#[tokio::test]
async fn slug_dang_giu_cho_toi_khi_dang_lai_hay_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (first, etag) = new_post(&app, "Một", Some("dia-chi")).await;
        let (_, _, etag) = act(&app, "ada", &first, "publish", Some(&etag)).await;
        let (status, _, etag) = patch(&app, &first, &etag, json!({"slug": "dia-chi-moi"})).await;
        assert_eq!(status, StatusCode::OK);
        let (second, second_etag) = new_post(&app, "Hai", Some("dia-chi")).await;
        let (status, problem, _) = act(&app, "ada", &second, "publish", Some(&second_etag)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.slug_taken");
        // Lỗi không đổi gì: mục hai vẫn là nháp, cùng phiên bản.
        let read = app
            .get(&format!("/api/v1/content/entries/{second}"))
            .token("bob")
            .send()
            .await
            .unwrap();
        assert_eq!(read.json()["data"]["status"], "draft");
        assert_eq!(read.header("etag"), second_etag);

        // Xoá mục một (đang đăng): bản đã đăng đi theo, mục hai đăng được.
        let deleted = app
            .delete(&format!("/api/v1/content/entries/{first}"))
            .token("ada")
            .header("if-match", &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        let content = app.api::<dyn Content>().unwrap();
        let tenant = app.default_tenant();
        assert_eq!(content.published_entries(&tenant, &[uuid(&first)]).await.unwrap(), vec![]);
        let (status, problem, _) = act(&app, "ada", &second, "publish", Some(&second_etag)).await;
        assert_eq!(status, StatusCode::OK, "{problem}");
    })
    .await
    .unwrap();
}

/// Hàm hàng loạt cho module khác: chỉ bài đang đăng của đúng khách, id lặp tính một lần, theo thứ tự id.
#[tokio::test]
async fn ham_hang_loat_chi_tra_bai_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let content = app.api::<dyn Content>().unwrap();
        let tenant = app.default_tenant();
        let mut published = Vec::new();
        for title in ["Một", "Hai", "Ba"] {
            let (id, etag) = new_post(&app, title, None).await;
            act(&app, "ada", &id, "publish", Some(&etag)).await;
            published.push(uuid(&id));
        }
        let (draft, _) = new_post(&app, "Nháp", None).await;
        let (archived, etag) = new_post(&app, "Lưu trữ", None).await;
        act(&app, "ada", &archived, "archive", Some(&etag)).await;
        let mut ids = vec![published[2], uuid(&draft), published[0], uuid(&archived)];
        ids.extend([published[1], published[0], Uuid::now_v7()]);
        let seen = content.published_entries(&tenant, &ids).await.unwrap();
        let mut expected = published.clone();
        expected.sort();
        assert_eq!(seen.iter().map(|entry| entry.id).collect::<Vec<_>>(), expected);
        assert_eq!(content.published_entries(&tenant, &[]).await.unwrap(), vec![]);
        // Nhiều hơn một lô vẫn đủ.
        let many: Vec<Uuid> =
            (0..1200).map(|_| Uuid::now_v7()).chain(published.iter().copied()).collect();
        assert_eq!(content.published_entries(&tenant, &many).await.unwrap().len(), 3);
    })
    .await
    .unwrap();
}

/// Hai khách: không đăng / gỡ được bài của nhau, hàm hàng loạt không trả bài của khách kia, route đọc không lộ.
#[tokio::test]
async fn khach_khong_dang_duoc_bai_cua_nhau() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let content = app.api::<dyn Content>().unwrap();
        for (owner, other) in [("token-shared", "token-own"), ("token-own", "token-shared")] {
            let marker = format!("PUBLISHED-{owner}");
            let (status, created) =
                create(&app, owner, json!({"kind": "post", "locale": "vi", "title": marker})).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();
            for action in ["publish", "archive"] {
                let (status, _, _) = act(&app, other, &id, action, Some("*")).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
            }
            let (status, _, _) = act(&app, owner, &id, "publish", Some("*")).await;
            assert_eq!(status, StatusCode::OK);
            let (status, _, _) = act(&app, other, &id, "unpublish", Some("*")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let put = app
                .put(&format!("/api/v1/content/entries/{id}/terms"))
                .token(other)
                .header("if-match", "*")
                .json(json!({"term_ids": []}))
                .send()
                .await
                .unwrap();
            assert_eq!(put.status_code(), StatusCode::NOT_FOUND);

            let other_tenant = app.tenant(other.trim_start_matches("token-")).await.unwrap();
            assert_eq!(
                content.published_entries(&other_tenant, &[uuid(&id)]).await.unwrap(),
                vec![]
            );
            let own_tenant = app.tenant(owner.trim_start_matches("token-")).await.unwrap();
            assert_eq!(
                content.published_entries(&own_tenant, &[uuid(&id)]).await.unwrap().len(),
                1
            );
            let leaks = leak_check(&app, other, &marker, &[("id", id.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
    })
    .await
    .unwrap();
}

fn service() -> Arc<EntryService> {
    let events = crate::events::all().into_iter().chain(crate::publish::events());
    Arc::new(EntryService::new(Outbox::standalone("content", events)))
}

/// Nhiều lệnh đổi trạng thái cùng một phiên bản tới cùng lúc: đúng một lệnh thắng, còn lại 412 — không có hai lần
/// đăng / gỡ chồng nhau.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_trang_thai_dong_thoi_chi_mot_lenh_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let principal = Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned));
        let service = service();
        let new = NewEntry {
            org_id: None,
            kind: EntryKind::Post,
            locale: Some("vi".to_owned()),
            title: "Cùng lúc".to_owned(),
            slug: None,
            excerpt: None,
            body: None,
        };
        let entry = service.create(&tenant, &principal, new).await.unwrap();
        let actions = [Action::Publish, Action::Archive];
        let attempts: Vec<_> = (0..8)
            .map(|index| {
                let (service, tenant, principal) =
                    (service.clone(), tenant.clone(), principal.clone());
                let action = actions[index % 2];
                tokio::spawn(async move {
                    service
                        .change_status(
                            &tenant,
                            &principal,
                            entry.id,
                            action,
                            Some(entry.updated_at),
                        )
                        .await
                })
            })
            .collect();
        let mut won = Vec::new();
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(after) => won.push(after),
                Err(error) => assert_eq!(error.code(), "precondition_failed"),
            }
        }
        assert_eq!(won.len(), 1);
        // Bản đã đăng khớp trạng thái của lệnh thắng.
        let content = app.api::<dyn Content>().unwrap();
        let seen = content.published_entries(&tenant, &[entry.id]).await.unwrap();
        assert_eq!(seen.len(), usize::from(won[0].status == "published"));
    })
    .await
    .unwrap();
}

/// Đặt chuyên mục khác nhau cùng một phiên bản cùng lúc: đúng một lệnh thắng (có `If-Match` nên không ghi đè lặng
/// lẽ). Đặt lại đúng danh sách cũ thì không đổi phiên bản.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dat_chuyen_muc_dong_thoi_cung_phien_ban_chi_mot_lenh_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "Bài", None).await;
        let mut tags = Vec::new();
        for index in 0..6 {
            let answer = app
                .post("/api/v1/content/terms")
                .token("ada")
                .json(json!({"kind": "tag", "translations": [{"locale": "vi", "name": format!("Thẻ {index}")}]}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
            tags.push(answer.json()["data"]["id"].clone());
        }
        // Danh sách như cũ (rỗng): được, phiên bản giữ nguyên.
        let same = app
            .put(&format!("/api/v1/content/entries/{id}/terms"))
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"term_ids": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(same.status_code(), StatusCode::OK);
        assert_eq!(same.header("etag"), etag);
        let app = Arc::new(app);
        let attempts: Vec<_> = tags
            .into_iter()
            .map(|tag| {
                let (app, id, etag) = (app.clone(), id.clone(), etag.clone());
                tokio::spawn(async move {
                    app.put(&format!("/api/v1/content/entries/{id}/terms"))
                        .token("ada")
                        .header("if-match", &etag)
                        .json(json!({"term_ids": [tag]}))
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
    })
    .await
    .unwrap();
}

/// Bản ghi outbox kèm payload, để xem nội dung event.
#[derive(autoxide_kernel::db::Record, Clone, Debug)]
#[record(table = "content_events", scope = tenant)]
struct OutboxPayload {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: autoxide_kernel::db::TenantKey,
    name: String,
    payload: String,
}

/// Payload (JSON) các event tên `name`, cũ trước.
pub(crate) async fn payloads(app: &TestApp, name: &str) -> Vec<Value> {
    use autoxide_kernel::db::Queries as _;
    let rows = autoxide_testkit::all_tenants(app.database())
        .read()
        .find::<OutboxPayload>()
        .order_asc(OutboxPayload::ID)
        .all()
        .await
        .unwrap();
    rows.into_iter()
        .filter(|row| row.name == name)
        .map(|row| serde_json::from_str(&row.payload).unwrap())
        .collect()
}

/// Event gỡ / lưu trữ / xoá mang slug của BẢN ĐÃ ĐĂNG (có thể khác bản nháp) để website xoá cache đúng địa chỉ.
#[tokio::test]
async fn event_mang_dia_chi_da_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "Cũ", Some("dia-chi-cu")).await;
        let (_, _, etag) = act(&app, "ada", &id, "publish", Some(&etag)).await;
        let (_, _, etag) = patch(&app, &id, &etag, json!({"slug": "dia-chi-moi"})).await;
        let (_, _, etag) = act(&app, "ada", &id, "unpublish", Some(&etag)).await;
        let unpublished = payloads(&app, "content.entry_unpublished").await;
        assert_eq!(
            unpublished[0]["before"]["published"]["slug"], "dia-chi-cu",
            "{}",
            unpublished[0]
        );
        assert_eq!(unpublished[0]["before"]["has_unpublished_changes"], true);
        assert_eq!(unpublished[0]["after"]["published"], Value::Null);
        assert_eq!(unpublished[0]["after"]["status"], "draft");
        let published = payloads(&app, "content.entry_published").await;
        assert_eq!(published[0]["before"]["published"], Value::Null);
        assert_eq!(published[0]["after"]["published"]["slug"], "dia-chi-cu");

        // Đăng lại (slug mới), đổi slug nháp lần nữa, rồi xoá: event gỡ (after rỗng) mang slug đã đăng, rồi event xoá.
        let (_, _, etag) = act(&app, "ada", &id, "publish", Some(&etag)).await;
        let (_, _, etag) = patch(&app, &id, &etag, json!({"slug": "dia-chi-nhap"})).await;
        let deleted = app
            .delete(&format!("/api/v1/content/entries/{id}"))
            .token("ada")
            .header("if-match", &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        let unpublished = payloads(&app, "content.entry_unpublished").await;
        assert_eq!(unpublished.len(), 2);
        assert_eq!(unpublished[1]["before"]["published"]["slug"], "dia-chi-moi");
        assert_eq!(unpublished[1]["after"], Value::Null);
        let names: Vec<String> = events(&app)
            .await
            .into_iter()
            .filter(|name| !name.starts_with("content.redirect_"))
            .collect();
        assert_eq!(
            &names[names.len() - 2..],
            ["content.entry_unpublished", "content.entry_deleted"]
        );
    })
    .await
    .unwrap();
}

/// Bài lưu trữ không hiện cho người đọc: đổi chuyên mục / tác giả chỉ cần `content.write`.
#[tokio::test]
async fn bai_luu_tru_chi_can_quyen_viet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, etag) = new_post(&app, "Lưu trữ", None).await;
        let (status, _, _) = act(&app, "ada", &id, "archive", Some(&etag)).await;
        assert_eq!(status, StatusCode::OK);
        for (path, body) in
            [("terms", json!({"term_ids": []})), ("authors", json!({"author_ids": []}))]
        {
            let answer = app
                .put(&format!("/api/v1/content/entries/{id}/{path}"))
                .token("cam")
                .header("if-match", "*")
                .json(body)
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{path}: {}", answer.json());
        }
    })
    .await
    .unwrap();
}

/// Đăng lại mục A (trả slug cũ) cùng lúc mục B đăng vào đúng slug đó: B thắng nếu A trả xong trước, không thì 409 và B
/// vẫn là nháp; không bao giờ hai bản đã đăng cùng slug, A luôn đăng được.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dang_tranh_slug_da_dang_khong_trung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let principal = Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned));
        let service = service();
        let content = app.api::<dyn Content>().unwrap();
        for round in 0..5 {
            let slug = format!("tranh-{round}");
            let (a, a_etag) = new_post(&app, "A", Some(&slug)).await;
            let (_, _, a_etag) = act(&app, "ada", &a, "publish", Some(&a_etag)).await;
            let (_, _, _) = patch(&app, &a, &a_etag, json!({"slug": format!("{slug}-a")})).await;
            let (b, _) = new_post(&app, "B", Some(&slug)).await;
            let (a, b) = (uuid(&a), uuid(&b));
            let tasks: Vec<_> = [a, b]
                .into_iter()
                .map(|id| {
                    let (service, tenant, principal) =
                        (service.clone(), tenant.clone(), principal.clone());
                    tokio::spawn(async move {
                        service.change_status(&tenant, &principal, id, Action::Publish, None).await
                    })
                })
                .collect();
            let mut results = Vec::new();
            for task in tasks {
                results.push(task.await.unwrap());
            }
            assert!(results[0].is_ok(), "vòng {round}: A phải đăng được");
            let seen = content.published_entries(&tenant, &[a, b]).await.unwrap();
            match &results[1] {
                Ok(_) => assert_eq!(seen.len(), 2, "vòng {round}"),
                Err(error) => {
                    assert_eq!(error.code(), "content.slug_taken", "vòng {round}");
                    assert_eq!(seen.len(), 1);
                    let read = app
                        .get(&format!("/api/v1/content/entries/{b}"))
                        .token("bob")
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(read.json()["data"]["status"], "draft");
                }
            }
            let mut slugs: Vec<&str> = seen.iter().map(|entry| entry.slug.as_str()).collect();
            slugs.dedup();
            assert_eq!(slugs.len(), seen.len());
        }
    })
    .await
    .unwrap();
}

/// Sửa nháp và đăng cùng lúc (không `If-Match`): chạy lần lượt nhờ khoá dòng, nên cờ `has_unpublished_changes` luôn
/// khớp việc bản nháp có khác bản đã đăng hay không.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sua_va_dang_dong_thoi_co_khop() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let principal = Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned));
        let service = service();
        let content = app.api::<dyn Content>().unwrap();
        for round in 0..5 {
            let (id, etag) = new_post(&app, &format!("Vòng {round}"), None).await;
            act(&app, "ada", &id, "publish", Some(&etag)).await;
            let id = uuid(&id);
            let editor = {
                let (service, tenant, principal) =
                    (service.clone(), tenant.clone(), principal.clone());
                let changes = crate::service::EntryChanges {
                    title: Some(format!("Sửa {round}")),
                    ..Default::default()
                };
                tokio::spawn(
                    async move { service.update(&tenant, &principal, id, changes, None).await },
                )
            };
            let publisher = {
                let (service, tenant, principal) =
                    (service.clone(), tenant.clone(), principal.clone());
                tokio::spawn(async move {
                    service.change_status(&tenant, &principal, id, Action::Publish, None).await
                })
            };
            editor.await.unwrap().unwrap();
            publisher.await.unwrap().unwrap();
            let entry = service
                .get(&tenant, &Principal::with_all_permissions(Uuid::nil()), id)
                .await
                .unwrap();
            let seen = content.published_entries(&tenant, &[id]).await.unwrap();
            assert_eq!(entry.has_unpublished_changes, seen[0].title != entry.title, "vòng {round}");
        }
    })
    .await
    .unwrap();
}

/// Bấm "Lưu" mà không đổi gì: không phiên bản mới, không event, không báo "có thay đổi chưa đăng", lịch đã duyệt còn đúng.
/// Phiên bản cũ vẫn bị từ chối.
#[tokio::test]
async fn luu_y_nguyen_khong_phai_la_sua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (id, first) = new_post(&app, "Giữ nguyên", Some("giu-nguyen")).await;
        let (_, before, etag) = act(&app, "ada", &id, "publish", Some(&first)).await;
        let events = crate::tests::events(&app).await.len();
        let same = json!({
            "title": "Giữ nguyên",
            "slug": "giu-nguyen",
            "excerpt": before["data"]["excerpt"],
            "body": before["data"]["body"],
        });
        for body in [json!({}), same] {
            let (status, after, version) = patch(&app, &id, &etag, body.clone()).await;
            assert_eq!(status, StatusCode::OK, "{after}");
            assert_eq!(version, etag);
            assert_eq!(after["data"]["has_unpublished_changes"], false);
            assert_eq!(patch(&app, &id, &first, body).await.0, StatusCode::PRECONDITION_FAILED);
        }
        assert_eq!(crate::tests::events(&app).await.len(), events);
        let (_, after, _) = patch(&app, &id, &etag, json!({"title": "Đổi"})).await;
        assert_eq!(after["data"]["has_unpublished_changes"], true);
    })
    .await
    .unwrap();
}
