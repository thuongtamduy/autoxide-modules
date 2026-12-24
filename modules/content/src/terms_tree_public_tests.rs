//! Trang chuyên mục cha, `/public/entries?term=` và feed lấy bài của CẢ CÂY CON: bài chỉ ở cấp cháu, mỗi bài một lần kể
//! cả qua ranh giới trang, cây không có bài đăng thì 404, cách ly khách / website, bài bị ẩn, ETag, và luôn khớp với
//! chuyên mục con mà menu hiện. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Content;
use crate::org_public_tests::{fetch, fetch_json, sites};
use crate::org_tests::{Tree, app_with, call, entry, id, made, publish};
use crate::public_tests::PUBLISHER;
use crate::restrictions_public_tests::{lift, restrict};
use crate::support_tests::SqlQueries as _;

/// Như `org_tests::app`, thêm địa chỉ website (feed cần).
async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    app_with(test, |builder, _| builder.setting("APP_CONTENT_SITE_URL", "https://example.com"))
        .await
}

async fn category(app: &TestApp, parent: Option<&str>, org: Option<OrgId>, slug: &str) -> String {
    let mut body = json!({"kind": "category", "parent_id": parent,
        "translations": [{"locale": "vi", "name": slug, "slug": slug}]});
    if let Some(org) = org {
        body["org_id"] = json!(org.as_uuid());
    }
    id(&made(app, "/terms", "boss", body).await)
}

async fn attach(app: &TestApp, entry: &str, terms: &[&str]) {
    let body = json!({"term_ids": terms});
    let (status, answer) =
        call(app, "PUT", &format!("/entries/{entry}/terms"), "boss", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

/// Bài viết tiếng Việt đang đăng ở nút `org`, mang các chuyên mục `terms`; slug là tiêu đề.
async fn post(app: &TestApp, org: Option<OrgId>, slug: &str, terms: &[&str]) -> String {
    let entry = id(&entry(app, "boss", org, "post", slug, slug).await);
    attach(app, &entry, terms).await;
    publish(app, "boss", &entry).await;
    entry
}

fn slugs(rows: &Value) -> Vec<String> {
    rows.as_array().unwrap().iter().map(|row| row["slug"].as_str().unwrap().to_owned()).collect()
}

/// Đi hết các trang của `uri` (mỗi trang một bài), trả slug theo thứ tự. `rows`: con trỏ tới mảng bài trong thân.
async fn walk(app: &TestApp, uri: &str, rows: &str) -> Vec<String> {
    let mut all = Vec::new();
    let mut cursor = String::new();
    loop {
        let (status, body) = fetch_json(app, &format!("{uri}&limit=1{cursor}")).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        all.extend(slugs(body.pointer(rows).unwrap()));
        let pagination = if rows == "/data" { "/pagination" } else { "/data/pagination" };
        match body.pointer(pagination).unwrap()["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => return all,
        }
        assert!(all.len() < 20, "phân trang không dừng: {all:?}");
    }
}

/// Trang chuyên mục `slug`: các slug bài, hay `None` khi 404.
async fn page(app: &TestApp, slug: &str, site: &str) -> Option<Vec<String>> {
    let uri = format!("/terms/category/{slug}?locale=vi&order=asc{site}");
    let (status, body) = fetch_json(app, &uri).await;
    if status == StatusCode::NOT_FOUND {
        assert_eq!(body["code"], "content.public_term_not_found", "{body}");
        return None;
    }
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    Some(slugs(&body["data"]["entries"]))
}

#[tokio::test]
async fn cha_gom_bai_ca_cay_con_moi_bai_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let root = category(&app, None, None, "goc").await;
        let child = category(&app, Some(&root), None, "con").await;
        let grandchild = category(&app, Some(&child), None, "chau").await;
        let sibling = category(&app, Some(&root), None, "anh-em").await;
        let outside = category(&app, None, None, "ngoai").await;
        post(&app, None, "ngoai-cay", &[&outside]).await;
        assert_eq!(page(&app, "goc", "").await, None, "cây chưa có bài");

        // Bài chỉ ở cấp cháu.
        post(&app, None, "o-chau", &[&grandchild]).await;
        for slug in ["goc", "con", "chau"] {
            assert_eq!(page(&app, slug, "").await, Some(vec!["o-chau".to_owned()]), "{slug}");
        }
        assert_eq!(page(&app, "anh-em", "").await, None);

        // Bài thuộc cả cha, con, cháu và anh em: một lần, kể cả khi mỗi trang một bài.
        post(&app, None, "o-moi-cap", &[&root, &child, &grandchild, &sibling]).await;
        post(&app, None, "o-anh-em", &[&sibling, &outside]).await;
        let all = ["o-chau", "o-moi-cap", "o-anh-em"];
        let newest = ["o-anh-em", "o-moi-cap", "o-chau"];
        assert_eq!(
            walk(&app, "/terms/category/goc?locale=vi&order=asc", "/data/entries").await,
            all
        );
        assert_eq!(walk(&app, "/terms/category/goc?locale=vi", "/data/entries").await, newest);
        assert_eq!(walk(&app, &format!("/entries?locale=vi&term={root}"), "/data").await, newest);
        assert_eq!(
            walk(&app, &format!("/entries?locale=vi&term={child}"), "/data").await,
            ["o-moi-cap", "o-chau"]
        );
        let (_, counted) =
            fetch_json(&app, &format!("/entries?locale=vi&term={root}&count=true")).await;
        assert_eq!(counted["pagination"]["total"], 3, "{counted}");

        let (status, feed) = fetch(&app, &format!("/feed.xml?locale=vi&term={root}")).await;
        assert_eq!(status, StatusCode::OK, "{feed}");
        assert_eq!(feed.matches("<entry>").count(), 3, "{feed}");
        assert!(!feed.contains("ngoai-cay"), "{feed}");

        // Danh sách quản trị giữ nguyên: không lọc theo cây.
        let (status, admin) = call(&app, "GET", "/entries?count=true", "boss", None).await;
        assert_eq!((status, &admin["pagination"]["total"]), (StatusCode::OK, &json!(4)));
    })
    .await
    .unwrap();
}

