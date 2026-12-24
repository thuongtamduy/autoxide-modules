//! Test khôi phục nguyên khối (chữ + SEO + nhãn AI trong một transaction: hỏng ở đâu cũng không đổi gì), phiên bản giữ
//! nhãn AI (C15), API trả SEO và nhãn của bản, event khi xoá một bản. Chạy trên SQLite và PostgreSQL.

use std::sync::Arc;

use autoxide_files::api::{Attachments, Files};
use autoxide_kernel::access::{ActorKind, Grant, Principal, Scope};
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::ai_label::AiLabel;
use crate::entity::Entry;
use crate::revisions::{Restoring, Revision, Revisions, Save};
use crate::seo::{Seo, SeoInput, SeoService};
use crate::seo_tests::{PNG, app as files_app, attached, new_post, set, upload};
use crate::service::{EntryChanges, EntryService};

const PUBLISHER: [&str; 5] =
    ["content.read", "content.write", "content.delete", "content.publish", "content.manage"];
const ADA: u128 = 0xada;

/// `ada`: người có mọi quyền; `cam`: người viết, không đăng; `pubbot`: agent có cả `content.publish`.
async fn app(test: &TestDatabase) -> TestApp {
    let bot = Principal::new(Uuid::from_u128(0x0a1), PUBLISHER.map(str::to_owned))
        .via_api_key(Uuid::from_u128(3))
        .with_actor_kind(ActorKind::Agent);
    TestApp::builder(test)
        .user("ada", ADA, &PUBLISHER)
        .user("cam", 0xca3, &["content.read", "content.write"])
        .principal("pubbot", bot)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Request của `token` với `If-Match: *`, trả (mã, thân).
async fn send(
    app: &TestApp,
    method: &str,
    token: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let uri = format!("/api/v1/content/entries/{uri}");
    let request = match method {
        "GET" => app.get(&uri),
        "POST" => app.post(&uri),
        "PUT" => app.put(&uri),
        "PATCH" => app.patch(&uri),
        _ => app.delete(&uri),
    };
    let mut request = request.token(token).header("if-match", "*");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

/// Như [`send`], phải thành công; trả `data`.
async fn ok(app: &TestApp, method: &str, token: &str, uri: &str, body: Option<Value>) -> Value {
    let (status, answer) = send(app, method, token, uri, body).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer["data"].clone()
}

/// Lưu ngay một bản, trả id.
async fn save(app: &TestApp, id: &str) -> String {
    let made = ok(app, "POST", "ada", &format!("{id}/revisions"), None).await;
    made["id"].as_str().unwrap().to_owned()
}

async fn set_label(app: &TestApp, id: &str, label: &str) {
    ok(app, "PUT", "ada", &format!("{id}/ai"), Some(json!({"label": label}))).await;
}

async fn label(app: &TestApp, id: &str) -> String {
    let state = ok(app, "GET", "ada", &format!("{id}/ai"), None).await;
    state["label"].as_str().unwrap().to_owned()
}

/// Mọi bản của mục, cũ trước.
async fn revisions(tenant: &TenantContext, id: &str) -> Vec<Revision> {
    tenant
        .db()
        .read_latest()
        .find::<Revision>()
        .filter(Revision::ENTRY_ID.eq(uuid(id)))
        .order_asc(Revision::ID)
        .all()
        .await
        .unwrap()
}

fn uuid(value: &str) -> Uuid {
    Uuid::parse_str(value).unwrap()
}

/// Dòng outbox test này đọc.
#[derive(autoxide_kernel::db::Record, Clone, Debug)]
#[record(table = "content_events", scope = tenant)]
struct EventRow {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    actor_user_id: Option<Uuid>,
    subject: Option<String>,
    payload: String,
}

async fn events(app: &TestApp) -> Vec<EventRow> {
    let all = autoxide_testkit::all_tenants(app.database());
    all.read().find::<EventRow>().order_asc(EventRow::ID).all().await.unwrap()
}

/// Mọi thứ một lần khôi phục đổi: mục (chữ, địa chỉ, phiên bản…), SEO, nhãn, các bản lưu, số event, ảnh đang gắn.
/// So trước và sau một lần khôi phục hỏng.
async fn state(app: &TestApp, tenant: &TenantContext, id: &str) -> String {
    let read = tenant.db().read_latest();
    let entry = read.find::<Entry>().filter(Entry::ID.eq(uuid(id))).one().await.unwrap().unwrap();
    let seo = read
        .find::<crate::seo::SeoRow>()
        .filter(crate::seo::SeoRow::ENTRY_ID.eq(uuid(id)))
        .all()
        .await
        .unwrap();
    let ai = read
        .find::<crate::ai_label::EntryAi>()
        .filter(crate::ai_label::EntryAi::ENTRY_ID.eq(uuid(id)))
        .all()
        .await
        .unwrap();
    let saved = revisions(tenant, id).await;
    let events = events(app).await.len();
    let files = match app.api::<dyn Attachments>() {
        Some(_) => attached(app, tenant, id).await,
        None => set(&[]),
    };
    format!("{entry:?}\n{seo:?}\n{ai:?}\n{saved:?}\n{events}\n{files:?}")
}

fn declared() -> impl Iterator<Item = EventInfo> {
    crate::events::all()
        .into_iter()
        .chain(crate::publish::events())
        .chain(crate::seo::events())
        .chain(crate::review::events())
}

/// Service như module dựng ở `start`, với `outbox` cho phần chữ và module `files` của `app` (nếu có).
fn services(app: &TestApp, outbox: Outbox) -> (Arc<EntryService>, Arc<SeoService>) {
    let entries = Arc::new(EntryService::new(outbox));
    let seo = Arc::new(SeoService::new(
        Outbox::standalone("content", declared()),
        app.api::<dyn Files>(),
        app.api::<dyn Attachments>(),
    ));
    (entries, seo)
}

fn seo_body(title: &str, image: Option<&str>) -> Value {
    json!({"meta_title": title, "og_file_id": image})
}

/// Bài có một bản lưu "A" (chữ A, SEO A, ảnh A) và bản nháp hiện tại "B"; trả (id bài, id bản A, ảnh A, ảnh B).
async fn two_versions(app: &TestApp) -> (String, String, String, String) {
    let (id, _) = new_post(app, "ada", "Bản A").await;
    let image_a = upload(app, "ada", "a.png", "image/png", PNG).await;
    let image_b = upload(app, "ada", "b.png", "image/png", PNG).await;
    ok(app, "PUT", "ada", &format!("{id}/seo"), Some(seo_body("SEO A", Some(&image_a)))).await;
    let first = save(app, &id).await;
    ok(app, "PATCH", "ada", &id, Some(json!({"title": "Bản B", "slug": "ban-b"}))).await;
    ok(app, "PUT", "ada", &format!("{id}/seo"), Some(seo_body("SEO B", Some(&image_b)))).await;
    (id, first, image_a, image_b)
}

/// Ảnh của bản đã bị xoá, hay slug của bản đã có bài khác dùng: lệnh báo lỗi và mục còn nguyên (chữ, SEO, nhãn, phiên
/// bản, các bản lưu, event, ảnh đang gắn).
#[tokio::test]
async fn khoi_phuc_hong_thi_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let app = files_app(test).await;
        let tenant = app.default_tenant();
        // Slug bị chiếm: ảnh A đã được gắn trước transaction phải được gỡ lại.
        let (id, first, image_a, image_b) = two_versions(&app).await;
        new_post(&app, "ada", "Bản A").await;
        let before = state(&app, &tenant, &id).await;
        let uri = format!("{id}/revisions/{first}/restore");
        let (status, problem) = send(&app, "POST", "ada", &uri, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "content.slug_taken");
        assert_eq!(state(&app, &tenant, &id).await, before);
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&image_b]));

        // Ảnh A không còn gắn vào đâu nên xoá được; bản lưu vẫn trỏ tới nó.
        let gone = app.delete(&format!("/api/v1/files/{image_a}")).token("ada").send().await;
        assert!(gone.unwrap().status_code().is_success());
        let (status, problem) = send(&app, "POST", "ada", &uri, None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "og_file_id");
        assert_eq!(state(&app, &tenant, &id).await, before);
    })
    .await
    .unwrap();
}

