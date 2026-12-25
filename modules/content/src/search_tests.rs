//! Test tìm kiếm bài (C18, `search.rs`): `q` trên danh sách quản trị, danh sách công khai và tool MCP — có dấu / không
//! dấu / hoa thường / dấu câu, dữ liệu cũ sau migration m0019 và m0032, bản nháp không lộ qua tìm kiếm công khai, cách ly khách,
//! số truy vấn không tăng theo số bài. Chạy trên SQLite và PostgreSQL như mọi test của module.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::EntryListing;
use crate::public::PublishedListing;
use crate::public_tests::{PUBLISHER, act, app, entry, published};
use crate::search::entry_key;

const ADA: u128 = 0xada;
const ADMIN: &str = "/api/v1/content/entries";
const PUBLIC: &str = "/api/v1/content/public/entries?locale=vi";

/// Mã hoá phần trăm cho query (`%`, `_`, dấu cách, chữ có dấu…).
fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn titles(list: &Value) -> Vec<String> {
    let mut titles: Vec<String> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["title"].as_str().unwrap().to_owned())
        .collect();
    titles.sort();
    titles
}

/// Danh sách quản trị (`ada`) với `q` (và phần query thêm `extra`): (mã, thân).
async fn admin(app: &TestApp, q: &str, extra: &str) -> (StatusCode, Value) {
    let uri = format!("{ADMIN}?q={}{extra}", encode(q));
    let answer = app.get(&uri).token("ada").send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Danh sách công khai (không token) với `q`.
async fn public(app: &TestApp, q: &str) -> (StatusCode, Value) {
    let uri = format!("{PUBLIC}&q={}", encode(q));
    let answer = app.get(&uri).send().await.unwrap();
    (answer.status_code(), answer.json())
}

/// Sửa nháp mục `id` (`PATCH`, bỏ qua kiểm phiên bản).
async fn patch(app: &TestApp, id: &str, body: Value) {
    let uri = format!("{ADMIN}/{id}");
    let answer =
        app.patch(&uri).token("ada").header("if-match", "*").json(body).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

/// Tìm `q`, trả tiêu đề (đã sắp) ở danh sách quản trị.
async fn found(app: &TestApp, q: &str) -> Vec<String> {
    let (status, list) = admin(app, q, "").await;
    assert_eq!(status, StatusCode::OK, "{q}: {list}");
    titles(&list)
}

/// Có dấu / không dấu / hoa thường / dấu gõ rời (NFD) / khoảng trắng thừa / tóm tắt; mỗi từ gõ là đầu một từ, thứ tự bất kỳ; dấu câu
/// không tính; sửa tiêu đề / tóm tắt thì tìm theo chữ mới; `q` dài quá: 422; lọc cùng
/// loại và phân trang keyset giữ nguyên.
#[tokio::test]
async fn tim_kiem_quan_tri_bo_dau_hoa_thuong_ky_tu_dac_biet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let dau = entry(&app, "post", "vi", "Bỏ dấu tiếng Việt", "bo-dau").await;
        entry(&app, "post", "vi", "Đường đến Đà Lạt", "da-lat").await;
        entry(&app, "post", "vi", "Giảm 50% phí", "giam").await;
        entry(&app, "post", "vi", "Top 50 bài", "top").await;
        entry(&app, "post", "vi", "snake_case là gì", "snake").await;
        entry(&app, "post", "vi", "snakeXcase", "snake-x").await;
        entry(&app, "page", "vi", "Trang bỏ dấu", "trang").await;

        for typed in
            ["bo dau", "BỎ DẤU", "Bỏ Dấu", "bo  dau ", "Bo\u{309} da\u{302}\u{301}u", "bỏ dau"]
        {
            assert_eq!(found(&app, typed).await, ["Bỏ dấu tiếng Việt", "Trang bỏ dấu"], "{typed}");
        }
        // "đ" → "d", cả chữ hoa.
        assert_eq!(found(&app, "duong den da lat").await, ["Đường đến Đà Lạt"]);
        assert_eq!(found(&app, "ĐƯỜNG").await, ["Đường đến Đà Lạt"]);
        // Từ gõ dở, các từ không liền nhau, khác thứ tự: vẫn khớp. Giữa một từ thì không.
        assert_eq!(found(&app, "du da la").await, ["Đường đến Đà Lạt"]);
        assert_eq!(found(&app, "lat duong").await, ["Đường đến Đà Lạt"]);
        assert_eq!(found(&app, "uong").await, Vec::<String>::new());
        // Dấu câu chỉ ngăn từ; `%` và `_` không phải ký tự đại diện của `LIKE`. Chỉ có dấu câu: không khớp gì.
        assert_eq!(found(&app, "50%").await, ["Giảm 50% phí", "Top 50 bài"]);
        assert_eq!(found(&app, "snake_c").await, ["snake_case là gì"]);
        assert_eq!(found(&app, "snake%case").await, ["snake_case là gì"]);
        for typed in ["%", "_", "\\", "'", "\""] {
            assert_eq!(found(&app, typed).await, Vec::<String>::new(), "{typed}");
        }
        // Tóm tắt (`Tóm tắt <tiêu đề>`) cũng được tìm.
        assert_eq!(found(&app, "tom tat top").await, ["Top 50 bài"]);
        // `q` trống / chỉ khoảng trắng: không lọc.
        assert_eq!(found(&app, "  ").await.len(), 7);
        // Lọc cùng loại.
        let (_, pages) = admin(&app, "bo dau", "&kind=page").await;
        assert_eq!(titles(&pages), ["Trang bỏ dấu"]);
        // Keyset: một mục một trang, trang sau bắt đầu sau mục cuối.
        let (_, first) = admin(&app, "bo dau", "&limit=1").await;
        assert_eq!(first["data"].as_array().unwrap().len(), 1);
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let (_, second) = admin(&app, "bo dau", &format!("&limit=1&cursor={cursor}")).await;
        assert_eq!(second["data"].as_array().unwrap().len(), 1);
        assert_ne!(first["data"][0]["id"], second["data"][0]["id"]);
        assert_eq!(second["pagination"]["next_cursor"], Value::Null);

        // Sửa tiêu đề: tìm theo chữ mới (tóm tắt cũ `Tóm tắt Bỏ dấu…` vẫn khớp chữ cũ); sửa riêng tóm tắt: chữ cũ hết
        // khớp, tiêu đề vẫn trong cột tìm.
        patch(&app, &dau, json!({"title": "Gõ tiếng Việt"})).await;
        assert_eq!(found(&app, "go tieng").await, ["Gõ tiếng Việt"]);
        assert_eq!(found(&app, "bo dau").await, ["Gõ tiếng Việt", "Trang bỏ dấu"]);
        patch(&app, &dau, json!({"excerpt": "Mẹo hay"})).await;
        assert_eq!(found(&app, "meo hay").await, ["Gõ tiếng Việt"]);
        assert_eq!(found(&app, "go tieng").await, ["Gõ tiếng Việt"]);
        assert_eq!(found(&app, "bo dau").await, ["Trang bỏ dấu"]);

        // Quá 100 ký tự: 422 trên trường `q`, ở cả hai danh sách.
        let long = "á".repeat(101);
        let (status, problem) = admin(&app, &long, "").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "q", "{problem}");
        let (status, problem) = public(&app, &long).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        // Công khai: `q` cùng `count=true` bị từ chối (đếm là quét cả bảng); quản trị vẫn đếm được.
        let answer = app.get(&format!("{PUBLIC}&q=a&count=true")).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.json());
        assert_eq!(answer.json()["errors"][0]["field"], "count");
        let (status, counted) = admin(&app, "bo dau", "&count=true").await;
        assert_eq!(status, StatusCode::OK, "{counted}");
        assert_eq!(counted["pagination"]["total"], 1, "{counted}");
        // Chỉ dấu rời: không lọc.
        assert_eq!(found(&app, "\u{301}").await.len(), 7);
        let (status, _) = admin(&app, &"a".repeat(100), "").await;
        assert_eq!(status, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Tìm công khai chỉ trong bản ĐÃ ĐĂNG: bản nháp chưa đăng không ra; mục đang đăng có bản nháp sửa tiêu đề thì công
/// khai vẫn tìm theo tiêu đề đã đăng (chữ nháp không lộ) cho tới khi đăng lại; gỡ đăng thì hết.
#[tokio::test]
async fn tim_cong_khai_chi_ban_da_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let live = published(&app, "post", "vi", "Đà Lạt mùa hoa", "da-lat").await;
        entry(&app, "post", "vi", "Đà Lạt bí mật", "bi-mat").await;
        published(&app, "post", "en", "Da Lat in English", "da-lat-en").await;

        let (status, list) = public(&app, "da lat").await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(titles(&list), ["Đà Lạt mùa hoa"]);
        assert_eq!(titles(&public(&app, "bi mat").await.1), Vec::<String>::new());

        // Sửa nháp của bài đang đăng: quản trị thấy chữ mới, công khai chưa.
        patch(&app, &live, json!({"title": "Tin nội bộ chưa đăng", "excerpt": "Chưa công bố"}))
            .await;
        assert_eq!(titles(&public(&app, "noi bo").await.1), Vec::<String>::new());
        assert_eq!(titles(&public(&app, "cong bo").await.1), Vec::<String>::new());
        assert_eq!(titles(&public(&app, "mua hoa").await.1), ["Đà Lạt mùa hoa"]);
        assert_eq!(found(&app, "noi bo").await, ["Tin nội bộ chưa đăng"]);
        // Đăng lại: công khai theo chữ mới.
        act(&app, &live, "publish").await;
        assert_eq!(titles(&public(&app, "noi bo").await.1), ["Tin nội bộ chưa đăng"]);
        assert_eq!(titles(&public(&app, "mua hoa").await.1), Vec::<String>::new());
        act(&app, &live, "unpublish").await;
        assert_eq!(titles(&public(&app, "noi bo").await.1), Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Tool MCP `list_entries` nhận `q` như REST (cùng service), `q` dài quá là lỗi.
#[tokio::test]
async fn tool_danh_sach_tim_kiem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        entry(&app, "post", "vi", "Bỏ dấu tiếng Việt", "bo-dau").await;
        entry(&app, "post", "vi", "Khác", "khac").await;
        let client = app.mcp("ada").await.unwrap();
        let answer =
            client.call_tool(tool("content.list_entries", json!({"q": "BO DAU"}))).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        let page = answer.structured_content.unwrap();
        assert_eq!(titles(&page), ["Bỏ dấu tiếng Việt"]);
        let answer =
            client.call_tool(tool("content.list_entries", json!({"q": "x".repeat(101)}))).await;
        assert!(answer.is_err() || answer.unwrap().is_error == Some(true));
    })
    .await
    .unwrap();
}

