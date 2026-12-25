//! Ô tìm chung và số liệu tổng quan của core (`find.rs`, `figures.rs`): đúng những gì danh sách của module trả cho cùng người gọi, trong
//! các đơn vị họ hỏi; không lộ nhánh khác hay khách khác. Chạy trên cả SQLite và PostgreSQL.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::tenancy::{OrgId, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{Tree, app, call, entry, id, made, publish};
use crate::schedules::{DONE, FAILED, Schedule};
use crate::support_tests::{SqlQueries as _, redo_from};
use crate::terms_model::TermText;

/// Câu trả lời của `GET /kernel/{uri}`; mọi nguồn phải trả lời được.
async fn kernel(app: &TestApp, who: &str, uri: &str) -> Value {
    let answer = app.get(&format!("/api/v1/kernel/{uri}")).token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{uri}: {}", answer.text());
    answer.json()
}

/// Các thứ tìm được: (loại, tên, dòng phụ), đã sắp.
async fn found(app: &TestApp, who: &str, query: &str) -> Vec<(String, String, String)> {
    let answer = kernel(app, who, &format!("find?{query}")).await;
    assert_eq!(answer["data"]["incomplete"], json!([]), "{answer}");
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let mut all = Vec::new();
    for group in answer["data"]["groups"].as_array().unwrap() {
        for item in group["items"].as_array().unwrap() {
            all.push((text(&group["kind"]), text(&item["title"]), text(&item["subtitle"])));
        }
    }
    all.sort();
    all
}

fn row(kind: &str, title: &str, place: &str) -> (String, String, String) {
    (kind.to_owned(), title.to_owned(), place.to_owned())
}

/// Con số `name` mà `who` thấy; `None`: không có trong danh sách.
async fn figure(app: &TestApp, who: &str, name: &str, units: &str) -> Option<i64> {
    let answer = kernel(app, who, &format!("figures?limit=200{units}")).await;
    let all = answer["data"].as_array().unwrap();
    let one = all.iter().find(|one| one["id"] == name)?;
    assert_eq!(one["available"], true, "{one}");
    one["count"].as_i64()
}

async fn seed(app: &TestApp, tree: &Tree) {
    entry(app, "north", Some(tree.a), "post", "Đà Lạt mùa hoa", "da-lat").await;
    entry(app, "north", Some(tree.a1), "page", "Văn phòng Đà Lạt", "van-phong").await;
    entry(app, "south", Some(tree.b), "post", "Đà Lạt về đêm", "ve-dem").await;
    entry(app, "boss", Some(tree.root), "post", "Chung cho Đà Lạt", "chung").await;
    for (who, kind, org, name, slug) in [
        ("north", "category", tree.a, "Đà Lạt", "dl-a"),
        ("south", "tag", tree.b, "đà lạt", "dl-b"),
    ] {
        let texts = json!([
            {"locale": "vi", "name": name, "slug": slug},
            {"locale": "en", "name": "Highlands", "slug": slug},
        ]);
        let term = json!({"kind": kind, "org_id": org.as_uuid(), "translations": texts});
        made(app, "/terms", who, term).await;
    }
}