/// Event giả mang tên `content.entry_updated` nhưng kiểu khác: khai nó thì outbox từ chối ghi event thật — cách làm bước
/// CUỐI của transaction khôi phục hỏng, sau khi chữ, SEO, nhãn và bản `restored` đều đã ghi.
#[derive(Debug, Serialize, Schema)]
struct NotTheRealPayload {
    never: bool,
}

impl Event for NotTheRealPayload {
    const NAME: &'static str = "content.entry_updated";
}

/// Hỏng GIỮA transaction ghi: (1) sau khi ghi chữ, lúc ghi SEO (người khác vừa đổi SEO: 412); (2) ở lệnh ghi cuối cùng.
/// Cả hai lần không để lại gì.
#[tokio::test]
async fn hong_giua_transaction_khong_de_lai_gi() {
    TestDatabase::run(async |test| {
        let app = files_app(test).await;
        let tenant = app.default_tenant();
        let ada = Principal::new(
            Uuid::from_u128(ADA),
            ["content.read", "content.write", "content.publish", "files.upload"].map(str::to_owned),
        );
        let (id, first, image_a, image_b) = two_versions(&app).await;
        let entry_id = uuid(&id);

        // (1) Chuẩn bị SEO của bản A rồi một lệnh khác đổi SEO trước khi transaction bắt đầu.
        let (entries, seo) = services(&app, Outbox::standalone("content", declared()));
        let input = SeoInput {
            meta_title: "SEO A".to_owned(),
            og_file_id: Some(uuid(&image_a)),
            ..SeoInput::default()
        };
        let prepared = seo.prepare(&tenant, &ada, entry_id, input, None).await.unwrap();
        ok(&app, "PUT", "ada", &format!("{id}/seo"), Some(seo_body("SEO C", Some(&image_b)))).await;
        let before = state(&app, &tenant, &id).await;
        let source = Restoring {
            from: uuid(&first),
            seo: Some(prepared),
            ai_label: Some(AiLabel::Generated),
        };
        let changes = || EntryChanges {
            title: Some("Bản A".to_owned()),
            slug: Some("ban-a".to_owned()),
            ..EntryChanges::default()
        };
        let save = Save::Restored(&source);
        let error = entries
            .update_saving(&tenant, &ada, entry_id, changes(), None, save)
            .await
            .unwrap_err();
        assert_eq!(error.code(), "precondition_failed");
        let prepared = source.seo.as_ref().unwrap();
        seo.settle(&tenant, &ada, entry_id, prepared, false).await.unwrap();
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&image_b]), "ảnh A được gỡ");
        // Ảnh A vẫn gắn lúc chụp `before` (gắn trước transaction), nên so phần còn lại.
        let without_files = |state: &str| state.rsplit_once('\n').unwrap().0.to_owned();
        assert_eq!(
            without_files(&state(&app, &tenant, &id).await),
            without_files(&before),
            "chữ đã ghi trong transaction phải được bỏ"
        );

        // (2) Event cuối cùng không ghi được: cả chữ, SEO, nhãn, bản lưu đều bỏ.
        let broken = declared()
            .filter(|event| event.name() != NotTheRealPayload::NAME)
            .chain([EventInfo::of::<NotTheRealPayload>("A post or page was changed.")]);
        let (entries, seo) = services(&app, Outbox::standalone("content", broken));
        let revisions = Revisions::new(entries, seo);
        // Bản A mang nhãn `none`: khôi phục phải hạ nhãn (ghi dòng nhãn và event của nó) trước khi hỏng ở bước cuối.
        set_label(&app, &id, "ai_assisted").await;
        let before = state(&app, &tenant, &id).await;
        let error =
            revisions.restore(&tenant, &ada, entry_id, uuid(&first), None).await.unwrap_err();
        assert_eq!(error.code(), Error::internal("x").code());
        assert_eq!(state(&app, &tenant, &id).await, before);

        // Không còn gì cản: khôi phục được trọn vẹn, một phiên bản mới của mục, ảnh A gắn lại.
        let restored =
            ok(&app, "POST", "ada", &format!("{id}/revisions/{first}/restore"), None).await;
        assert_eq!(restored["title"], "Bản A");
        let seo = ok(&app, "GET", "ada", &format!("{id}/seo"), None).await;
        assert_eq!(seo["draft"]["meta_title"], "SEO A");
        assert_eq!(seo["version"], restored["version"]);
        assert_eq!(label(&app, &id).await, "none");
        assert_eq!(attached(&app, &tenant, &id).await, set(&[&image_a]));
    })
    .await
    .unwrap();
}