/// Các migration có tới trước m0019 (cột tìm kiếm).
fn released_before_search() -> Vec<&'static str> {
    crate::migration::all()
        .iter()
        .map(|step| step.name())
        .take_while(|name| *name != "m0019_search")
        .collect()
}

/// `content_entry` ở schema trước m0019: mọi cột trừ `search_folded`.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry", scope = tenant)]
struct OldEntry {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    kind: String,
    locale: String,
    title: String,
    slug: String,
    parent_id: Option<Uuid>,
    path: String,
    excerpt: String,
    body: String,
    word_count: i32,
    reading_time_minutes: i32,
    status: String,
    has_unpublished_changes: bool,
    published_at: Option<Timestamp>,
    created_by: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
    translation_group_id: Uuid,
}

/// `content_published` ở schema trước m0019.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_published", scope = tenant)]
struct OldPublished {
    #[record(primary_key)]
    entry_id: Uuid,
    tenant_id: TenantKey,
    kind: String,
    locale: String,
    title: String,
    slug: String,
    path: String,
    excerpt: String,
    body: String,
    word_count: i32,
    reading_time_minutes: i32,
    published_at: Timestamp,
    updated_at: Timestamp,
    ai_label: String,
    ai_reviewed: bool,
}

/// Dòng thứ `index` của khách `tenant` như bản trước m0019 ghi: chữ có dấu, chữ hoa, tóm tắt rỗng ở mỗi dòng thứ ba.
fn old_rows(tenant: Uuid, index: usize) -> (OldEntry, OldPublished) {
    let id = Uuid::now_v7();
    let now = Timestamp::now();
    let title = format!("Đường ĐẾN Đà Lạt số {index}");
    let excerpt = if index.is_multiple_of(3) {
        String::new()
    } else {
        format!("Ẩm thực {index} & \"nháy\"")
    };
    let draft = OldEntry {
        id,
        tenant_id: TenantKey::new(TenantId::from_uuid(tenant)),
        kind: "post".to_owned(),
        locale: "vi".to_owned(),
        title: title.clone(),
        slug: format!("bai-{index}"),
        parent_id: None,
        path: format!("/bai-{index}"),
        excerpt: excerpt.clone(),
        body: crate::body::empty().to_string(),
        word_count: 0,
        reading_time_minutes: 0,
        status: "published".to_owned(),
        has_unpublished_changes: false,
        published_at: Some(now),
        created_by: None,
        created_at: now,
        updated_at: now,
        translation_group_id: Uuid::now_v7(),
    };
    let live = OldPublished {
        entry_id: id,
        tenant_id: draft.tenant_id,
        kind: draft.kind.clone(),
        locale: draft.locale.clone(),
        // Bản đã đăng khác bản nháp: mỗi bảng phải tính từ chữ của chính nó.
        title: format!("{title} (đã đăng)"),
        slug: draft.slug.clone(),
        path: draft.path.clone(),
        excerpt,
        body: draft.body.clone(),
        word_count: 0,
        reading_time_minutes: 0,
        published_at: now,
        updated_at: now,
        ai_label: "none".to_owned(),
        ai_reviewed: false,
    };
    (draft, live)
}

