//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL.
//! Chạy trên cả hai — `./check.sh` làm việc đó.
//!
//! `TestDatabase::run` cho mỗi test một database trống. `TestApp` dựng module như server (migration → `start` → route
//! và tool → các lớp HTTP của core) rồi gọi qua REST và MCP thật.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Content;
use crate::service::{EntryChanges, EntryKind, EntryService, NewEntry};

const EDITOR: [&str; 3] = ["content.read", "content.write", "content.delete"];
const ADA: u128 = 0xada;
const BOB: u128 = 0xb0b;
const CAM: u128 = 0xca3;

/// `ada` có mọi quyền; `bob` chỉ đọc; `cam` đọc và viết nhưng không xoá.
pub(crate) async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", ADA, &EDITOR)
        .user("bob", BOB, &["content.read"])
        .user("cam", CAM, &["content.read", "content.write"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Chạy hết job đang chờ, gồm lượt đầu của job định kỳ (`restrictions_clean.rs`) mà mỗi app mới dựng có sẵn: sau đó test đếm
/// job chỉ còn thấy job của chính nó. Job định kỳ chạy mỗi ngày lúc 0 giờ UTC, nên đồng hồ đi tới ngay sau nửa đêm kế tiếp trước đã: không thì test
/// vặn đồng hồ một hai giờ sẽ gặp thêm một lượt của nó khi chạy vào cuối ngày.
pub(crate) async fn idle(app: TestApp) -> TestApp {
    const DAY: i64 = 24 * 3_600;
    let today = app.clock().now().as_unix_micros().div_euclid(1_000_000).rem_euclid(DAY);
    app.clock().advance(autoxide_kernel::time::Duration::from_secs(DAY - today + 60));
    while app.run_jobs().await.unwrap() > 0 {}
    app
}

pub(crate) async fn create(app: &TestApp, token: &str, body: Value) -> (StatusCode, Value) {
    let answer = app
        .post("/api/v1/content/entries")
        .token(token)
        .header("accept-language", "vi")
        .json(body)
        .send()
        .await
        .unwrap();
    (answer.status_code(), answer.json())
}

/// Tên các event trong bảng outbox của module, cũ trước.
pub(crate) async fn events(app: &TestApp) -> Vec<String> {
    let rows = autoxide_testkit::all_tenants(app.database())
        .read()
        .find::<OutboxRow>()
        .order_asc(OutboxRow::ID)
        .all()
        .await
        .unwrap();
    rows.into_iter().map(|row| row.name).collect()
}

/// Các cột của bảng outbox (`HelperTable::Events`) test này đọc. Chỉ dùng trong test, nên không khai ở
/// `Manifest::records`.
#[derive(autoxide_kernel::db::Record, Clone, Debug)]
#[record(table = "content_events", scope = tenant)]
pub(crate) struct OutboxRow {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    pub(crate) name: String,
}

#[tokio::test]
async fn tao_xem_sua_xoa_bai_viet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;

        // Tạo: slug làm từ tiêu đề, trạng thái nháp, `Location` trỏ tới mục mới.
        let (status, created) = create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "vi", "title": "Đường đến Đà Lạt"}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let entry = &created["data"];
        assert_eq!(entry["slug"], "duong-den-da-lat");
        assert_eq!(entry["status"], "draft");
        assert_eq!(entry["created_by"], Uuid::from_u128(ADA).to_string());
        let id = entry["id"].as_str().unwrap();
        let uri = format!("/api/v1/content/entries/{id}");

        // Xem: `ETag` là phiên bản, khớp `version` trong thân.
        let read = app.get(&uri).token("bob").send().await.unwrap();
        assert_eq!(read.status_code(), StatusCode::OK);
        let etag = read.header("etag").to_owned();
        assert_eq!(etag, format!("\"{}\"", read.json()["data"]["version"].as_str().unwrap()));

        // Sửa thiếu `If-Match`: 428.
        let change = json!({"title": "Đà Lạt mùa hoa", "excerpt": "Tóm tắt."});
        let missing = app.patch(&uri).token("ada").json(change.clone()).send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::PRECONDITION_REQUIRED);
        assert_eq!(missing.json()["code"], "precondition_required");

        // Sửa đúng phiên bản: được; slug giữ nguyên (không tự đổi khi đổi tiêu đề).
        let updated = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(change)
            .send()
            .await
            .unwrap();
        assert_eq!(updated.status_code(), StatusCode::OK, "{}", updated.json());
        assert_eq!(updated.json()["data"]["title"], "Đà Lạt mùa hoa");
        assert_eq!(updated.json()["data"]["slug"], "duong-den-da-lat");
        assert_eq!(updated.json()["data"]["excerpt"], "Tóm tắt.");
        let new_etag = updated.header("etag").to_owned();
        assert_ne!(new_etag, etag);

        // Phiên bản cũ: 412, cả khi sửa lẫn khi xoá.
        let stale = app
            .patch(&uri)
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"title": "Ghi đè"}))
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);
        let stale_delete =
            app.delete(&uri).token("ada").header("if-match", &etag).send().await.unwrap();
        assert_eq!(stale_delete.status_code(), StatusCode::PRECONDITION_FAILED);

        // Xoá đúng phiên bản, rồi không còn.
        let deleted =
            app.delete(&uri).token("ada").header("if-match", &new_etag).send().await.unwrap();
        assert_eq!(deleted.status_code(), StatusCode::NO_CONTENT);
        let gone = app.get(&uri).token("ada").header("accept-language", "vi").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(gone.json()["code"], "content.entry_not_found");
        assert_eq!(gone.json()["type"], format!("{}#content.entry_not_found", crate::ERROR_DOCS));
        assert_eq!(gone.json()["detail"], format!("Không có mục nội dung `{id}`."));

        // Mỗi lần ghi thành công một event, trong bảng outbox của module.
        assert_eq!(
            events(&app).await,
            ["content.entry_created", "content.entry_updated", "content.entry_deleted"]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_sach_phan_trang_va_loc_theo_loai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for (kind, title) in
            [("post", "Một"), ("page", "Giới thiệu"), ("post", "Hai"), ("post", "Ba")]
        {
            let (status, body) =
                create(&app, "ada", json!({"kind": kind, "locale": "vi", "title": title})).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }

        // Mới nhất trước, hai mục một trang, theo `next_cursor` tới hết.
        let mut titles = Vec::new();
        let mut uri = "/api/v1/content/entries?kind=post&limit=2".to_owned();
        loop {
            let page = app.get(&uri).token("bob").send().await.unwrap();
            assert_eq!(page.status_code(), StatusCode::OK, "{}", page.json());
            let page = page.json();
            for entry in page["data"].as_array().unwrap() {
                titles.push(entry["title"].as_str().unwrap().to_owned());
            }
            match page["pagination"]["next_cursor"].as_str() {
                Some(cursor) => {
                    uri = format!("/api/v1/content/entries?kind=post&limit=2&cursor={cursor}")
                }
                None => break,
            }
        }
        assert_eq!(titles, ["Ba", "Hai", "Một"]);

        let pages = app.get("/api/v1/content/entries?kind=page").token("bob").send().await.unwrap();
        assert_eq!(pages.json()["data"].as_array().unwrap().len(), 1);
        let all = app.get("/api/v1/content/entries").token("bob").send().await.unwrap();
        assert_eq!(all.json()["data"].as_array().unwrap().len(), 4);

        let wrong =
            app.get("/api/v1/content/entries?kind=video").token("bob").send().await.unwrap();
        assert!(wrong.status_code().is_client_error(), "{}", wrong.status_code());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn kiem_quyen_tung_viec() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = json!({"kind": "post", "locale": "vi", "title": "Bài"});

        // `bob` không có `content.write`; không token: 401.
        let (status, problem) = create(&app, "bob", post.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(problem["code"], "permission_denied");
        let anonymous = app.get("/api/v1/content/entries").send().await.unwrap();
        assert_eq!(anonymous.status_code(), StatusCode::UNAUTHORIZED);

        // `cam` viết được nhưng không xoá được.
        let (status, created) = create(&app, "cam", post).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let uri = format!("/api/v1/content/entries/{}", created["data"]["id"].as_str().unwrap());
        let refused = app.delete(&uri).token("cam").header("if-match", "*").send().await.unwrap();
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN);
        let edited = app
            .patch(&uri)
            .token("bob")
            .header("if-match", "*")
            .json(json!({"title": "Không được"}))
            .send()
            .await
            .unwrap();
        assert_eq!(edited.status_code(), StatusCode::FORBIDDEN);
        let removed = app.delete(&uri).token("ada").header("if-match", "*").send().await.unwrap();
        assert_eq!(removed.status_code(), StatusCode::NO_CONTENT);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn du_lieu_sai_bao_mot_lan_va_slug_trung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;

        // Mọi lỗi của dữ liệu vào báo cùng một lần.
        let (status, problem) = create(
            &app,
            "ada",
            json!({"kind": "post", "locale": "Tiếng Việt", "title": "  ", "slug": "Sai Slug"}),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["locale", "title", "slug"], "{problem}");

        // Tiêu đề không có chữ / số: phải gửi slug.
        let (status, problem) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "!!!"})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(problem["errors"][0]["field"], "slug");

        // Slug do người dùng đặt mà trùng (cùng loại + ngôn ngữ): 409 báo rõ; khác ngôn ngữ hay khác loại thì được.
        let first =
            json!({"kind": "post", "locale": "vi", "title": "Xin chào", "slug": "xin-chao"});
        assert_eq!(create(&app, "ada", first.clone()).await.0, StatusCode::CREATED);
        let (status, problem) = create(&app, "ada", first).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.slug_taken");
        assert_eq!(problem["detail"], "Đã có mục cùng loại, cùng ngôn ngữ dùng slug `xin-chao`.");
        let other_locale =
            json!({"kind": "post", "locale": "en", "title": "Xin chào", "slug": "xin-chao"});
        assert_eq!(create(&app, "ada", other_locale).await.0, StatusCode::CREATED);
        let other_kind =
            json!({"kind": "page", "locale": "vi", "title": "Xin chào", "slug": "xin-chao"});
        assert_eq!(create(&app, "ada", other_kind).await.0, StatusCode::CREATED);
    })
    .await
    .unwrap();
}