/// Cây sâu nhất cho phép (5 cấp): bài chỉ ở cấp cuối vẫn lên tới gốc. Khách tắt một ngôn ngữ thì trang cha, danh sách
/// lọc theo cha và feed ở ngôn ngữ đó không còn gì.
#[tokio::test]
async fn cay_nam_cap_va_ngon_ngu_da_tat() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let mut levels: Vec<String> = Vec::new();
        for depth in 1..=5 {
            let body = json!({"kind": "category", "parent_id": levels.last(), "translations": [
                {"locale": "en", "name": format!("l{depth}"), "slug": format!("l{depth}")}]});
            levels.push(id(&made(&app, "/terms", "boss", body).await));
        }
        let body = json!({"kind": "post", "locale": "en", "title": "deep", "slug": "deep"});
        let deep = id(&made(&app, "/entries", "boss", body).await);
        attach(&app, &deep, &[&levels[4]]).await;
        publish(&app, "boss", &deep).await;
        let uris = [
            "/terms/category/l1?locale=en".to_owned(),
            format!("/entries?locale=en&term={}", levels[0]),
            format!("/feed.xml?locale=en&term={}", levels[0]),
        ];
        for uri in &uris {
            let (status, body) = fetch(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert!(body.contains("deep"), "{uri}: {body}");
        }
        let answer = app
            .put("/api/v1/kernel/settings/content.locales")
            .token("boss")
            .json(json!({"value": "vi"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        for uri in &uris {
            let (status, problem) = fetch_json(&app, uri).await;
            assert_eq!(
                (status, problem["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("content.locale_not_allowed")),
                "{uri}"
            );
        }
    })
    .await
    .unwrap();
}

/// Đăng / gỡ / ẩn bài ở chuyên mục con đổi trang cha: nội dung, ETag (bản cũ không còn được 304), và 404 khi hết bài.
#[tokio::test]
async fn dang_go_an_bai_o_con_doi_trang_cha() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let root = category(&app, None, None, "goc").await;
        let child = category(&app, Some(&root), None, "con").await;
        post(&app, None, "cu", &[&child]).await;
        let uri = "/api/v1/content/public/terms/category/goc?locale=vi";
        let etag = async || {
            let answer = app.get(uri).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            answer.header("etag").to_owned()
        };
        let before = etag().await;
        let unchanged = app.get(uri).header("if-none-match", &before).send().await.unwrap();
        assert_eq!(unchanged.status_code(), StatusCode::NOT_MODIFIED);

        let new = post(&app, None, "moi", &[&child]).await;
        let after = etag().await;
        assert_ne!(before, after);
        let changed = app.get(uri).header("if-none-match", &before).send().await.unwrap();
        assert_eq!(changed.status_code(), StatusCode::OK);

        // Bài bị ẩn vì pháp lý: vắng ở trang cha, danh sách, feed; gỡ ẩn thì trở lại.
        let restriction = restrict(&app, "boss", &new).await;
        assert_eq!(page(&app, "goc", "").await, Some(vec!["cu".to_owned()]));
        assert_eq!(etag().await, before);
        assert_eq!(walk(&app, &format!("/entries?locale=vi&term={root}"), "/data").await, ["cu"]);
        let (_, feed) = fetch(&app, &format!("/feed.xml?locale=vi&term={root}")).await;
        assert!(!feed.contains("moi"), "{feed}");
        lift(&app, "boss", &restriction).await;
        assert_eq!(etag().await, after);

        // Chỉ còn bài bị ẩn trong cây: 404, như cây rỗng.
        restrict(&app, "boss", &new).await;
        let (_, list) = fetch_json(&app, "/entries?locale=vi").await;
        let old = list["data"][0]["id"].as_str().unwrap().to_owned();
        let (status, _) =
            call(&app, "POST", &format!("/entries/{old}/unpublish"), "boss", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page(&app, "goc", "").await, None);
        assert_eq!(page(&app, "con", "").await, None);
    })
    .await
    .unwrap();
}