/// Nhiều lệnh khôi phục hai bản khác nhau cùng lúc (`*`): lệnh thua chỉ có thể là 412, và kết quả luôn là TRỌN một bản —
/// chữ, SEO và nhãn không lẫn của hai bản.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khoi_phuc_dong_thoi_khong_lan_hai_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "ada", "A").await;
        ok(&app, "PUT", "ada", &format!("{id}/seo"), Some(seo_body("A", None))).await;
        let first = uuid(&save(&app, &id).await);
        ok(&app, "PATCH", "ada", &id, Some(json!({"title": "B"}))).await;
        ok(&app, "PUT", "ada", &format!("{id}/seo"), Some(seo_body("B", None))).await;
        set_label(&app, &id, "ai_assisted").await;
        let second = uuid(&save(&app, &id).await);

        let (entries, seo) = services(&app, Outbox::standalone("content", declared()));
        let service = Arc::new(Revisions::new(entries, seo));
        let ada = Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned));
        let mut won = 0;
        for _ in 0..3 {
            let attempts: Vec<_> = (0..6)
                .map(|index| {
                    let (service, tenant, ada) = (service.clone(), tenant.clone(), ada.clone());
                    let from = if index % 2 == 0 { first } else { second };
                    let entry_id = uuid(&id);
                    tokio::spawn(async move {
                        service.restore(&tenant, &ada, entry_id, from, None).await
                    })
                })
                .collect();
            for attempt in attempts {
                match attempt.await.unwrap() {
                    Ok(_) => won += 1,
                    Err(error) => assert_eq!(error.code(), "precondition_failed"),
                }
            }
            let title = ok(&app, "GET", "ada", &id, None).await["title"].clone();
            let seo = ok(&app, "GET", "ada", &format!("{id}/seo"), None).await;
            assert_eq!(seo["draft"]["meta_title"], title);
            let expected = if title == "A" { "none" } else { "ai_assisted" };
            assert_eq!(label(&app, &id).await, expected);
        }
        let saved = revisions(&tenant, &id).await;
        let restored: Vec<_> = saved.iter().filter(|row| row.reason == "restored").collect();
        assert_eq!(restored.len(), won, "mỗi lệnh thắng đúng một bản `restored`");
        for row in saved.iter().filter(|row| row.id != saved[0].id) {
            // Mọi bản (kể cả bản tự động trước khi khôi phục) cũng trọn một bản.
            assert_eq!(row.seo().unwrap().unwrap().meta_title, row.title, "{}", row.reason);
        }
    })
    .await
    .unwrap();
}

