//! Test trần số trang con đổi địa chỉ trong một lệnh (`tree::SUBTREE_MAX`, `redirects_auto::REWRITTEN_MAX`): đổi slug, chuyển
//! trang, đăng lại, lịch đăng. Trang con nạp thẳng vào bảng (nhanh hơn tạo từng trang qua API). Chạy trên SQLite và
//! PostgreSQL.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::Entry;
use crate::publish::{DRAFT, PUBLISHED, Published};
use crate::redirects::{AUTO, Redirect, SITE};
use crate::redirects_auto::REWRITTEN_MAX;
use crate::schedules_tests::{app, schedule_ok, service, stored, uuid};
use crate::tests::create;
use crate::tree::SUBTREE_MAX;

const TOO_LARGE: &str = "content.subtree_too_large";

/// Trang tiếng Việt `slug` của `ada`, trả id.
async fn page(app: &TestApp, slug: &str) -> String {
    let body = json!({"kind": "page", "locale": "vi", "title": slug, "slug": slug});
    let (status, created) = create(app, "ada", body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["data"]["id"].as_str().unwrap().to_owned()
}

/// Một lệnh ghi của `ada` với `If-Match: *`: (mã, thân, `ETag`).
async fn write(app: &TestApp, id: &str, action: &str, body: Value) -> (StatusCode, Value, String) {
    let uri = format!("/api/v1/content/entries/{id}{action}");
    let request = if action.is_empty() { app.patch(&uri) } else { app.post(&uri) };
    let answer = request.token("ada").header("if-match", "*").json(body).send().await.unwrap();
    (answer.status_code(), answer.json(), answer.header("etag").to_owned())
}

async fn done(app: &TestApp, id: &str, action: &str, body: Value) -> String {
    let (status, answer, etag) = write(app, id, action, body).await;
    assert_eq!(status, StatusCode::OK, "{action}: {answer}");
    etag
}

async fn refused(app: &TestApp, id: &str, action: &str, body: Value, max: usize) {
    let (status, answer, _) = write(app, id, action, body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{action}: {answer}");
    assert_eq!(answer["code"], TOO_LARGE, "{answer}");
    assert!(answer["detail"].as_str().unwrap().contains(&max.to_string()), "{answer}");
}

/// Nạp `count` trang con `<name>-<số>` dưới trang `parent`, đang đăng hay nháp. Trả id của chúng.
async fn children(
    tenant: &TenantContext,
    parent: &str,
    name: &str,
    count: usize,
    published: bool,
) -> Vec<Uuid> {
    let parent = entry(tenant, uuid(parent)).await;
    let now = Timestamp::now();
    let mut entries = Vec::new();
    let mut lives = Vec::new();
    for index in 0..count {
        let slug = format!("{name}-{index}");
        let entry = Entry {
            id: Uuid::now_v7(),
            title: slug.clone(),
            path: format!("{}/{slug}", parent.path),
            slug,
            parent_id: Some(parent.id),
            status: if published { PUBLISHED } else { DRAFT }.to_owned(),
            has_unpublished_changes: false,
            published_at: published.then_some(now),
            translation_group_id: Uuid::now_v7(),
            ..parent.clone()
        };
        lives.push(Published {
            entry_id: entry.id,
            tenant_id: entry.tenant_id,
            org_id: entry.org_id,
            kind: entry.kind.clone(),
            locale: entry.locale.clone(),
            title: entry.title.clone(),
            slug: entry.slug.clone(),
            path: entry.path.clone(),
            excerpt: String::new(),
            body: entry.body.clone(),
            word_count: 0,
            reading_time_minutes: 0,
            published_at: now,
            updated_at: now,
            ai_label: "none".to_owned(),
            ai_reviewed: false,
            search_folded: String::new(),
            restricted: false,
        });
        entries.push(entry);
    }
    let ids = entries.iter().map(|entry| entry.id).collect();
    let transaction = tenant.db().begin_write().await.unwrap();
    transaction.insert_many(entries).exec().await.unwrap();
    if published {
        transaction.insert_many(lives).exec().await.unwrap();
    }
    transaction.commit().await.unwrap();
    ids
}

async fn entry(tenant: &TenantContext, id: Uuid) -> Entry {
    let read = tenant.db().read();
    read.find::<Entry>().filter(Entry::ID.eq(id)).one().await.unwrap().unwrap()
}

async fn published_path(tenant: &TenantContext, id: Uuid) -> String {
    let read = tenant.db().read();
    let row = read.find::<Published>().filter(Published::ENTRY_ID.eq(id)).one().await.unwrap();
    row.unwrap().path
}

/// Đúng trần thì đổi được cả ba cách (mọi trang con đi theo, mỗi trang một chuyển hướng); hơn trần một trang (ở cấp dưới)
/// thì 409 và không gì đổi. Việc không đổi địa chỉ nào thì không bị chặn.
#[tokio::test]
async fn tran_so_trang_con_doi_dia_chi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let top = page(&app, "goc").await;
        let other = page(&app, "khac").await;
        done(&app, &top, "/publish", json!({})).await;
        done(&app, &other, "/publish", json!({})).await;
        let level = children(&tenant, &top, "con", SUBTREE_MAX - 1, true).await;
        let last = children(&tenant, &level[0].to_string(), "chau", 1, true).await[0];

        done(&app, &top, "", json!({"slug": "goc-moi"})).await;
        done(&app, &top, "/publish", json!({})).await;
        assert_eq!(published_path(&tenant, last).await, "/goc-moi/con-0/chau-0");
        done(&app, &top, "/move", json!({"parent_id": other})).await;
        assert_eq!(published_path(&tenant, last).await, "/khac/goc-moi/con-0/chau-0");
        assert_eq!(entry(&tenant, last).await.path, "/khac/goc-moi/con-0/chau-0");
        let read = tenant.db().read();
        let redirects = read.find::<Redirect>().all().await.unwrap();
        assert_eq!(redirects.len(), 2 * (SUBTREE_MAX + 1), "mỗi địa chỉ cũ một chuyển hướng");
        let of_last: Vec<&Redirect> =
            redirects.iter().filter(|row| row.entry_id == Some(last)).collect();
        assert!(
            of_last.iter().all(|row| row.to_url.as_deref() == Some("/khac/goc-moi/con-0/chau-0"))
        );

        let extra = children(&tenant, &last.to_string(), "chat", 1, true).await[0];
        let before = entry(&tenant, uuid(&top)).await;
        refused(&app, &top, "", json!({"slug": "goc-nua"}), SUBTREE_MAX).await;
        refused(&app, &top, "/move", json!({"parent_id": null}), SUBTREE_MAX).await;
        assert_eq!(entry(&tenant, uuid(&top)).await, before);
        assert_eq!(published_path(&tenant, extra).await, "/khac/goc-moi/con-0/chau-0/chat-0");

        // Sửa chữ rồi đăng lại đúng slug cũ: không địa chỉ nào đổi nên không chặn, cũng không đọc trang con.
        done(&app, &top, "", json!({"title": "Tên mới"})).await;
        let ((), statements) = app
            .statements(async {
                done(&app, &top, "/publish", json!({})).await;
            })
            .await;
        assert!(statements.len() < 40, "{}: {statements:#?}", statements.len());
        // Chuyển bớt một nhánh ra chỗ khác thì trang lại đổi được địa chỉ.
        done(&app, &last.to_string(), "/move", json!({"parent_id": other})).await;
        done(&app, &top, "", json!({"slug": "goc-nua"})).await;
    })
    .await
    .unwrap();
}