/// Slug tự sinh từ tiêu đề mà trùng thì thêm `-2`, `-3`…, theo từng cặp (loại, ngôn ngữ); slug tự đặt chiếm mất
/// ứng viên thì bị bỏ qua.
#[tokio::test]
async fn slug_tu_sinh_trung_thi_them_hau_to() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let slug_of = async |body: Value| {
            let (status, entry) = create(&app, "ada", body).await;
            assert_eq!(status, StatusCode::CREATED, "{entry}");
            entry["data"]["slug"].as_str().unwrap().to_owned()
        };
        let title = json!({"kind": "post", "locale": "vi", "title": "Xin chào"});
        assert_eq!(slug_of(title.clone()).await, "xin-chao");
        assert_eq!(slug_of(title.clone()).await, "xin-chao-2");
        // Người dùng đã đặt tay `xin-chao-3`: lần tự sinh sau nhảy qua nó.
        let manual = json!({"kind": "post", "locale": "vi", "title": "Khác", "slug": "xin-chao-3"});
        assert_eq!(slug_of(manual).await, "xin-chao-3");
        assert_eq!(slug_of(title.clone()).await, "xin-chao-4");
        // Khác loại, khác ngôn ngữ: slug riêng, không hậu tố.
        let page = json!({"kind": "page", "locale": "vi", "title": "Xin chào"});
        assert_eq!(slug_of(page).await, "xin-chao");
        let english = json!({"kind": "post", "locale": "en", "title": "Xin chào"});
        assert_eq!(slug_of(english).await, "xin-chao");
        // Quá 20 bản (hết lô ứng viên đầu): vẫn tìm được chỗ trống.
        for expected in 5..=25 {
            assert_eq!(slug_of(title.clone()).await, format!("xin-chao-{expected}"));
        }
    })
    .await
    .unwrap();
}