#[tokio::test]
async fn tim_chung_dung_pham_vi_nguoi_goi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        seed(&app, &tree).await;
        let north = [
            row("content.category", "Đà Lạt", "vi · dl-a"),
            row("content.page", "Văn phòng Đà Lạt", "vi · /van-phong"),
            row("content.post", "Đà Lạt mùa hoa", "vi · /da-lat"),
        ];
        // Có dấu, không dấu, thiếu chữ cuối, đảo thứ tự: như nhau.
        for q in ["q=da+lat", "q=%C4%90%C3%80+L%E1%BA%A0T", "q=da+la", "q=lat+da"] {
            let found = found(&app, "north", q).await;
            let titles = |rows: &[(String, String, String)]| -> Vec<(String, String)> {
                rows.iter().map(|(kind, title, _)| (kind.clone(), title.clone())).collect()
            };
            if q == "q=da+lat" || q.contains('%') {
                assert_eq!(found, north, "{q}");
            }
            assert_eq!(titles(&found).len(), 3, "{q}: {found:?}");
        }
        assert_eq!(
            found(&app, "south", "q=da+lat").await,
            [
                row("content.post", "Đà Lạt về đêm", "vi · /ve-dem"),
                row("content.tag", "đà lạt", "vi · dl-b")
            ]
        );
        // Chỉ nút A: không có trang ở A1.
        assert_eq!(found(&app, "unit", "q=da+lat").await, [north[0].clone(), north[2].clone()]);
        assert_eq!(found(&app, "boss", "q=da+lat").await.len(), 6);
        // Đơn vị đang chọn: thu hẹp, không bao giờ mở rộng.
        let at =
            |org: OrgId, scope: &str| format!("q=da+lat&org_id={}&scope={scope}", org.as_uuid());
        assert_eq!(found(&app, "boss", &at(tree.a, "subtree")).await, north);
        assert_eq!(found(&app, "boss", &at(tree.a1, "unit")).await, [north[1].clone()]);
        assert_eq!(found(&app, "north", &at(tree.b, "subtree")).await, []);
        // Chọn loại; chữ chỉ có dấu câu không liệt kê gì.
        assert_eq!(found(&app, "north", "q=is:page+da+lat").await, [north[1].clone()]);
        assert_eq!(found(&app, "north", "q=...").await, []);
        assert_eq!(found(&app, "boss", "q=da+lat&limit=1").await.len(), 4);
    })
    .await
    .unwrap();
}

/// Cùng tập với `GET /content/entries?q=` cho từng người, kể cả bản nháp của người khác, bài đang đăng, bài đang bị ẩn.
#[tokio::test]
async fn tim_chung_khop_danh_sach_cua_module() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        seed(&app, &tree).await;
        let hidden = id(&entry(&app, "north", Some(tree.a), "post", "Đà Lạt bị ẩn", "bi-an").await);
        publish(&app, "north", &hidden).await;
        let why = crate::restrictions_public_tests::complaint();
        made(&app, &format!("/entries/{hidden}/restrictions"), "north", why).await;
        for who in ["north", "south", "unit", "boss"] {
            for kind in ["post", "page"] {
                let (_, list) =
                    call(&app, "GET", &format!("/entries?q=da+lat&kind={kind}"), who, None).await;
                let mut listed: Vec<String> = list["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|one| one["title"].as_str().unwrap().to_owned())
                    .collect();
                listed.sort();
                let found = found(&app, who, &format!("q=da+lat+is:{kind}&limit=20")).await;
                let found: Vec<String> = found.into_iter().map(|(_, title, _)| title).collect();
                assert_eq!(found, listed, "{who} {kind}");
            }
        }
        let north = found(&app, "north", "q=bi+an").await;
        assert_eq!(north, [row("content.post", "Đà Lạt bị ẩn", "vi · /bi-an")]);
    })
    .await
    .unwrap();
}

