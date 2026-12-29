//! Đường lùi (`down`) của MỌI migration, trên database có dữ liệu thật ở mọi bảng. Chạy trên cả SQLite và PostgreSQL.
//!
//! Từ database đầy đủ, lùi từng bước một về trống; ở mỗi bước:
//! - lùi: bảng, cột, index đúng y như khi mới nâng TỚI bước trước (không mất cột của migration khác, không để sót), và mọi
//!   dòng, mọi giá trị còn cột thì còn nguyên — trừ thứ migration đó cố ý đổi ([`after_down`]);
//! - nâng lại: schema như trước khi lùi, dữ liệu còn nguyên.
//!
//! Danh sách bước lấy từ `migration::all()` nên migration mới tự được thử; bảng mới thì phải thêm dữ liệu ở [`fill`].

use std::collections::BTreeMap;

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::privacy::{Subject, SubjectData as _};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{SchemaSnapshot, TableSnapshot, TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::org_tests::{call, id, made};
use crate::schedules_tests::at;
use crate::support_tests::{SqlQueries as _, step_down, step_up};

/// Mọi quyền trên cả khách, một người dùng duy nhất.
const WHO: &str = "boss";

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user(WHO, 1, &crate::org_tests::ALL)
        .publish_users()
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Bảng của module, trừ sổ migration do kernel giữ và bảng của chỉ mục tìm trên SQLite (database tự dựng lại từ bảng nguồn).
async fn schema(app: &TestApp) -> SchemaSnapshot {
    let own = |name: &str| {
        name.starts_with("content_")
            && name != "content_migrations"
            && !name.contains("_search_folded_text")
    };
    autoxide_testkit::schema_snapshot_where(app.database(), own).await.unwrap()
}

/// Một dòng: cột → giá trị dạng chữ.
type Row = BTreeMap<String, String>;
/// Bảng → các dòng (sắp theo giá trị, để so không phụ thuộc thứ tự đọc).
type Data = BTreeMap<String, Vec<Row>>;

/// Ngăn giữa hai cột trong câu đọc; không có trong dữ liệu mẫu.
const BETWEEN: &str = " <|> ";

/// Mọi dòng của mọi bảng trong `schema`, đọc bằng SQL theo cột ĐANG CÓ: record của module theo schema hiện tại nên không
/// đọc được database ở bước cũ.
async fn data(app: &TestApp, test: &TestDatabase, schema: &SchemaSnapshot) -> Data {
    let read = autoxide_testkit::all_tenants(app.database()).read_latest();
    let mut data = Data::new();
    for table in &schema.tables {
        let cells: Vec<String> = table
            .columns
            .iter()
            .map(|column| match test.backend() {
                // `quote`: UUID lưu dạng byte cũng thành chữ được.
                DatabaseBackend::Sqlite => format!("quote(\"{}\")", column.name),
                DatabaseBackend::Postgres => {
                    format!("COALESCE(CAST(\"{}\" AS TEXT), 'NULL')", column.name)
                }
            })
            .collect();
        let cells = cells.join(&format!(" || '{BETWEEN}' || "));
        let query = format!("SELECT {cells} FROM \"{}\"", table.name);
        let found = read.sql(&query).all::<(String,)>().await.unwrap();
        let mut rows: Vec<Row> = found
            .iter()
            .map(|(line,)| {
                let names = table.columns.iter().map(|column| column.name.clone());
                names.zip(line.split(BETWEEN).map(str::to_owned)).collect()
            })
            .collect();
        rows.sort_unstable();
        data.insert(table.name.clone(), rows);
    }
    data
}

/// `data` chỉ còn các bảng, cột có trong `schema`.
fn only(schema: &SchemaSnapshot, data: &Data) -> Data {
    let mut kept = Data::new();
    for table in &schema.tables {
        let Some(rows) = data.get(&table.name) else { continue };
        let mut rows = rows.clone();
        for row in &mut rows {
            row.retain(|name, _| table.columns.iter().any(|column| column.name == *name));
        }
        rows.sort_unstable();
        kept.insert(table.name.clone(), rows);
    }
    kept
}

/// Dữ liệu phải còn sau khi lùi bước `step`: `before`, trừ thứ `down` của bước đó cố ý đổi trong bảng của bước trước.
fn after_down(step: &str, mut before: Data) -> Data {
    let mut change = |table: &str, edit: &dyn Fn(&mut Vec<Row>)| {
        edit(before.get_mut(table).unwrap());
    };
    match step {
        // Bản cũ không biết cờ ẩn vì lý do pháp lý: mục đang ẩn bị gỡ khỏi website, không hiện lại.
        "m0024_restriction" => {
            let hidden = |row: &Row| ["1", "true"].contains(&row["restricted"].as_str());
            change("content_published", &|rows| rows.retain(|row| !hidden(row)));
            change("content_entry", &|rows| {
                for row in rows.iter_mut().filter(|row| hidden(row)) {
                    let status = row.get_mut("status").unwrap();
                    *status = status.replace("published", "draft");
                }
            });
            let entries = before["content_entry"].iter();
            let gone: Vec<String> =
                entries.filter(|row| hidden(row)).map(|row| row["id"].clone()).collect();
            assert_eq!(gone.len(), 1, "dữ liệu mẫu phải có mục đang ẩn");
            let auto = before.get_mut("content_redirect").unwrap().iter_mut();
            for row in auto.filter(|row| gone.contains(&row["entry_id"])) {
                assert_ne!(
                    row["status_code"], "410",
                    "dữ liệu mẫu phải có địa chỉ cũ đang chuyển hướng"
                );
                row.insert("status_code".to_owned(), "410".to_owned());
                for column in ["to_url", "to_path"] {
                    row.insert(column.to_owned(), "NULL".to_owned());
                }
            }
            before.get_mut("content_seo").unwrap().retain(|row| {
                !(gone.contains(&row["entry_id"]) && row["stage"].contains("published"))
            });
        }
        // Bản cũ không có phạm vi địa chỉ của chuyên mục, thẻ.
        "m0030_term_address" => change("content_redirect", &|rows| {
            let all = rows.len();
            rows.retain(|row| !["category", "tag"].iter().any(|one| row["scope"].contains(one)));
            assert!(rows.len() < all, "dữ liệu mẫu phải có chuyển hướng của chuyên mục");
        }),
        // Bản cũ không có phạm vi địa chỉ của bài viết: các chuyển hướng tự động đó bị bỏ.
        "m0015_redirect_source" => change("content_redirect", &|rows| {
            let all = rows.len();
            rows.retain(|row| !row["scope"].contains("post"));
            assert!(rows.len() < all, "dữ liệu mẫu phải có chuyển hướng của bài viết");
        }),
        // Bản cũ chỉ biết nháp.
        "m0003_publish" => change("content_entry", &|rows| {
            for row in rows {
                let status = row.get_mut("status").unwrap();
                *status = status.replace("published", "draft").replace("archived", "draft");
            }
        }),
        _ => {}
    }
    before
}

/// Bảng, để báo lỗi gọn khi hai schema khác nhau.
fn table<'a>(schema: &'a SchemaSnapshot, name: &str) -> Option<&'a TableSnapshot> {
    schema.tables.iter().find(|table| table.name == name)
}