/// Ngôn ngữ: bỏ trống thì lấy mặc định; ngoài danh sách thì lỗi có `code` riêng, có bản dịch.
#[tokio::test]
async fn ngon_ngu_ngoai_danh_sach_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (status, problem) =
            create(&app, "ada", json!({"kind": "post", "locale": "fr", "title": "Bonjour"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(problem["code"], "content.locale_not_allowed");
        assert_eq!(
            problem["detail"],
            "Ngôn ngữ `fr` chưa được bật ở đây. Ngôn ngữ cho phép: vi, en."
        );
        // Không gửi `locale`: ngôn ngữ mặc định (`vi`).
        let (status, entry) =
            create(&app, "ada", json!({"kind": "post", "title": "Không ngôn ngữ"})).await;
        assert_eq!(status, StatusCode::CREATED, "{entry}");
        assert_eq!(entry["data"]["locale"], "vi");
    })
    .await
    .unwrap();
}

/// Cài đặt theo khách thắng cấu hình chung; đổi cài đặt có hiệu lực ngay; khách khác không bị ảnh hưởng.
#[tokio::test]
async fn ngon_ngu_theo_cai_dat_cua_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let settings = Arc::new(autoxide_testkit::FakeTenantSettings::default());
        let service = EntryService::with_book(
            Outbox::standalone("content", crate::events::all()),
            crate::addresses::AddressBook::plain(Some(settings.clone())),
        );
        let principal = Principal::new(Uuid::from_u128(ADA), EDITOR.map(str::to_owned));
        let new = |locale: Option<&str>| NewEntry {
            org_id: None,
            kind: EntryKind::Post,
            locale: locale.map(str::to_owned),
            title: "Tin".to_owned(),
            slug: None,
            excerpt: None,
            body: None,
        };
        settings.set(tenant.id(), "content.locales", "en, ja");
        settings.set(tenant.id(), "content.default_locale", "ja");
        // `vi` (mặc định chung) không còn được phép; bỏ trống thì lấy `ja` của khách.
        let error = service.create(&tenant, &principal, new(Some("vi"))).await.unwrap_err();
        assert_eq!(error.code(), "content.locale_not_allowed");
        let entry = service.create(&tenant, &principal, new(None)).await.unwrap();
        assert_eq!(entry.locale, "ja");
        // Gỡ cài đặt: về cấu hình chung (`vi`, `en`).
        settings.remove(tenant.id(), "content.locales");
        settings.remove(tenant.id(), "content.default_locale");
        assert_eq!(service.create(&tenant, &principal, new(None)).await.unwrap().locale, "vi");
    })
    .await
    .unwrap();
}