/// Đổi tên thì tìm theo tên mới; tên khớp ở nhiều ngôn ngữ chỉ ra một dòng, và không chiếm chỗ của chuyên mục khác.
#[tokio::test]
async fn tim_chuyen_muc_theo_ten() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut ids = Vec::new();
        for n in 0..6 {
            let texts = json!([
                {"locale": "vi", "name": "Tin", "slug": format!("tin-{n}")},
                {"locale": "en", "name": "Tin", "slug": format!("tin-{n}")},
            ]);
            let term = json!({"kind": "tag", "translations": texts});
            ids.push(id(&made(&app, "/terms", "south", term).await));
        }
        assert_eq!(found(&app, "south", "q=tin&limit=5").await.len(), 5);
        assert_eq!(found(&app, "south", "q=tin&limit=20").await.len(), 6);
        let renamed = json!({"translations": [{"locale": "vi", "name": "Khác", "slug": "khac"}]});
        let uri = format!("/terms/{}", ids[0]);
        let (status, answer) = call(&app, "PATCH", &uri, "south", Some(renamed)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(found(&app, "south", "q=khac").await, [row("content.tag", "Khác", "vi · khac")]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_quyen_doc_hay_o_khach_khac_thi_khong_thay_gi() {
    TestDatabase::run(async |test| {
        let all = crate::org_tests::ALL;
        let app = TestApp::builder(test)
            .tenant("one")
            .tenant("two")
            .user_in("one", "ada", 1, &all)
            .user_in("one", "banner", 2, &["content.placements.manage"])
            .user_in("two", "eve", 3, &all)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let post = json!({"kind": "post", "locale": "vi", "title": "Bí mật", "slug": "bi-mat"});
        let post = id(&made(&app, "/entries", "ada", post).await);
        made(&app, &format!("/entries/{post}/request-review"), "ada", json!({})).await;
        assert_eq!(found(&app, "ada", "q=bi+mat").await.len(), 1);
        assert_eq!(figure(&app, "ada", "content.reviews_waiting", "").await, Some(1));
        for who in ["banner", "eve"] {
            assert_eq!(found(&app, who, "q=bi+mat").await, [], "{who}");
        }
        assert_eq!(figure(&app, "banner", "content.reviews_waiting", "").await, None);
        assert_eq!(figure(&app, "eve", "content.reviews_waiting", "").await, Some(0));
    })
    .await
    .unwrap();
}

/// Lịch của mục `entry` ở nút `org`, thôi chờ `days` ngày trước.
async fn schedule(app: &TestApp, org: OrgId, status: &str, days: i64) {
    let tenant = app.default_tenant();
    let then = Timestamp::now() - Duration::from_days(days);
    let write = tenant.db().begin_write().await.unwrap();
    let row = Schedule {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: org.as_uuid(),
        entry_id: Uuid::now_v7(),
        action: "publish".to_owned(),
        run_at: then,
        status: status.to_owned(),
        entry_version: None,
        requested_by: None,
        error_code: None,
        created_by: None,
        created_at: then,
        finished_at: Some(then),
    };
    write.insert(row).exec().await.unwrap();
    write.commit().await.unwrap();
}

#[tokio::test]
async fn so_lieu_dung_pham_vi_nguoi_goi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        for (who, org, slug) in
            [("north", tree.a, "a"), ("north", tree.a1, "a1"), ("south", tree.b, "b")]
        {
            let post = id(&entry(&app, who, Some(org), "post", "Bài", slug).await);
            made(&app, &format!("/entries/{post}/request-review"), who, json!({})).await;
        }
        // Không chờ duyệt thì không đếm.
        entry(&app, "north", Some(tree.a), "post", "Nháp", "nhap").await;
        for (org, status, days) in [
            (tree.a, FAILED, 0),
            (tree.a1, FAILED, 6),
            (tree.a1, FAILED, 8),
            (tree.a, DONE, 0),
            (tree.b, FAILED, 1),
        ] {
            schedule(&app, org, status, days).await;
        }
        let below = |org: OrgId| format!("&org_id={}", org.as_uuid());
        let only = |org: OrgId| format!("&org_id={}&scope=unit", org.as_uuid());
        for name in ["content.reviews_waiting", "content.schedules_failed"] {
            for (who, units, expected) in [
                ("north", String::new(), 2),
                ("south", String::new(), 1),
                ("unit", String::new(), 1),
                ("boss", String::new(), 3),
                ("boss", below(tree.a), 2),
                ("boss", only(tree.a), 1),
                ("boss", below(tree.root), 3),
            ] {
                let count = figure(&app, who, name, &units).await;
                assert_eq!(count, Some(expected), "{name} {who} {units}");
            }
            // Đơn vị không với tới: không có con số nào, hoặc 0.
            let other = figure(&app, "north", name, &below(tree.b)).await;
            assert!(other.is_none_or(|count| count == 0), "{name}: {other:?}");
        }
        for who in ["north", "south", "unit", "boss"] {
            let (_, list) = call(&app, "GET", "/reviews?count=true", who, None).await;
            let count = figure(&app, who, "content.reviews_waiting", "").await;
            assert_eq!(list["pagination"]["total"].as_i64(), count, "{who}");
        }
        // Nhãn theo ngôn ngữ của người xem.
        let uri = "/api/v1/kernel/figures?limit=200";
        let answer = app.get(uri).token("boss").header("accept-language", "vi");
        let answer = answer.send().await.unwrap().text().to_owned();
        assert!(
            answer.contains("đang chờ duyệt") && answer.contains("trong 7 ngày qua"),
            "{answer}"
        );
    })
    .await
    .unwrap();
}