fn assert_schema(what: &str, found: &SchemaSnapshot, expected: &SchemaSnapshot) {
    assert_eq!(found.table_names(), expected.table_names(), "{what}: các bảng");
    for one in &expected.tables {
        assert_eq!(table(found, &one.name), Some(one), "{what}: bảng {}", one.name);
    }
}

fn assert_data(what: &str, found: &Data, expected: &Data) {
    for (table, rows) in expected {
        // Chỉ in dòng lệch: in cả bảng thì không đọc được.
        let lost: Vec<&Row> = rows.iter().filter(|row| !found[table].contains(row)).collect();
        let odd: Vec<&Row> = found[table].iter().filter(|row| !rows.contains(row)).collect();
        assert!(
            lost.is_empty() && odd.is_empty() && rows.len() == found[table].len(),
            "{what}: dữ liệu của {table}\n  phải có: {lost:#?}\n  mà thấy: {odd:#?}"
        );
    }
}

async fn put(app: &TestApp, uri: &str, body: Value) {
    let (status, answer) = call(app, "PUT", uri, WHO, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
}

/// Dữ liệu ở mọi bảng, qua API: bài, cây trang, bản dịch, bản đã đăng / đã gỡ / lưu trữ, chuyên mục, thẻ, tác giả, SEO, chuyển
/// hướng tay và tự động, phiên bản, lịch, yêu cầu duyệt, vị trí và banner.
async fn fill(app: &TestApp) {
    let text = |line: &str| {
        let inside = json!([{"type": "text", "text": line}]);
        json!({"type": "doc", "content": [{"type": "paragraph", "content": inside}]})
    };
    let entry = async |kind: &str, slug: &str, more: Value| {
        let mut body = json!({
            "kind": kind, "locale": "vi", "title": format!("Tiêu đề {slug}"), "slug": slug,
            "excerpt": "Tóm tắt có dấu", "body": text(slug),
        });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        id(&made(app, "/entries", WHO, body).await)
    };
    let act = async |entry: &str, action: &str| {
        made(app, &format!("/entries/{entry}/{action}"), WHO, json!({})).await
    };
    let post = entry("post", "bai", json!({})).await;
    let parent = entry("page", "cha", json!({})).await;
    let child = entry("page", "con", json!({"parent_id": parent})).await;
    for shown in [&post, &parent, &child] {
        act(shown, "publish").await;
    }
    // Đổi slug rồi đăng lại: chuyển hướng tự động của bài viết và của trang.
    for (moved, slug) in [(&post, "bai-moi"), (&child, "con-moi")] {
        let uri = format!("/entries/{moved}");
        let (status, answer) = call(app, "PATCH", &uri, WHO, Some(json!({"slug": slug}))).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        act(moved, "publish").await;
    }
    // Chuyển hướng tay trùng địa chỉ cũ của bài viết: hai phạm vi khác nhau, bản cũ chỉ giữ được một.
    made(app, "/redirects", WHO, json!({"from_path": "/bai", "to_url": "/khac"})).await;
    let old = entry("post", "cu", json!({})).await;
    act(&old, "archive").await;
    let english = json!({"locale": "en", "title": "Post", "slug": "post"});
    made(app, &format!("/entries/{post}/translations"), WHO, english).await;
    let draft = entry("post", "nhap", json!({})).await;
    put(app, &format!("/entries/{draft}/ai"), json!({"label": "ai_assisted"})).await;
    act(&draft, "request-review").await;
    let when = json!({"action": "publish", "run_at": at(60)});
    made(app, &format!("/entries/{draft}/schedules"), WHO, when).await;

    let names = |slug: &str| {
        json!([
            {"locale": "vi", "name": slug, "slug": slug, "description": "Mô tả"},
            {"locale": "en", "name": slug, "slug": slug},
        ])
    };
    let term = json!({"kind": "category", "translations": names("tin")});
    let news = id(&made(app, "/terms", WHO, term).await);
    let term = json!({"kind": "category", "parent_id": news, "translations": names("trong-nuoc")});
    let local = id(&made(app, "/terms", WHO, term).await);
    let seo = json!({"meta_title": "Tin tức mỗi ngày", "noindex": true});
    put(app, &format!("/terms/{news}/seo/vi"), seo).await;
    put(app, &format!("/entries/{post}/terms"), json!({"term_ids": [local, news]})).await;
    // Đổi slug chuyên mục: địa chỉ cũ chuyển hướng.
    let renamed =
        Some(json!({"translations": [{"locale": "vi", "name": "Tin", "slug": "tin-moi"}]}));
    let (status, answer) = call(app, "PATCH", &format!("/terms/{news}"), WHO, renamed).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let author = json!({
        "name": "Khách mời", "bio": "Đầu bếp", "photo_file_id": uuid::Uuid::from_u128(7),
        "user_id": uuid::Uuid::from_u128(8),
    });
    let first = id(&made(app, "/authors", WHO, author).await);
    let second = id(&made(app, "/authors", WHO, json!({"name": "Người khác"})).await);
    put(app, &format!("/entries/{post}/authors"), json!({"author_ids": [second, first]})).await;
    // Một hồ sơ xoá theo yêu cầu: chỉ còn trong sổ.
    let gone = id(&made(app, "/authors", WHO, json!({"name": "Đòi xoá"})).await);
    let gone = Subject::Contact(gone.parse().unwrap());
    crate::people::People::offline().erase(&app.default_tenant(), &gone).await.unwrap();
    let seo = json!({"meta_title": "Tiêu đề tìm kiếm", "noindex": true});
    put(app, &format!("/entries/{post}/seo"), seo).await;
    let hidden = entry("post", "vi-pham", json!({})).await;
    put(app, &format!("/entries/{hidden}/seo"), json!({"meta_title": "Vi phạm"})).await;
    act(&hidden, "publish").await;
    // Từng đổi địa chỉ: chuyển hướng tự động của nó phải thành "đã gỡ" khi lùi.
    let moved = Some(json!({"slug": "vi-pham-moi"}));
    call(app, "PATCH", &format!("/entries/{hidden}"), WHO, moved).await;
    act(&hidden, "publish").await;
    let why = crate::restrictions_public_tests::complaint();
    made(app, &format!("/entries/{hidden}/restrictions"), WHO, why).await;
    made(app, "/placements", WHO, json!({"key": "home.hero", "name": "Đầu trang"})).await;
    let banner = json!({"locale": "vi", "title": "Khuyến mãi", "link_url": "/khuyen-mai"});
    made(app, "/placements/home.hero/banners", WHO, banner).await;
    // Khách vừa tách ra mà việc dọn chưa chạy.
    let tenant = app.default_tenant();
    let transaction = tenant.db().begin_write().await.unwrap();
    crate::split_mark::put(&transaction, tenant.id()).await.unwrap();
    transaction.commit().await.unwrap();
}

/// Lùi từng migration từ mới nhất về database trống, mỗi bước lùi – nâng – lùi (đầu file).
#[tokio::test]
async fn lui_tung_migration_voi_du_lieu_that() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Schema chuẩn của từng bước: lùi hết khi chưa có dữ liệu, rồi nâng từng bước.
        let full = schema(&app).await;
        let mut steps = Vec::new();
        while let Some(step) = step_down(&app).await {
            steps.push(step);
        }
        steps.reverse();
        assert!(steps.len() >= crate::migration::all().len(), "{steps:?}");
        // `levels[n]`: schema sau n bước đầu.
        let mut levels = vec![schema(&app).await];
        assert!(levels[0].tables.is_empty(), "lùi hết thì không còn bảng nào: {:?}", levels[0]);
        for step in &steps {
            step_up(&app, step).await;
            levels.push(schema(&app).await);
        }
        assert_schema("lùi hết rồi nâng", &levels[steps.len()], &full);

        fill(&app).await;
        let filled = data(&app, test, &full).await;
        for (table, rows) in &filled {
            assert!(!rows.is_empty(), "`fill` chưa có dữ liệu cho bảng {table}");
        }

        for (at, step) in steps.iter().enumerate().rev() {
            let (high, low) = (&levels[at + 1], &levels[at]);
            let before = data(&app, test, high).await;
            let kept = only(low, &after_down(step, before));

            assert_eq!(step_down(&app).await.as_ref(), Some(step));
            assert_schema(&format!("lùi {step}"), &schema(&app).await, low);
            assert_data(&format!("lùi {step}"), &data(&app, test, low).await, &kept);

            step_up(&app, step).await;
            assert_schema(&format!("nâng lại {step}"), &schema(&app).await, high);
            let again = only(low, &data(&app, test, high).await);
            assert_data(&format!("nâng lại {step}"), &again, &kept);

            assert_eq!(step_down(&app).await.as_ref(), Some(step));
            assert_data(&format!("lùi lần hai {step}"), &data(&app, test, low).await, &kept);
        }
        assert!(schema(&app).await.tables.is_empty());
    })
    .await
    .unwrap();
}