/// Nâng database của bản trước m0019 có hơn hai lô dữ liệu (500 dòng một lô) của hai khách: mọi dòng của cả hai bảng có
/// `search_folded` tính từ chính chữ của nó, mọi cột khác y nguyên; lùi rồi nâng lại cũng vậy.
#[tokio::test]
async fn nang_tu_ban_truoc_dien_cot_tim_kiem() {
    let seed = async |database: &Database| {
        let mut rows: Vec<_> = Vec::new();
        for tenant in [Uuid::from_u128(1), Uuid::from_u128(2)] {
            rows.extend((0..600).map(|index| old_rows(tenant, index)));
        }
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        let (drafts, live): (Vec<_>, Vec<_>) = rows.iter().cloned().unzip();
        for chunk in drafts.chunks(200) {
            write.insert_many(chunk.to_vec()).exec().await.unwrap();
        }
        for chunk in live.chunks(200) {
            write.insert_many(chunk.to_vec()).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        (drafts, live)
    };
    let check = async |database: &Database, (drafts, live): &(Vec<OldEntry>, Vec<OldPublished>)| {
        let all = autoxide_testkit::all_tenants(database);
        let read = all.read();
        // Cột cũ y nguyên.
        let mut now: Vec<OldEntry> = read.find().order_asc(OldEntry::ID).all().await.unwrap();
        let mut before = drafts.clone();
        now.sort_by_key(|row| row.id);
        before.sort_by_key(|row| row.id);
        assert!(now == before, "cột cũ của bản nháp đổi");
        let mut now: Vec<OldPublished> = read.find().all().await.unwrap();
        let mut before = live.clone();
        now.sort_by_key(|row| row.entry_id);
        before.sort_by_key(|row| row.entry_id);
        assert!(now == before, "cột cũ của bản đã đăng đổi");
        // Cột mới.
        let rows = read.find::<EntryListing>().all().await.unwrap();
        assert_eq!(rows.len(), 1200);
        for row in rows {
            assert_eq!(row.search_folded, entry_key(&row.title, &row.excerpt));
            assert!(
                row.search_folded.starts_with(" duong den da lat so "),
                "{}",
                row.search_folded
            );
        }
        let rows = read.find::<PublishedListing>().all().await.unwrap();
        assert_eq!(rows.len(), 1200);
        for row in rows {
            assert_eq!(row.search_folded, entry_key(&row.title, &row.excerpt));
            assert!(row.search_folded.contains(" da dang "), "{}", row.search_folded);
        }
    };
    let released = released_before_search();
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}

/// Không N+1: tìm trên danh sách công khai và quản trị chạy số câu SQL như nhau với 2 hay 20 bài khớp.
#[tokio::test]
async fn so_truy_van_tim_kiem_khong_tang_theo_so_bai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let measure = async |app: &TestApp, expected: usize| {
            let mut counts = Vec::new();
            for (uri, token) in [
                (format!("{PUBLIC}&q=bai&limit=50"), None),
                (format!("{ADMIN}?q=bai&limit=50"), Some("ada")),
            ] {
                let request = || {
                    let request = app.get(&uri);
                    match token {
                        Some(token) => request.token(token),
                        None => request,
                    }
                };
                // Lần đầu nạp cache cài đặt theo khách của core; đo lần sau.
                request().send().await.unwrap();
                let (answer, statements) = app.statements(request().send()).await;
                let answer = answer.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{uri}");
                assert_eq!(answer.json()["data"].as_array().unwrap().len(), expected, "{uri}");
                counts.push(statements.len());
            }
            counts
        };
        for index in 0..2 {
            published(&app, "post", "vi", &format!("Bài {index}"), &format!("bai-{index}")).await;
        }
        entry(&app, "post", "vi", "Khác", "khac").await;
        let few = measure(&app, 2).await;
        for index in 2..20 {
            published(&app, "post", "vi", &format!("Bài {index}"), &format!("bai-{index}")).await;
        }
        let many = measure(&app, 20).await;
        assert_eq!(few, many, "số câu SQL tăng theo số bài (N+1)");
        println!("số câu SQL khi tìm (công khai, quản trị): {many:?}");
    })
    .await
    .unwrap();
}