/// REST và MCP trả SEO và nhãn AI của bản; danh sách trả nhãn; bản cũ (trước m0018 / m0020) trả `null`.
#[tokio::test]
async fn tra_seo_va_nhan_cua_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "ada", "Bài").await;
        let seo = json!({
            "meta_title": "Tiêu đề SEO", "meta_description": "Mô tả", "canonical_url": "/goc",
            "noindex": true, "og_file_id": null, "featured_file_id": null,
        });
        ok(&app, "PUT", "ada", &format!("{id}/seo"), Some(seo.clone())).await;
        set_label(&app, &id, "ai_assisted").await;
        let made = ok(&app, "POST", "ada", &format!("{id}/revisions"), None).await;
        assert_eq!(made["seo"], seo);
        assert_eq!(made["ai_label"], "ai_assisted");
        let revision = made["id"].as_str().unwrap();
        let read = ok(&app, "GET", "cam", &format!("{id}/revisions/{revision}"), None).await;
        assert_eq!(read, made);
        let list = ok(&app, "GET", "cam", &format!("{id}/revisions"), None).await;
        assert_eq!(list[0]["ai_label"], "ai_assisted");
        assert_eq!(list[1]["ai_label"], "none");
        assert!(list[0].get("seo").is_none(), "danh sách không kéo SEO");

        let cam = app.mcp("cam").await.unwrap();
        let args = json!({"id": id, "revision_id": revision});
        let answer = cam.call_tool(tool("content.get_revision", args)).await.unwrap();
        assert_eq!(answer.structured_content.unwrap()["data"], made);

        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<Revision>()
            .set(Revision::SEO, None)
            .set(Revision::AI_LABEL, None)
            .filter(Revision::ID.eq(uuid(revision)))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let old = ok(&app, "GET", "cam", &format!("{id}/revisions/{revision}"), None).await;
        assert_eq!((&old["seo"], &old["ai_label"]), (&Value::Null, &Value::Null));
    })
    .await
    .unwrap();
}