/// Thứ ghi đồng thời cần test đồng thời: mười request cùng tạo bài một tiêu đề, unique index không cho hai mục cùng
/// slug nên ra đúng mười slug khác nhau (`…`, `…-2`, … `…-10`), không request nào bị 409.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_tieu_de_cung_luc_ra_slug_khac_nhau() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let attempts: Vec<_> = (0..10)
            .map(|_| {
                let app = app.clone();
                tokio::spawn(async move {
                    let body = json!({"kind": "post", "locale": "vi", "title": "Cùng lúc"});
                    create(&app, "ada", body).await
                })
            })
            .collect();
        let mut slugs = Vec::new();
        for attempt in attempts {
            let (status, entry) = attempt.await.unwrap();
            assert_eq!(status, StatusCode::CREATED, "{entry}");
            slugs.push(entry["data"]["slug"].as_str().unwrap().to_owned());
        }
        slugs.sort();
        slugs.dedup();
        assert_eq!(slugs.len(), 10, "{slugs:?}");
        assert_eq!(events(&app).await.len(), 10);
    })
    .await
    .unwrap();
}

/// Cùng thế với slug người dùng tự đặt: mười request cùng một slug, unique index chỉ cho một qua, còn lại 409.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cung_slug_tu_dat_cung_luc_chi_mot_muc() {
    TestDatabase::run(async |test| {
        let app = Arc::new(app(test).await);
        let attempts: Vec<_> = (0..10)
            .map(|_| {
                let app = app.clone();
                tokio::spawn(async move {
                    let body = json!({
                        "kind": "post", "locale": "vi", "title": "Cùng lúc", "slug": "cung-luc"
                    });
                    create(&app, "ada", body).await.0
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
        assert_eq!(events(&app).await, ["content.entry_created"]);
    })
    .await
    .unwrap();
}

/// Nhiều người cùng sửa một mục với cùng một phiên bản: đúng một người thắng, còn lại 412.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sua_dong_thoi_cung_phien_ban_chi_mot_nguoi_thang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let principal = Principal::new(Uuid::from_u128(ADA), EDITOR.map(str::to_owned));
        let service =
            Arc::new(EntryService::new(Outbox::standalone("content", crate::events::all())));
        let new = NewEntry {
            org_id: None,
            kind: EntryKind::Post,
            locale: Some("vi".to_owned()),
            title: "Chung".to_owned(),
            slug: None,
            excerpt: None,
            body: None,
        };
        let entry = service.create(&tenant, &principal, new).await.unwrap();
        let attempts: Vec<_> = (0..8)
            .map(|index| {
                let (service, tenant, principal) =
                    (service.clone(), tenant.clone(), principal.clone());
                let changes =
                    EntryChanges { title: Some(format!("Sửa {index}")), ..Default::default() };
                tokio::spawn(async move {
                    service
                        .update(&tenant, &principal, entry.id, changes, Some(entry.updated_at))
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

/// REST và MCP dùng chung service: ghi qua REST, đọc qua tool, cùng dạng.
#[tokio::test]
async fn tool_mcp_doc_cung_du_lieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (_, created) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "MCP"})).await;
        let id = created["data"]["id"].clone();
        let bob = app.mcp("bob").await.unwrap();
        let listed = bob.call_tool(tool("content.list_entries", json!({}))).await.unwrap();
        let listed = listed.structured_content.unwrap();
        assert_eq!(listed["data"][0]["id"], id);
        assert!(listed["pagination"].is_object(), "{listed}");
        let one = bob.call_tool(tool("content.get_entry", json!({"id": id}))).await.unwrap();
        let one = one.structured_content.unwrap();
        assert_eq!(one["data"]["version"], created["data"]["version"], "{one}");
        bob.cancel().await.unwrap();

        // Trait cho module khác thấy cùng dữ liệu.
        let content = app.api::<dyn Content>().unwrap();
        let tenant = app.default_tenant();
        let id = Uuid::parse_str(id.as_str().unwrap()).unwrap();
        assert!(content.entry_exists(&tenant, id).await.unwrap());
        assert!(!content.entry_exists(&tenant, Uuid::now_v7()).await.unwrap());
    })
    .await
    .unwrap();
}

/// Hai khách trên một server, một ở database chung, một ở database riêng, cùng id người dùng: không khách nào thấy
/// gì của khách kia, qua bất kỳ route đọc hay tool nào.
#[tokio::test]
async fn khach_khong_thay_nhau() {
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
            let (status, created) =
                create(&app, owner, json!({"kind": "post", "locale": "vi", "title": marker})).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let id = created["data"]["id"].as_str().unwrap().to_owned();

            let leaks = leak_check(&app, other, &marker, &[("id", id.clone())]).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let uri = format!("/api/v1/content/entries/{id}");
            let removed =
                app.delete(&uri).token(other).header("if-match", "*").send().await.unwrap();
            assert_eq!(removed.status_code(), StatusCode::NOT_FOUND);
            let mine = app.get(&uri).token(owner).send().await.unwrap();
            assert_eq!(mine.json()["data"]["title"], marker);
        }
    })
    .await
    .unwrap();
}