/// Hai khách chung database và một khách database riêng, cùng tiêu đề: tìm (quản trị và công khai) chỉ ra mục của
/// chính khách đó.
#[tokio::test]
async fn tim_kiem_khong_lo_sang_khach_khac() {
    TestDatabase::run(async |test| {
        let tenants = ["shared", "neighbour", "own"];
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("neighbour")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &PUBLISHER)
            .user_in("neighbour", "token-neighbour", ADA, &PUBLISHER)
            .user_in("own", "token-own", ADA, &PUBLISHER)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for tenant in tenants {
            let token = format!("token-{tenant}");
            let body = json!({"kind": "post", "locale": "vi", "title": format!("Chung tên LEAK-{tenant}"),
                "slug": "bai"});
            let answer = app.post(ADMIN).token(&token).json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED);
            let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
            let uri = format!("{ADMIN}/{id}/publish");
            let answer = app.post(&uri).token(&token).header("if-match", "*").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK);
        }
        for tenant in tenants {
            let admin = app
                .get(&format!("{ADMIN}?q=chung%20ten"))
                .token(&format!("token-{tenant}"))
                .send()
                .await
                .unwrap()
                .text();
            let public = app
                .get(&format!("{PUBLIC}&q=chung%20ten"))
                .header("autoxide-tenant", tenant)
                .send()
                .await
                .unwrap()
                .text();
            for body in [admin, public] {
                assert!(body.contains(&format!("LEAK-{tenant}")), "{tenant}: {body}");
                for other in tenants.iter().filter(|other| **other != tenant) {
                    assert!(!body.contains(&format!("LEAK-{other}")), "{tenant}: {body}");
                }
            }
        }
    })
    .await
    .unwrap();
}