/// Website chỉ thấy bài của nút mình và nút trên trong cây; chuyên mục chỉ có bài của website khác (hay chỉ bản nháp, chỉ
/// bài bị ẩn) là 404; và trang 200 đúng với những chuyên mục con menu hiện.
#[tokio::test]
async fn website_va_menu_khop_nhau() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        sites(&app, &tree).await;
        let root = category(&app, None, Some(tree.root), "goc").await;
        let shared = category(&app, Some(&root), Some(tree.root), "chung").await;
        let deep = category(&app, Some(&shared), Some(tree.root), "chung-sau").await;
        let of_a = category(&app, Some(&shared), Some(tree.a), "rieng-a").await;
        let of_b = category(&app, Some(&root), Some(tree.b), "rieng-b").await;
        let only_b = category(&app, Some(&root), Some(tree.root), "chi-b").await;
        let drafts = category(&app, Some(&root), Some(tree.root), "chi-nhap").await;
        let hidden = category(&app, Some(&root), Some(tree.root), "chi-an").await;
        post(&app, Some(tree.root), "bai-goc", &[&deep]).await;
        post(&app, Some(tree.a), "bai-a", &[&of_a]).await;
        post(&app, Some(tree.b), "bai-b", &[&of_b]).await;
        post(&app, Some(tree.b), "bai-b-chung", &[&only_b]).await;
        let draft = id(&entry(&app, "boss", Some(tree.root), "post", "nhap", "nhap").await);
        attach(&app, &draft, &[&drafts]).await;
        let gone = post(&app, Some(tree.root), "bi-an", &[&hidden]).await;
        restrict(&app, "boss", &gone).await;

        let list = |names: &[&str]| Some(names.iter().map(|name| (*name).to_owned()).collect());
        assert_eq!(page(&app, "goc", "&site=a").await, list(&["bai-goc", "bai-a"]));
        assert_eq!(page(&app, "goc", "&site=b").await, list(&["bai-goc", "bai-b", "bai-b-chung"]));
        assert_eq!(
            page(&app, "goc", "").await,
            list(&["bai-goc", "bai-a", "bai-b", "bai-b-chung"])
        );
        assert_eq!(page(&app, "rieng-b", "&site=a").await, None, "chuyên mục của website khác");
        assert_eq!(page(&app, "chi-b", "&site=a").await, None, "chỉ có bài của website khác");
        for site in ["&site=a", "&site=b"] {
            let (_, body) = fetch(&app, &format!("/terms/category/goc?locale=vi{site}")).await;
            let other = if site == "&site=a" { ["bai-b", "rieng-b"] } else { ["bai-a", "rieng-a"] };
            for secret in other {
                assert!(!body.contains(secret), "{site}: {body}");
            }
        }
        // Lọc bằng id chuyên mục của website khác cũng chỉ ra bài website này thấy (không có bài nào).
        let (_, listed) = fetch_json(&app, &format!("/entries?locale=vi&site=a&term={of_b}")).await;
        assert_eq!(listed["data"], json!([]));
        let (_, listed) = fetch_json(&app, &format!("/entries?locale=vi&site=a&term={root}")).await;
        assert_eq!(slugs(&listed["data"]), ["bai-a", "bai-goc"]);

        // Khớp menu: chuyên mục con `Content` trả (đúng thứ `auto_children` hiện) ⇔ trang của nó 200.
        let content = app.api::<dyn Content>().unwrap();
        let tenant = app.default_tenant();
        let children = [
            (&root, ["chung", "rieng-b", "chi-b", "chi-nhap", "chi-an"].as_slice()),
            (&shared, ["chung-sau", "rieng-a"].as_slice()),
        ];
        let website = |org: OrgId| vec![org.as_uuid(), tree.root.as_uuid()];
        for (site, units) in
            [("&site=a", Some(website(tree.a))), ("&site=b", Some(website(tree.b))), ("", None)]
        {
            for (parent, slugs) in children {
                let parent = Uuid::parse_str(parent).unwrap();
                let menu: Vec<String> = content
                    .children_of_categories_in(&tenant, &[parent], "vi", 50, units.as_deref())
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|term| term.slug)
                    .collect();
                for slug in slugs {
                    let shown = page(&app, slug, site).await.is_some();
                    assert_eq!(
                        shown,
                        menu.iter().any(|one| one == slug),
                        "{site} {slug}: {menu:?}"
                    );
                }
            }
        }
    })
    .await
    .unwrap();
}