/// Bản do AI tạo, khôi phục sau khi người đã hạ nhãn: nhãn `ai_generated` trở lại (kèm event), agent không đăng được,
/// người đăng thì bản đã đăng mang nhãn và dấu đã duyệt. Khôi phục bản của người: người có `content.publish` thì nhãn
/// về `none`.
#[tokio::test]
async fn khoi_phuc_dua_nhan_ve_ban_da_luu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "pubbot", "Agent viết").await;
        let by_agent = revisions(&tenant, &id).await[0].clone();
        assert_eq!(by_agent.ai_label.as_deref(), Some("ai_generated"));
        ok(&app, "PATCH", "ada", &id, Some(json!({"title": "Người viết lại"}))).await;
        set_label(&app, &id, "none").await;
        let by_person = save(&app, &id).await;

        let restore = format!("{id}/revisions/{}/restore", by_agent.id);
        ok(&app, "POST", "ada", &restore, None).await;
        assert_eq!(label(&app, &id).await, "ai_generated");
        let last = events(&app).await;
        let changed: Vec<_> =
            last.iter().filter(|row| row.name == "content.entry_ai_label_changed").collect();
        assert_eq!(changed.len(), 2, "hạ tay, rồi khôi phục nâng lại");
        let saved = revisions(&tenant, &id).await;
        assert_eq!(saved.last().unwrap().reason, "restored");
        assert_eq!(saved.last().unwrap().ai_label.as_deref(), Some("ai_generated"));

        let (status, problem) = send(&app, "POST", "pubbot", &format!("{id}/publish"), None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "content.ai_review_required");
        ok(&app, "POST", "ada", &format!("{id}/publish"), None).await;
        let shown = app
            .get("/api/v1/content/public/resolve?locale=vi&path=/bai-viet/agent-viet")
            .send()
            .await
            .unwrap();
        assert_eq!(shown.json()["data"]["entry"]["ai"]["label"], "ai_generated");
        assert_eq!(shown.json()["data"]["entry"]["ai"]["reviewed"], true);

        let entry =
            ok(&app, "POST", "ada", &format!("{id}/revisions/{by_person}/restore"), None).await;
        assert_eq!(label(&app, &id).await, "none");
        assert_eq!(entry["has_unpublished_changes"], true);
    })
    .await
    .unwrap();
}