/// Khách nhiều bài, chữ hiếm: câu tìm đi từ chỉ mục, không đọc từng bài của khách.
#[tokio::test]
async fn chu_hiem_tim_bang_chi_muc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        entry(&app, "north", Some(tree.a), "post", "Bài mẫu", "mau").await;
        let tenant = app.default_tenant();
        let read = tenant.db().read_latest();
        let find = read.find::<crate::entity::Entry>();
        let mut sample = find.limit(1).one().await.unwrap().unwrap();
        let rows = (0..3000).map(|n| {
            sample.id = Uuid::now_v7();
            sample.translation_group_id = sample.id;
            sample.slug = format!("bai-{n}");
            sample.path = format!("/bai-{n}");
            sample.title = if n == 1500 { "Kohinoor".to_owned() } else { format!("Bài số {n}") };
            sample.search_folded = crate::search::entry_key(&sample.title, "");
            sample.clone()
        });
        let rows: Vec<_> = rows.collect();
        let write = tenant.db().begin_write().await.unwrap();
        for chunk in rows.chunks(200) {
            write.insert_many(chunk.to_vec()).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        let (rows, statements) = app.statements(found(&app, "north", "q=kohinoor+is:post")).await;
        assert_eq!(rows, [row("content.post", "Kohinoor", "vi · /bai-1500")]);
        match test.backend() {
            DatabaseBackend::Sqlite => assert!(
                statements.iter().any(|sql| sql.contains("content_entry_search_folded_text")),
                "{statements:#?}"
            ),
            // PostgreSQL tự chọn theo thống kê, và bảng nhỏ thế này thì quét rẻ hơn: chỉ kiểm chỉ mục có đó.
            DatabaseBackend::Postgres => {
                let database = autoxide_testkit::all_tenants(app.database());
                let sql = "SELECT indexdef FROM pg_indexes \
                           WHERE indexname = 'content_entry_search_folded_text'";
                let found = database.read_latest().sql(sql).all::<(String,)>().await.unwrap();
                assert!(found.len() == 1 && found[0].0.contains("gin_trgm_ops"), "{found:?}");
            }
        }
    })
    .await
    .unwrap();
}

/// Nâng database có nhiều tên chuyên mục hơn một lô, hai khách cùng giữ một `id` (sau khi tách khách): mỗi dòng có khoá tìm của chính tên nó.
#[tokio::test]
async fn nang_dien_khoa_tim_cho_ten_co_san() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let tenants = [app.default_tenant().id().as_uuid(), Uuid::from_u128(0x7e4)];
        let mut rows = Vec::new();
        for n in 0..700 {
            let (id, term_id) = (Uuid::now_v7(), Uuid::now_v7());
            for (at, tenant) in tenants.into_iter().enumerate() {
                rows.push(TermText {
                    id,
                    tenant_id: TenantKey::new(TenantId::from_uuid(tenant)),
                    term_id,
                    kind: "tag".to_owned(),
                    locale: "vi".to_owned(),
                    name: format!("Thẻ {at}-{n}"),
                    slug: format!("the-{n}"),
                    description: String::new(),
                    ai_label: "none".to_owned(),
                    search_folded: String::new(),
                });
            }
        }
        let database = autoxide_testkit::all_tenants(app.database());
        let write = database.begin_write().await.unwrap();
        for chunk in rows.chunks(200) {
            write.insert_many(chunk.to_vec()).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        redo_from(&app, "m0032_find").await;
        let rows = database.read_latest().find::<TermText>().all().await.unwrap();
        assert_eq!(rows.len(), 1400);
        for row in rows {
            let name = row.name.replace("Thẻ", "the").replace('-', " ");
            assert_eq!(row.search_folded, format!(" {name} "));
        }
    })
    .await
    .unwrap();
}
