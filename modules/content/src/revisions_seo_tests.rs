//! Test phiên bản (C9) giữ SEO nháp (C13): bản lưu mang SEO lúc đó, khôi phục đưa SEO nháp về (gắn / gỡ ảnh như lệnh
//! sửa SEO), bản cũ không có SEO thì khôi phục giữ SEO hiện tại. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::revisions::Revision;
use crate::seo_tests::{PNG, app, attached, get_seo, new_post, put_seo, set, upload};

/// Lưu một bản ngay (`POST …/revisions`), trả id.
async fn save(app: &TestApp, id: &str) -> String {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/revisions"))
        .token("ada")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
    answer.json()["data"]["id"].as_str().unwrap().to_owned()
}

/// Khôi phục bản `revision` với `If-Match` `etag`; trả (mã, thân, ETag mới).
async fn restore(
    app: &TestApp,
    id: &str,
    revision: &str,
    etag: &str,
) -> (StatusCode, Value, String) {
    let answer = app
        .post(&format!("/api/v1/content/entries/{id}/revisions/{revision}/restore"))
        .token("ada")
        .header("if-match", etag)
        .send()
        .await
        .unwrap();
    let etag = answer.header("etag").to_owned();
    (answer.status_code(), answer.json(), etag)
}

/// Mọi bản của mục, cũ trước.
async fn revisions(tenant: &TenantContext, id: &str) -> Vec<Revision> {
    tenant
        .db()
        .read_latest()
        .find::<Revision>()
        .filter(Revision::ENTRY_ID.eq(Uuid::parse_str(id).unwrap()))
        .order_asc(Revision::ID)
        .all()
        .await
        .unwrap()
}

/// SEO ghi trong bản, dạng JSON.
fn seo_of(revision: &Revision) -> Value {
    serde_json::from_str(revision.seo.as_deref().expect("bản mới luôn có SEO")).unwrap()
}

fn seo_body(title: &str, noindex: bool, image: &str) -> Value {
    json!({
        "meta_title": title,
        "meta_description": "Mô tả",
        "canonical_url": "",
        "noindex": noindex,
        "og_file_id": image,
        "featured_file_id": null,
    })
}

/// Bản lưu mang SEO nháp lúc đó (kể cả mục chưa đặt SEO: SEO rỗng); khôi phục đưa SEO nháp về đúng bản, gắn lại ảnh
/// đã gỡ, gỡ ảnh không còn dùng; bản `auto` trước khi khôi phục giữ SEO đang có để hoàn tác được.
#[tokio::test]
async fn khoi_phuc_dua_seo_nhap_ve_ban_da_luu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Đà Lạt").await;
        let image_a = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let image_b = upload(&app, "ada", "b.png", "image/png", PNG).await;

        // Mục chưa đặt SEO: bản `created` mang SEO rỗng, không phải NULL.
        let created = revisions(&tenant, &id).await;
        assert_eq!(created.len(), 1);
        assert_eq!(seo_of(&created[0])["meta_title"], "");

        let (status, put, etag) =
            put_seo(&app, "ada", &id, &etag, seo_body("A", false, &image_a)).await;
        assert_eq!(status, StatusCode::OK, "{put}");
        let first = save(&app, &id).await;
        let (status, put, etag) =
            put_seo(&app, "ada", &id, &etag, seo_body("B", true, &image_b)).await;
        assert_eq!(status, StatusCode::OK, "{put}");
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&image_b]), "A đã gỡ");

        let all = revisions(&tenant, &id).await;
        let saved = all.iter().find(|r| r.id.to_string() == first).unwrap();
        assert_eq!(seo_of(saved)["meta_title"], "A");
        assert_eq!(seo_of(saved)["og_file_id"], image_a);

        let (status, restored, new_etag) = restore(&app, &id, &first, &etag).await;
        assert_eq!(status, StatusCode::OK, "{restored}");
        let (status, read, read_etag) = get_seo(&app, "ada", &id).await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert_eq!(read["data"]["draft"]["meta_title"], "A");
        assert_eq!(read["data"]["draft"]["noindex"], false);
        assert_eq!(read["data"]["draft"]["og_file_id"], image_a);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&image_a]), "A gắn lại, B gỡ");
        // Mục trả về mang phiên bản sau cả bước SEO: dùng được ngay cho `If-Match` kế tiếp.
        assert_eq!(new_etag, read_etag);

        // Bản "trước khi khôi phục" (auto) giữ SEO B; bản `restored` mang SEO A.
        let all = revisions(&tenant, &id).await;
        let auto = all.iter().rfind(|r| r.reason == "auto").expect("có bản auto");
        assert_eq!(seo_of(auto)["meta_title"], "B");
        let last = all.last().unwrap();
        assert_eq!(last.reason, "restored");
        assert_eq!(seo_of(last)["meta_title"], "A");

        // Hoàn tác được: khôi phục bản auto đưa SEO B về.
        let (status, again, _) = restore(&app, &id, &auto.id.to_string(), &new_etag).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        let (_, read, _) = get_seo(&app, "ada", &id).await;
        assert_eq!(read["data"]["draft"]["meta_title"], "B");
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&image_b]));
    })
    .await
    .unwrap();
}

/// Bản lưu trước khi phiên bản giữ SEO (`seo` NULL): khôi phục giữ nguyên SEO hiện tại, chữ vẫn khôi phục.
#[tokio::test]
async fn ban_cu_khong_co_seo_giu_seo_hien_tai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, etag) = new_post(&app, "ada", "Tiêu đề cũ").await;
        let image = upload(&app, "ada", "a.png", "image/png", PNG).await;
        let old = save(&app, &id).await;
        // Giả lập bản cũ: xoá SEO khỏi bản.
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<Revision>()
            .set(Revision::SEO, None)
            .filter(Revision::ID.eq(Uuid::parse_str(&old).unwrap()))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let (status, _, etag) =
            put_seo(&app, "ada", &id, &etag, seo_body("Hiện tại", false, &image)).await;
        assert_eq!(status, StatusCode::OK);
        let patch = app
            .patch(&format!("/api/v1/content/entries/{id}"))
            .token("ada")
            .header("if-match", &etag)
            .json(json!({"title": "Tiêu đề mới"}))
            .send()
            .await
            .unwrap();
        assert_eq!(patch.status_code(), StatusCode::OK, "{}", patch.json());
        let etag = patch.header("etag").to_owned();

        let (status, restored, _) = restore(&app, &id, &old, &etag).await;
        assert_eq!(status, StatusCode::OK, "{restored}");
        assert_eq!(restored["data"]["title"], "Tiêu đề cũ");
        let (_, read, _) = get_seo(&app, "ada", &id).await;
        assert_eq!(read["data"]["draft"]["meta_title"], "Hiện tại");
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&image]));
    })
    .await
    .unwrap();
}