/// Hai khách có cây cùng slug: mỗi bên chỉ thấy bài của mình, kể cả hỏi bằng đúng id chuyên mục của khách kia.
#[tokio::test]
async fn khach_khac_khong_thay_cay() {
    TestDatabase::run(async |test| {
        let tenants = ["shared", "neighbour", "own"];
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("neighbour")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", 1, &PUBLISHER)
            .user_in("neighbour", "token-neighbour", 1, &PUBLISHER)
            .user_in("own", "token-own", 1, &PUBLISHER)
            .setting("APP_CONTENT_SITE_URL", "https://example.com")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mut roots = Vec::new();
        for tenant in tenants {
            let owner = format!("token-{tenant}");
            let send = async |method: &str, uri: &str, body: Value| {
                let method = Method::from_name(method).unwrap();
                let request = app.request(method, &format!("/api/v1/content{uri}"));
                let answer = request.token(&owner).header("if-match", "*").json(body);
                let answer = answer.send().await.unwrap();
                assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
                answer.json()["data"]["id"].as_str().unwrap_or_default().to_owned()
            };
            let term = |slug: &str, parent: Option<&str>| {
                json!({"kind": "category", "parent_id": parent,
                    "translations": [{"locale": "vi", "name": slug, "slug": slug}]})
            };
            let root = send("POST", "/terms", term("goc", None)).await;
            let child = send("POST", "/terms", term("con", Some(&root))).await;
            let title = format!("LEAK-{tenant}");
            let new = json!({"kind": "post", "locale": "vi", "title": title, "slug": "bai"});
            let entry = send("POST", "/entries", new).await;
            let terms = json!({"term_ids": [child]});
            send("PUT", &format!("/entries/{entry}/terms"), terms).await;
            send("POST", &format!("/entries/{entry}/publish"), json!({})).await;
            roots.push(root);
        }
        for tenant in tenants {
            for (owner, root) in tenants.iter().zip(&roots) {
                for uri in [
                    "/terms/category/goc?locale=vi".to_owned(),
                    format!("/entries?locale=vi&term={root}"),
                    format!("/feed.xml?locale=vi&term={root}"),
                ] {
                    let request = app.get(&format!("/api/v1/content/public{uri}"));
                    let answer = request.header("autoxide-tenant", tenant).send().await.unwrap();
                    let body = answer.text();
                    for other in tenants {
                        let visible =
                            other == tenant && (uri.starts_with("/terms") || *owner == tenant);
                        let marker = format!("LEAK-{other}");
                        assert_eq!(body.contains(&marker), visible, "{tenant} {uri}: {body}");
                    }
                }
            }
        }
    })
    .await
    .unwrap();
}