/// Không ai lách được luật hạ nhãn bằng khôi phục: người không có `content.publish` khôi phục được nội dung nhưng nhãn
/// giữ `ai_generated`; agent khôi phục bản của người thì mục mang `ai_generated`. Bản không rõ nhãn: giữ nhãn hiện tại.
#[tokio::test]
async fn khoi_phuc_khong_lach_duoc_luat_ha_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "ada", "Người viết").await;
        let first = revisions(&tenant, &id).await[0].id;
        let restore = format!("{id}/revisions/{first}/restore");
        ok(&app, "PATCH", "pubbot", &id, Some(json!({"title": "Agent sửa"}))).await;
        assert_eq!(label(&app, &id).await, "ai_generated");

        let entry = ok(&app, "POST", "cam", &restore, None).await;
        assert_eq!(entry["title"], "Người viết");
        assert_eq!(label(&app, &id).await, "ai_generated");
        let last = revisions(&tenant, &id).await.pop().unwrap();
        assert_eq!(
            (last.reason.as_str(), last.ai_label.as_deref()),
            ("restored", Some("ai_generated"))
        );

        ok(&app, "POST", "ada", &restore, None).await;
        assert_eq!(label(&app, &id).await, "none");
        ok(&app, "POST", "pubbot", &restore, None).await;
        assert_eq!(label(&app, &id).await, "ai_generated");

        // Bản lưu trước m0020: không biết nhãn, không đụng tới nhãn hiện tại (dù người khôi phục hạ được).
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .update::<Revision>()
            .set(Revision::AI_LABEL, None)
            .filter(Revision::ID.eq(first))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        ok(&app, "POST", "ada", &restore, None).await;
        assert_eq!(label(&app, &id).await, "ai_generated");
        // Người viết không có `content.publish` nâng nhãn được bằng khôi phục.
        set_label(&app, &id, "none").await;
        let raised = revisions(&tenant, &id).await.pop().unwrap();
        assert_eq!(raised.ai_label.as_deref(), Some("ai_generated"));
        ok(&app, "POST", "cam", &format!("{id}/revisions/{}/restore", raised.id), None).await;
        assert_eq!(label(&app, &id).await, "ai_generated");
    })
    .await
    .unwrap();
}

/// Hạ nhãn xét `content.publish` ở nút của BÀI: người viết ở nhánh A mà chỉ được đăng ở nhánh B khôi phục được nội dung
/// bài của A, nhãn vẫn giữ.
#[tokio::test]
async fn quyen_dang_o_nhanh_khac_khong_ha_duoc_nhan() {
    TestDatabase::run(async |test| {
        let (app, tree) = crate::org_tests::app(test).await;
        let tenant = app.default_tenant();
        let made = crate::org_tests::entry(&app, "north", Some(tree.a), "post", "Bài", "bai").await;
        let id = crate::org_tests::id(&made);
        let first = revisions(&tenant, &id).await[0].id;
        ok(&app, "PATCH", "north", &id, Some(json!({"title": "Đã sửa"}))).await;
        ok(&app, "PUT", "north", &format!("{id}/ai"), Some(json!({"label": "ai_generated"}))).await;

        let grants = |publish_at| {
            [("content.read", tree.a), ("content.write", tree.a), ("content.publish", publish_at)]
                .map(|(name, org)| (name.to_owned(), Grant::new(org, Scope::Subtree)))
        };
        let (entries, seo) = services(&app, Outbox::standalone("content", declared()));
        let service = Revisions::new(entries, seo);
        for (publish_at, expected) in [(tree.b, "ai_generated"), (tree.a, "none")] {
            let writer = Principal::with_grants(Uuid::from_u128(7), grants(publish_at));
            let entry = service.restore(&tenant, &writer, uuid(&id), first, None).await.unwrap();
            assert_eq!(entry.title, "Bài");
            let state = ok(&app, "GET", "north", &format!("{id}/ai"), None).await;
            assert_eq!(state["label"], expected);
        }
    })
    .await
    .unwrap();
}

/// Agent sửa bài của người sau 10 phút: bản tự động giữ trạng thái TRƯỚC lần sửa mang nhãn của trạng thái đó.
#[tokio::test]
async fn ban_tu_dong_mang_nhan_truoc_lan_sua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "ada", "Người viết").await;
        ok(&app, "PATCH", "ada", &id, Some(json!({"excerpt": "Người sửa"}))).await;
        let transaction = tenant.db().begin_write().await.unwrap();
        let created = revisions(&tenant, &id).await[0].clone();
        transaction
            .update::<Revision>()
            .set(Revision::CREATED_AT, created.created_at - Duration::from_mins(11))
            .filter(Revision::ID.eq(created.id))
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        ok(&app, "PATCH", "pubbot", &id, Some(json!({"title": "Agent sửa"}))).await;
        let auto = revisions(&tenant, &id).await.pop().unwrap();
        assert_eq!((auto.reason.as_str(), auto.excerpt.as_str()), ("auto", "Người sửa"));
        assert_eq!(auto.ai_label.as_deref(), Some("none"));
        assert_eq!(label(&app, &id).await, "ai_generated");
    })
    .await
    .unwrap();
}