/// Đăng lại chỉ tính trang con ĐANG ĐĂNG: trang con nháp không đổi địa chỉ lúc đó. Quá trần thì lịch đăng thành `failed`
/// kèm mã lỗi, job không thử lại.
#[tokio::test]
async fn dang_lai_chi_tinh_trang_con_dang_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let top = page(&app, "goc").await;
        done(&app, &top, "/publish", json!({})).await;
        done(&app, &top, "", json!({"slug": "goc-2"})).await;
        children(&tenant, &top, "nhap", SUBTREE_MAX + 1, false).await;
        done(&app, &top, "/publish", json!({})).await;

        // Bỏ các trang nháp cho đổi được slug, rồi quá trần bằng trang đang đăng: chặn ở bước đăng.
        let transaction = tenant.db().begin_write().await.unwrap();
        let drafts = Entry::PARENT_ID.eq(Some(uuid(&top)));
        transaction.delete::<Entry>().filter(drafts).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let etag = done(&app, &top, "", json!({"slug": "goc-3"})).await;
        children(&tenant, &top, "con", SUBTREE_MAX + 1, true).await;
        refused(&app, &top, "/publish", json!({}), SUBTREE_MAX).await;

        let schedule = schedule_ok(&app, &top, &etag, "publish", -1).await;
        service(&app).run_schedule(&tenant, uuid(&schedule)).await.unwrap();
        let row = stored(&tenant, &schedule).await;
        assert_eq!((row.status.as_str(), row.error_code.as_deref()), ("failed", Some(TOO_LARGE)));
        assert_eq!(published_path(&tenant, uuid(&top)).await, "/goc-2");
    })
    .await
    .unwrap();
}

/// Trang con từng đổi địa chỉ nhiều lần: số chuyển hướng cũ phải viết lại cũng có trần. Một mục đứng một mình thì không.
#[tokio::test]
async fn tran_so_chuyen_huong_cu_phai_viet_lai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let top = page(&app, "goc").await;
        done(&app, &top, "/publish", json!({})).await;
        let child = children(&tenant, &top, "con", 1, true).await[0];
        let now = Timestamp::now();
        let old = |index: usize| Redirect {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: tenant.id().as_uuid(),
            locale: "vi".to_owned(),
            from_path: format!("/cu-{index}"),
            to_url: Some("/goc/con-0".to_owned()),
            to_path: Some("/goc/con-0".to_owned()),
            status_code: 301,
            created_at: now,
            updated_at: now,
            source: AUTO.to_owned(),
            scope: SITE.to_owned(),
            entry_id: Some(child),
            term_id: None,
        };
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert_many((0..=REWRITTEN_MAX).map(old)).exec().await.unwrap();
        transaction.commit().await.unwrap();
        done(&app, &top, "", json!({"slug": "goc-2"})).await;
        refused(&app, &top, "/publish", json!({}), REWRITTEN_MAX).await;
        assert_eq!(published_path(&tenant, child).await, "/goc/con-0");
        done(&app, &child.to_string(), "/move", json!({"parent_id": null})).await;
        done(&app, &top, "/publish", json!({})).await;
        let read = tenant.db().read();
        let stale = read
            .find::<Redirect>()
            .filter(Redirect::ENTRY_ID.eq(Some(child)))
            .filter(Redirect::TO_URL.ne(Some("/con-0".to_owned())))
            .count()
            .await
            .unwrap();
        assert_eq!(stale, 0);
    })
    .await
    .unwrap();
}