/// Số truy vấn không tăng theo số chuyên mục, bằng nhau giữa slug không có và chuyên mục chỉ có bản nháp; câu danh sách
/// của cây con dựng tập bài một lần (SQLite: không dò từng chuyên mục cho từng bài) và vẫn đi theo index, không sắp lại.
#[tokio::test]
async fn so_truy_van_va_ke_hoach_cua_cay_con() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        let small = category(&app, None, None, "nho").await;
        post(&app, None, "bai-nho", &[&small]).await;
        let big = category(&app, None, None, "lon").await;
        for n in 0..12 {
            let child = category(&app, Some(&big), None, &format!("con-{n}")).await;
            let leaf = category(&app, Some(&child), None, &format!("chau-{n}")).await;
            post(&app, None, &format!("bai-{n}"), &[&leaf]).await;
        }
        let drafts = category(&app, None, None, "chi-nhap").await;
        let draft = id(&entry(&app, "boss", None, "post", "nhap", "nhap").await);
        attach(&app, &draft, &[&drafts]).await;
        let measure = async |slug: &str| {
            let uri = format!("/api/v1/content/public/terms/category/{slug}?locale=vi");
            app.get(&uri).send().await.unwrap();
            let (_, statements) = app.statements(app.get(&uri).send()).await;
            statements
        };
        assert_eq!(measure("nho").await.len(), measure("lon").await.len());
        assert_eq!(measure("khong-co").await.len(), measure("chi-nhap").await.len());

        if test.backend() == DatabaseBackend::Sqlite {
            let statements = measure("lon").await;
            let list = statements
                .iter()
                .find(|sql| sql.starts_with("SELECT \"content_published\""))
                .unwrap_or_else(|| panic!("không thấy câu danh sách: {statements:#?}"));
            let database = autoxide_testkit::all_tenants(app.database());
            let plan: Vec<String> = database
                .read()
                .sql(&format!("EXPLAIN QUERY PLAN {list}"))
                .all::<(i64, i64, i64, String)>()
                .await
                .unwrap()
                .into_iter()
                .map(|(_, _, _, detail)| detail)
                .collect();
            let plan = plan.join("\n");
            assert!(plan.contains("LIST SUBQUERY") && plan.contains("list_idx"), "{list}\n{plan}");
            assert!(!plan.contains("TEMP B-TREE"), "{list}\n{plan}");
        }
    })
    .await
    .unwrap();
}