/// Điều `cargo autoxide check` không thấy từ mã nguồn, hỏi thẳng database: mọi bảng thuộc module (`content_…`), không
/// foreign key ra ngoài, bảng cấp khách có `tenant_id` đứng đầu mọi key và index.
#[tokio::test]
async fn bang_theo_dung_luat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let connection = test.connect().await.unwrap();
        let ownership =
            autoxide_testkit::schema_ownership_violations(&connection, &app.module_names())
                .await
                .unwrap();
        assert_eq!(ownership, Vec::<String>::new());

        let snapshot = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        let control_plane = app.control_plane_tables();
        let tenancy = autoxide_testkit::schema_tenancy_violations(&snapshot, &control_plane);
        assert_eq!(tenancy, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Tài khoản `ada` bị xoá (event của `auth`): bài của `ada` ở lại nhưng mất dấu người tạo; bài của `bob` giữ nguyên.
/// Nhận event lần hai không đổi gì.
#[tokio::test]
async fn xoa_tai_khoan_bo_dau_nguoi_tao() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (_, mine) =
            create(&app, "ada", json!({"kind": "post", "locale": "vi", "title": "Của Ada"})).await;
        let (_, other) =
            create(&app, "cam", json!({"kind": "post", "locale": "vi", "title": "Của Cam"})).await;

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(ADA)}}),
        );
        crate::people::People::offline().handle(&deleted).await.unwrap();
        crate::people::People::offline().handle(&deleted).await.unwrap();

        let read = |id: &Value| format!("/api/v1/content/entries/{}", id.as_str().unwrap());
        let mine = app.get(&read(&mine["data"]["id"])).token("bob").send().await.unwrap();
        assert_eq!(mine.json()["data"]["created_by"], Value::Null);
        assert_eq!(mine.json()["data"]["title"], "Của Ada");
        let other = app.get(&read(&other["data"]["id"])).token("bob").send().await.unwrap();
        assert_eq!(other.json()["data"]["created_by"], Uuid::from_u128(CAM).to_string());
    })
    .await
    .unwrap();
}