/// Xoá một bản: đúng một event `content.revision_deleted` cùng transaction, không kèm chữ của bản; nhiều lệnh xoá cùng
/// lúc chỉ một lệnh thắng; xoá hỏng (404, thiếu quyền) không có event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_ban_ghi_dung_mot_event() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "ada", "Thông tin phải gỡ").await;
        let (other, _) = new_post(&app, "ada", "Bài khác").await;
        let first = revisions(&tenant, &id).await[0].clone();
        let deleted = async || {
            let mut rows = events(&app).await;
            rows.retain(|row| row.name == "content.revision_deleted");
            rows
        };
        let uri = format!("{id}/revisions/{}", first.id);
        let (status, _) = send(&app, "DELETE", "cam", &uri, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let wrong = format!("{other}/revisions/{}", first.id);
        assert_eq!(send(&app, "DELETE", "ada", &wrong, None).await.0, StatusCode::NOT_FOUND);
        assert!(deleted().await.is_empty());

        let (entries, _) = services(&app, Outbox::standalone("content", declared()));
        let ada = Principal::new(Uuid::from_u128(ADA), PUBLISHER.map(str::to_owned));
        let attempts: Vec<_> = (0..6)
            .map(|_| {
                let (entries, tenant, ada) = (entries.clone(), tenant.clone(), ada.clone());
                let (entry_id, revision) = (uuid(&id), first.id);
                tokio::spawn(async move {
                    entries.delete_revision(&tenant, &ada, entry_id, revision).await
                })
            })
            .collect();
        let mut won = 0;
        for attempt in attempts {
            match attempt.await.unwrap() {
                Ok(()) => won += 1,
                Err(error) => assert_eq!(error.code(), "content.revision_not_found"),
            }
        }
        assert_eq!(won, 1);
        assert!(revisions(&tenant, &id).await.is_empty());
        let rows = deleted().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subject.as_deref(), Some(format!("content.entry:{id}").as_str()));
        assert_eq!(rows[0].actor_user_id, Some(Uuid::from_u128(ADA)));
        let payload: Value = serde_json::from_str(&rows[0].payload).unwrap();
        assert_eq!(payload["after"], Value::Null);
        assert_eq!(payload["before"]["id"], first.id.to_string());
        assert_eq!(payload["before"]["entry_id"], id.as_str());
        assert_eq!(payload["before"]["reason"], "created");
        let text = rows[0].payload.as_str();
        assert!(!text.contains("Thông tin") && !text.contains("thong-tin"), "{text}");

        // Qua REST (outbox thật của module): event đã khai nên ghi được.
        let last = save(&app, &id).await;
        ok(&app, "DELETE", "ada", &format!("{id}/revisions/{last}"), None).await;
        assert_eq!(deleted().await.len(), 2);
    })
    .await
    .unwrap();
}

/// m0020 lùi rồi nâng trên dữ liệu có sẵn: không mất bản nào, nhãn thành `NULL` (không biết), mọi trường khác còn nguyên
/// và khôi phục được.
#[tokio::test]
async fn migration_nhan_cua_ban_lui_va_nang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let (id, _) = new_post(&app, "ada", "Bài cũ").await;
        ok(&app, "PUT", "ada", &format!("{id}/seo"), Some(seo_body("SEO", None))).await;
        save(&app, &id).await;
        let mut before = revisions(&tenant, &id).await;
        crate::support_tests::redo_from(&app, "m0020_revision_ai_label").await;
        for row in &mut before {
            assert_eq!(row.ai_label.take().as_deref(), Some("none"));
        }
        assert_eq!(revisions(&tenant, &id).await, before);
        let last = before.last().unwrap();
        assert_eq!(last.seo().unwrap().unwrap_or_else(Seo::default).meta_title, "SEO");
        ok(&app, "POST", "ada", &format!("{id}/revisions/{}/restore", last.id), None).await;
    })
    .await
    .unwrap();
}