/// Database của bản đầu tiên (chỉ còn các mục) nâng một mạch tới bản này: mọi mục còn, thành bản nháp dùng được — đọc, tìm,
/// đăng đúng địa chỉ — chứ không mang trạng thái "đã đăng" mà không có bản đăng.
#[tokio::test]
async fn nang_tu_ban_dau_tien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        fill(&app).await;
        let (_, before) = call(&app, "GET", "/entries", WHO, None).await;
        let mut steps = Vec::new();
        while steps.last().is_none_or(|step| step != "m0002_entry_body") {
            steps.push(step_down(&app).await.unwrap());
        }
        for step in steps.iter().rev() {
            step_up(&app, step).await;
        }
        let (status, after) = call(&app, "GET", "/entries", WHO, None).await;
        assert_eq!(status, StatusCode::OK, "{after}");
        let ids = |page: &Value| -> Vec<String> {
            page["data"].as_array().unwrap().iter().map(id).collect()
        };
        assert_eq!(ids(&after), ids(&before));
        for row in after["data"].as_array().unwrap() {
            assert_eq!(row["status"], "draft", "{row}");
        }
        let (_, found) = call(&app, "GET", "/entries?q=tieu%20de%20bai", WHO, None).await;
        let post = id(&found["data"][0]);
        let shown = made(&app, &format!("/entries/{post}/publish"), WHO, json!({})).await;
        assert_eq!(shown["status"], "published");
    })
    .await
    .unwrap();
}
