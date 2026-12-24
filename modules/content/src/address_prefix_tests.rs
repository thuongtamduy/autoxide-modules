//! Quy ước địa chỉ công khai: tiền tố của bài viết, chuyên mục, thẻ theo từng website; tra địa chỉ chuyên mục / thẻ; đổi slug
//! chuyên mục và đổi tiền tố thì địa chỉ cũ chuyển hướng; tiền tố trùng thì báo lỗi. Chạy trên SQLite và PostgreSQL.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_public_tests::{fetch, fetch_json, set};
use crate::org_tests::{Tree, app, call, entry, id, made, publish};
use crate::redirects::{AUTO, CATEGORIES, GONE, Redirect};
use crate::support_tests::{deliver, stored};

/// Chuyên mục / thẻ `kind` của `who`, slug `slug` ở tiếng Việt và `<slug>-en` ở tiếng Anh.
async fn term(app: &TestApp, who: &str, org: OrgId, kind: &str, slug: &str) -> String {
    let body = json!({"kind": kind, "org_id": org.as_uuid(), "translations": [
        {"locale": "vi", "name": slug, "slug": slug},
        {"locale": "en", "name": slug, "slug": format!("{slug}-en")},
    ]});
    id(&made(app, "/terms", who, body).await)
}

/// Bài đang đăng của `who` ở nút `org`, mang các chuyên mục / thẻ `terms`.
async fn post(app: &TestApp, who: &str, org: OrgId, slug: &str, terms: &[&str]) -> String {
    let post = id(&entry(app, who, Some(org), "post", slug, slug).await);
    let body = json!({"term_ids": terms});
    let (status, answer) =
        call(app, "PUT", &format!("/entries/{post}/terms"), who, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    publish(app, who, &post).await;
    post
}

/// Kết quả tra `path` gọn thành chữ: `entry:<slug>`, `term:<slug>`, `<mã> <href>`, hay mã lỗi.
async fn at(app: &TestApp, query: &str, path: &str) -> String {
    let (_, answer) = fetch_json(app, &format!("/resolve?path={path}{query}")).await;
    let data = &answer["data"];
    match data["result"].as_str() {
        Some("redirect") => {
            let to = &data["redirect"];
            format!("{} {}", to["status"], to["href"].as_str().unwrap())
        }
        Some(kind) => format!("{kind}:{}", data[kind]["slug"].as_str().unwrap()),
        None => answer["code"].as_str().unwrap().to_owned(),
    }
}

async fn rename(app: &TestApp, who: &str, term: &str, locale: &str, slug: &str) -> StatusCode {
    let text = json!({"translations": [{"locale": locale, "name": slug, "slug": slug}]});
    call(app, "PATCH", &format!("/terms/{term}"), who, Some(text)).await.0
}

/// Đặt cài đặt rồi giao event của core, như máy chủ chạy thật.
async fn change(app: &TestApp, name: &str, value: &str) {
    set(app, name, value).await;
    deliver(app).await;
}

async fn two_sites(app: &TestApp, tree: &Tree, a: Value) {
    let mut own = json!({"org_id": tree.a.as_uuid(), "url": "https://a.example.com"});
    own.as_object_mut().unwrap().extend(a.as_object().unwrap().clone());
    let sites = json!({"a": own, "b": {"org_id": tree.b.as_uuid()}});
    change(app, "content.sites", &sites.to_string()).await;
}

/// Mọi response công khai trả cùng một địa chỉ cho cùng một thứ, và `resolve` nhận đúng địa chỉ đó.
#[tokio::test]
async fn dia_chi_nhat_quan_o_moi_cho() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        set(&app, "content.site_url", "https://example.com").await;
        let news = term(&app, "boss", tree.root, "category", "tin").await;
        let tag = term(&app, "boss", tree.root, "tag", "nong").await;
        term(&app, "boss", tree.root, "category", "sap-ra").await;
        let bai = post(&app, "boss", tree.root, "bai", &[&news, &tag]).await;
        let page = id(&entry(&app, "boss", None, "page", "Giới thiệu", "gioi-thieu").await);
        publish(&app, "boss", &page).await;
        let english = json!({"locale": "en", "title": "Post", "slug": "post"});
        let english =
            id(&made(&app, &format!("/entries/{bai}/translations"), "boss", english).await);
        let body = Some(json!({"term_ids": [news]}));
        call(&app, "PUT", &format!("/entries/{english}/terms"), "boss", body).await;
        publish(&app, "boss", &english).await;

        // Địa chỉ người đọc gõ (không nêu ngôn ngữ): ngôn ngữ ở tiền tố.
        for (path, found) in [
            ("/bai-viet/bai", "entry:bai"),
            ("/gioi-thieu", "entry:gioi-thieu"),
            ("/chuyen-muc/tin", "term:tin"),
            ("/the/nong", "term:nong"),
            ("/en/bai-viet/post", "entry:post"),
            ("/en/chuyen-muc/tin-en", "term:tin-en"),
            // Chưa có bài: không lộ, như slug không có; đúng tiền tố thôi cũng không là gì.
            ("/chuyen-muc/sap-ra", "content.public_not_found"),
            ("/chuyen-muc", "content.public_not_found"),
            ("/chuyen-muc/tin/bai", "content.public_not_found"),
            ("/the/tin", "content.public_not_found"),
            ("/chuyen-muc/tin-en", "content.public_not_found"),
            ("/en/the/nong-en", "content.public_not_found"),
        ] {
            assert_eq!(at(&app, "", path).await, found, "{path}");
        }
        // Nêu ngôn ngữ thì địa chỉ không mang tiền tố ngôn ngữ.
        assert_eq!(at(&app, "&locale=en", "/chuyen-muc/tin-en").await, "term:tin-en");
        assert_eq!(
            at(&app, "&locale=en", "/en/chuyen-muc/tin-en").await,
            "content.public_not_found"
        );

        let (_, found) = fetch_json(&app, "/resolve?path=/en/bai-viet/post").await;
        let shown = &found["data"]["entry"];
        assert_eq!(
            (&shown["path"], &shown["href"]),
            (&json!("/bai-viet/post"), &json!("/en/bai-viet/post"))
        );
        assert_eq!(shown["categories"][0]["href"], "/en/chuyen-muc/tin-en");
        assert_eq!(shown["translations"][0]["href"], "/bai-viet/bai");
        let (_, list) = fetch_json(&app, "/entries?locale=en").await;
        assert_eq!(list["data"][0]["href"], "/en/bai-viet/post", "{list}");
        let (_, page) = fetch_json(&app, "/terms/category/tin-en?locale=en").await;
        assert_eq!(page["data"]["term"]["href"], "/en/chuyen-muc/tin-en");
        assert_eq!(page["data"]["term"]["path"], "/chuyen-muc/tin-en");
        let (_, sitemap) = fetch(&app, "/sitemap.xml").await;
        for url in ["/bai-viet/bai", "/en/bai-viet/post", "/gioi-thieu"] {
            assert!(sitemap.contains(&format!("<loc>https://example.com{url}</loc>")), "{sitemap}");
        }
        assert!(sitemap.contains("hreflang=\"en\" href=\"https://example.com/en/bai-viet/post\""));
        let (_, feed) = fetch(&app, "/feed.xml?locale=en").await;
        assert!(feed.contains("https://example.com/en/bai-viet/post"), "{feed}");

        // Số câu truy vấn không nói ra chuyên mục có thật mà chưa có bài.
        let count = async |path: &str| {
            let uri = format!("/api/v1/content/public/resolve?path={path}");
            let (answer, statements) = app.statements(app.get(&uri).send()).await;
            assert_eq!(answer.unwrap().status_code(), StatusCode::NOT_FOUND, "{path}");
            statements.len()
        };
        assert_eq!(count("/chuyen-muc/sap-ra").await, count("/chuyen-muc/khong-co").await);
    })
    .await
    .unwrap();
}

/// Đổi slug chuyên mục: địa chỉ cũ dẫn thẳng tới địa chỉ hiện tại qua mọi lần đổi, từng ngôn ngữ riêng; quay về slug cũ thì
/// hết chuyển hướng ở đó; xoá thì 410. Chuyên mục chưa có bài không lộ qua địa chỉ cũ.
#[tokio::test]
async fn doi_slug_chuyen_muc_thi_dia_chi_cu_chuyen_huong() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let news = term(&app, "boss", tree.root, "category", "tin").await;
        let bai = post(&app, "boss", tree.root, "bai", &[&news]).await;
        let canonical = async || {
            let (_, page) = fetch_json(&app, "/resolve?path=/chuyen-muc/tin-3").await;
            page["data"]["term"]["seo"]["canonical_url"].clone()
        };
        let own = Some(json!({"canonical_url": "/chuyen-muc/tin"}));
        let (status, answer) =
            call(&app, "PUT", &format!("/terms/{news}/seo/vi"), "boss", own).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        for slug in ["tin-2", "tin-3"] {
            assert_eq!(rename(&app, "boss", &news, "vi", slug).await, StatusCode::OK);
        }
        assert_eq!(canonical().await, "/chuyen-muc/tin-3", "canonical trỏ chính trang đi theo");
        assert_eq!(at(&app, "", "/chuyen-muc/tin").await, "301 /chuyen-muc/tin-3");
        assert_eq!(at(&app, "", "/chuyen-muc/tin-2").await, "301 /chuyen-muc/tin-3");
        assert_eq!(at(&app, "", "/chuyen-muc/tin-3").await, "term:tin-3");
        let (_, rows) = call(&app, "GET", "/redirects", "boss", None).await;
        for row in rows["data"].as_array().unwrap() {
            assert_eq!((&row["scope"], &row["source"]), (&json!("category"), &json!("auto")));
            assert_eq!((&row["term_id"], &row["to_url"]), (&json!(news), &json!("/tin-3")));
        }
        // Ngôn ngữ khác không đổi gì.
        assert_eq!(rows["data"].as_array().unwrap().len(), 2, "{rows}");

        // Về slug đầu: địa chỉ đó lại là chuyên mục, hai địa chỉ kia dẫn về nó.
        assert_eq!(rename(&app, "boss", &news, "vi", "tin").await, StatusCode::OK);
        assert_eq!(at(&app, "", "/chuyen-muc/tin").await, "term:tin");
        assert_eq!(at(&app, "", "/chuyen-muc/tin-3").await, "301 /chuyen-muc/tin");

        // Hết bài thì chuyên mục không hiện, địa chỉ cũ cũng không dẫn tới nó.
        call(&app, "POST", &format!("/entries/{bai}/unpublish"), "boss", None).await;
        assert_eq!(at(&app, "", "/chuyen-muc/tin-3").await, "content.public_not_found");
        publish(&app, "boss", &bai).await;

        // Chuyên mục khác lấy lại slug cũ: chưa có bài thì địa chỉ cũ vẫn dẫn tới chuyên mục cũ, có bài thì nó thắng.
        let other = term(&app, "boss", tree.root, "category", "tin-3").await;
        assert_eq!(at(&app, "", "/chuyen-muc/tin-3").await, "301 /chuyen-muc/tin");
        post(&app, "boss", tree.root, "bai-khac", &[&other]).await;
        assert_eq!(at(&app, "", "/chuyen-muc/tin-3").await, "term:tin-3");

        // Xoá chuyên mục đang hiện: 410 ở mọi địa chỉ của nó.
        let uri = format!("/terms/{news}");
        assert_eq!(call(&app, "DELETE", &uri, "boss", None).await.0, StatusCode::NO_CONTENT);
        for path in ["/chuyen-muc/tin", "/chuyen-muc/tin-2"] {
            assert_eq!(at(&app, "", path).await, "content.public_gone", "{path}");
        }

        // Chuyên mục chưa từng hiện: đổi slug rồi xoá không để lại gì nói rằng nó có.
        let secret = term(&app, "boss", tree.root, "category", "bi-mat").await;
        assert_eq!(rename(&app, "boss", &secret, "vi", "bi-mat-2").await, StatusCode::OK);
        assert_eq!(at(&app, "", "/chuyen-muc/bi-mat").await, "content.public_not_found");
        call(&app, "DELETE", &format!("/terms/{secret}"), "boss", None).await;
        for path in ["/chuyen-muc/bi-mat", "/chuyen-muc/bi-mat-2"] {
            assert_eq!(at(&app, "", path).await, "content.public_not_found", "{path}");
        }
    })
    .await
    .unwrap();
}

/// Bỏ một ngôn ngữ của chuyên mục đang hiện: 410 ở ngôn ngữ đó, ngôn ngữ kia nguyên. Chuyển hướng của chuyên mục ở website khác
/// không thấy được.
#[tokio::test]
async fn bo_ngon_ngu_va_cach_ly_website() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({})).await;
        let news = term(&app, "north", tree.a, "category", "tin").await;
        let bai = post(&app, "north", tree.a, "bai", &[&news]).await;
        let english = json!({"locale": "en", "title": "Post", "slug": "post"});
        let english =
            id(&made(&app, &format!("/entries/{bai}/translations"), "north", english).await);
        let body = Some(json!({"term_ids": [news]}));
        call(&app, "PUT", &format!("/entries/{english}/terms"), "north", body).await;
        publish(&app, "north", &english).await;
        assert_eq!(at(&app, "&site=a", "/en/chuyen-muc/tin-en").await, "term:tin-en");
        let drop = Some(json!({"remove_locales": ["en"]}));
        let (status, answer) = call(&app, "PATCH", &format!("/terms/{news}"), "north", drop).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(at(&app, "&site=a", "/en/chuyen-muc/tin-en").await, "content.public_gone");
        assert_eq!(at(&app, "&site=a", "/chuyen-muc/tin").await, "term:tin");

        assert_eq!(rename(&app, "north", &news, "vi", "tin-moi").await, StatusCode::OK);
        assert_eq!(at(&app, "&site=a", "/chuyen-muc/tin").await, "301 /chuyen-muc/tin-moi");
        assert_eq!(at(&app, "&site=b", "/chuyen-muc/tin").await, "content.public_not_found");
        // Nhánh B không đổi được chuyên mục của nhánh A.
        assert_eq!(rename(&app, "south", &news, "vi", "x").await, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Mỗi website một bộ tiền tố: cùng một bài có địa chỉ khác nhau ở hai website, mỗi website chỉ nhận địa chỉ của mình.
#[tokio::test]
async fn moi_website_mot_bo_tien_to() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        set(&app, "content.site_url", "https://example.com").await;
        set(&app, "content.category_prefix", "/danh-muc").await;
        two_sites(&app, &tree, json!({"post_prefix": "/", "tag_prefix": "/tu-khoa"})).await;
        let news = term(&app, "boss", tree.root, "category", "tin").await;
        let tag = term(&app, "boss", tree.root, "tag", "nong").await;
        post(&app, "boss", tree.root, "bai", &[&news, &tag]).await;

        for (site, path, found) in [
            ("", "/bai-viet/bai", "entry:bai"),
            ("&site=b", "/bai-viet/bai", "entry:bai"),
            ("&site=a", "/bai", "entry:bai"),
            ("", "/bai", "content.public_not_found"),
            // Website không đặt thì theo khách.
            ("&site=a", "/danh-muc/tin", "term:tin"),
            ("&site=a", "/tu-khoa/nong", "term:nong"),
            ("&site=b", "/the/nong", "term:nong"),
            ("&site=b", "/tu-khoa/nong", "content.public_not_found"),
            ("&site=b", "/chuyen-muc/tin", "content.public_not_found"),
            // Tiền tố chung của khách: website A chưa từng dùng, nhưng link chép từ website chung vẫn tới nơi.
            ("&site=a", "/bai-viet/bai", "301 /bai"),
        ] {
            assert_eq!(at(&app, site, path).await, found, "{site} {path}");
        }
        let (_, list) = fetch_json(&app, "/entries?locale=vi&site=a").await;
        assert_eq!(list["data"][0]["href"], "/bai");
        assert_eq!(list["data"][0]["tags"][0]["href"], "/tu-khoa/nong");
        let (_, sitemap) = fetch(&app, "/sitemap.xml?site=a").await;
        assert!(sitemap.contains("<loc>https://a.example.com/bai</loc>"), "{sitemap}");
        let (_, feed) = fetch(&app, "/feed.xml?locale=vi&site=b").await;
        assert!(feed.contains("https://example.com/bai-viet/bai"), "{feed}");

        // Có website đặt bài viết ở gốc: slug của bài không được trùng mã ngôn ngữ hay tiền tố nào.
        for slug in ["en", "danh-muc"] {
            let body = json!({"kind": "post", "locale": "vi", "title": slug, "slug": slug});
            let (status, answer) = call(&app, "POST", "/entries", "boss", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{slug}: {answer}");
        }
        // Vòng xét ở mọi website: `/bai-viet/bai` và `/bai` là cùng một bài ở hai website.
        let loops = json!({"from_path": "/tat", "to_url": "/tat"});
        let (_, refused) = call(&app, "POST", "/redirects", "boss", Some(loops)).await;
        assert_eq!(refused["code"], "content.redirect_loop");
    })
    .await
    .unwrap();
}

/// Đổi tiền tố: mọi địa chỉ cũ tự dẫn tới địa chỉ mới, kể cả địa chỉ cũ của bài đã đổi slug, qua nhiều lần đổi; địa chỉ đã gỡ
/// vẫn 410, bài bị ẩn vẫn 451, thứ không có vẫn 404.
#[tokio::test]
async fn doi_tien_to_thi_dia_chi_cu_chuyen_huong() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let news = term(&app, "boss", tree.root, "category", "tin-cu").await;
        let bai = post(&app, "boss", tree.root, "bai-cu", &[&news]).await;
        assert_eq!(rename(&app, "boss", &news, "vi", "tin").await, StatusCode::OK);
        let slug = Some(json!({"slug": "bai"}));
        call(&app, "PATCH", &format!("/entries/{bai}"), "boss", slug).await;
        publish(&app, "boss", &bai).await;
        let gone = post(&app, "boss", tree.root, "da-go", &[]).await;
        call(&app, "POST", &format!("/entries/{gone}/unpublish"), "boss", None).await;
        let hidden = post(&app, "boss", tree.root, "bi-an", &[]).await;
        let why = crate::restrictions_public_tests::complaint();
        made(&app, &format!("/entries/{hidden}/restrictions"), "boss", why).await;

        // Hai lần đổi liền, giữa hai lần không đăng gì.
        for (post, category) in [("/blog", "/muc"), ("/tin-tuc", "/danh-muc")] {
            change(&app, "content.post_prefix", post).await;
            change(&app, "content.category_prefix", category).await;
        }
        assert_eq!(at(&app, "", "/tin-tuc/bai").await, "entry:bai");
        for old in ["/bai-viet", "/blog"] {
            assert_eq!(at(&app, "", &format!("{old}/bai")).await, "301 /tin-tuc/bai", "{old}");
            assert_eq!(at(&app, "", &format!("{old}/bai-cu")).await, "301 /tin-tuc/bai", "{old}");
            assert_eq!(at(&app, "", &format!("{old}/da-go")).await, "content.public_gone");
            assert_eq!(at(&app, "", &format!("{old}/bi-an")).await, "content.public_restricted");
            let none = at(&app, "", &format!("{old}/khong-co")).await;
            assert_eq!(none, "content.public_not_found");
        }
        for old in ["/chuyen-muc", "/muc"] {
            for slug in ["tin", "tin-cu"] {
                let found = at(&app, "", &format!("{old}/{slug}")).await;
                assert_eq!(found, "301 /danh-muc/tin", "{old}/{slug}");
            }
        }
        // Chuyển hướng tay đặt ở địa chỉ cũ thắng; địa chỉ cũ của bài đang bị ẩn thì không đặt được.
        let by_hand = json!({"from_path": "/blog/bai", "to_url": "/khac"});
        made(&app, "/redirects", "boss", by_hand).await;
        assert_eq!(at(&app, "", "/blog/bai").await, "301 /khac");
        let cover = json!({"from_path": "/blog/bi-an", "to_url": "/khac"});
        let (_, refused) = call(&app, "POST", "/redirects", "boss", Some(cover)).await;
        assert_eq!(refused["code"], "content.entry_restricted");

        // Về lại tiền tố đầu: các tiền tố sau thành cũ.
        change(&app, "content.post_prefix", "/bai-viet").await;
        assert_eq!(at(&app, "", "/bai-viet/bai").await, "entry:bai");
        assert_eq!(at(&app, "", "/tin-tuc/bai").await, "301 /bai-viet/bai");

        // Một câu cho mọi tiền tố cũ, và chỉ khi địa chỉ không khớp gì.
        let uri = "/api/v1/content/public/resolve?path=/bai-viet/bai";
        let (_, statements) = app.statements(app.get(uri).send()).await;
        assert!(!statements.iter().any(|sql| sql.contains("content_prefix")), "{statements:#?}");
    })
    .await
    .unwrap();
}

/// Tiền tố riêng của một website đổi thì chỉ website đó (và website dưới nó) chuyển hướng địa chỉ cũ.
#[tokio::test]
async fn doi_tien_to_cua_mot_website() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({"post_prefix": "/goc-bep"})).await;
        post(&app, "boss", tree.root, "bai", &[]).await;
        two_sites(&app, &tree, json!({"post_prefix": "/am-thuc"})).await;
        assert_eq!(at(&app, "&site=a", "/goc-bep/bai").await, "301 /am-thuc/bai");
        assert_eq!(at(&app, "&site=b", "/goc-bep/bai").await, "content.public_not_found");
        assert_eq!(at(&app, "", "/goc-bep/bai").await, "content.public_not_found");
        // Thôi đặt riêng: về tiền tố của khách.
        two_sites(&app, &tree, json!({})).await;
        for old in ["/goc-bep/bai", "/am-thuc/bai"] {
            assert_eq!(at(&app, "&site=a", old).await, "301 /bai-viet/bai", "{old}");
        }
    })
    .await
    .unwrap();
}

/// Trang không chiếm được địa chỉ của tiền tố: lúc tạo, đổi slug, chuyển trang (cả trang con), dịch; slug tự sinh thì tránh.
#[tokio::test]
async fn trang_khong_chiem_tien_to() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({"post_prefix": "/tin/bai"})).await;
        let refused = |answer: (StatusCode, Value)| {
            assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.1);
            assert_eq!(answer.1["code"], "content.path_is_prefix", "{}", answer.1);
        };
        let page = |slug: &str, parent: Option<&str>| {
            json!({"kind": "page", "locale": "vi", "title": slug, "slug": slug, "parent_id": parent})
        };
        for slug in ["bai-viet", "chuyen-muc", "the"] {
            refused(call(&app, "POST", "/entries", "boss", Some(page(slug, None))).await);
        }
        let auto = json!({"kind": "page", "locale": "vi", "title": "Bài viết"});
        assert_eq!(made(&app, "/entries", "boss", auto).await["slug"], "bai-viet-2");

        // Tiền tố nhiều đoạn: trang `/tin` được, trang `/tin/bai` thì không.
        let news = id(&made(&app, "/entries", "boss", page("tin", None)).await);
        refused(call(&app, "POST", "/entries", "boss", Some(page("bai", Some(&news)))).await);
        let other = id(&made(&app, "/entries", "boss", page("khac", None)).await);
        let child = id(&made(&app, "/entries", "boss", page("bai", Some(&other))).await);
        let under = Some(json!({"parent_id": news}));
        refused(call(&app, "POST", &format!("/entries/{child}/move"), "boss", under).await);
        // Đổi slug trang cha kéo trang con vào tiền tố.
        call(&app, "PATCH", &format!("/entries/{news}"), "boss", Some(json!({"slug": "tin-2"}))).await;
        let slug = Some(json!({"slug": "tin"}));
        refused(call(&app, "PATCH", &format!("/entries/{other}"), "boss", slug).await);
        let (_, same) = call(&app, "GET", &format!("/entries/{child}"), "boss", None).await;
        assert_eq!(same["data"]["path"], "/khac/bai", "bị từ chối thì không đổi gì");
    })
    .await
    .unwrap();
}

/// Người đọc nhánh A không dò được trang (nháp) của nhánh B bằng cách thử tiền tố; người của B và của cả khách thì được báo.
#[tokio::test]
async fn thu_tien_to_khong_lo_trang_cua_nhanh_khac() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({})).await;
        entry(&app, "south", None, "page", "Bí mật", "bi-mat").await;
        for (who, site, status) in
            [("north", Some("a"), 200), ("south", Some("b"), 409), ("boss", None, 409)]
        {
            let body = json!({"site": site, "post_prefix": "/bi-mat"});
            let (found, answer) = call(&app, "POST", "/addresses/check", who, Some(body)).await;
            assert_eq!(found.as_u16(), status, "{who}: {answer}");
        }
        change(&app, "content.post_prefix", "/bi-mat").await;
        for (who, told) in [("north", false), ("south", true), ("boss", true)] {
            let (_, all) = call(&app, "GET", "/addresses", who, None).await;
            assert_eq!(all.to_string().contains("content.prefix_is_page"), told, "{who}: {all}");
        }
    })
    .await
    .unwrap();
}

/// Tiền tố trùng: thử trước hay lưu thẳng đều có lỗi rõ; bộ sai có từ trước thì không dùng, và `GET /addresses` nói vì sao.
#[tokio::test]
async fn tien_to_trung_bao_loi_ro() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({})).await;
        let page = id(&entry(&app, "boss", None, "page", "Tin", "tin").await);
        let check =
            async |body: Value| call(&app, "POST", "/addresses/check", "boss", Some(body)).await;
        for (body, status, code) in [
            (json!({"post_prefix": "/the"}), 422, "content.prefix_duplicate"),
            (json!({"site": "a", "tag_prefix": "/chuyen-muc"}), 422, "content.prefix_duplicate"),
            (json!({"tag_prefix": "/en/the"}), 422, "content.prefix_is_locale"),
            (json!({"post_prefix": "/tin"}), 409, "content.prefix_is_page"),
            (json!({"category_prefix": "/"}), 422, "validation_failed"),
            (json!({"site": "khong-co"}), 404, "content.site_not_found"),
        ] {
            let (found, answer) = check(body.clone()).await;
            assert_eq!(
                (found.as_u16(), &answer["code"]),
                (status, &json!(code)),
                "{body}: {answer}"
            );
        }
        let (status, fine) = check(json!({"site": "a", "post_prefix": "/am-thuc"})).await;
        assert_eq!(status, StatusCode::OK, "{fine}");
        let fine = &fine["data"];
        assert_eq!(
            (&fine["post_prefix"], &fine["tag_prefix"]),
            (&json!("/am-thuc"), &json!("/the"))
        );
        let former = json!({"field": "post_prefix", "prefix": "/bai-viet"});
        assert!(fine["former_prefixes"].as_array().unwrap().contains(&former), "{fine}");

        // Lưu thẳng cũng bị từ chối, đúng lỗi đó; không có gì được lưu.
        for (name, value, status, code) in [
            ("content.post_prefix", "/the", 422, "content.prefix_duplicate"),
            ("content.tag_prefix", "/en/the", 422, "content.prefix_is_locale"),
        ] {
            let uri = format!("/api/v1/kernel/settings/{name}");
            let put = app.put(&uri).token("boss").json(json!({"value": value}));
            let answer = put.send().await.unwrap();
            assert_eq!(answer.status_code().as_u16(), status, "{name}: {}", answer.text());
            assert_eq!(answer.json()["code"], code);
        }

        // Hai cài đặt trùng nhau có từ trước: không dùng, và nói vì sao.
        stored(&app, "boss", "content.tag_prefix", "/bai-viet").await;
        let (_, all) = call(&app, "GET", "/addresses", "boss", None).await;
        let own = &all["data"]["websites"][0];
        assert_eq!((&own["site"], &own["tag_prefix"]), (&Value::Null, &json!("/the")), "{all}");
        assert_eq!(own["problems"][0]["code"], "content.prefix_duplicate", "{all}");
        // Sửa cài đặt kia cho hết trùng thì cả hai có hiệu lực; trùng trang thì báo mà vẫn dùng.
        change(&app, "content.post_prefix", "/tin").await;
        let (_, all) = call(&app, "GET", "/addresses", "boss", None).await;
        let own = &all["data"]["websites"][0];
        assert_eq!(
            (&own["post_prefix"], &own["tag_prefix"]),
            (&json!("/tin"), &json!("/bai-viet"))
        );
        assert_eq!(own["problems"][0]["code"], "content.prefix_is_page");
        assert!(own["problems"][0]["message"].as_str().unwrap().contains(&page), "{all}");

        // Trong một website: core từ chối ngay lúc lưu.
        let twice =
            json!({"a": {"org_id": tree.a.as_uuid(), "post_prefix": "/x", "tag_prefix": "/x"}});
        let uri = "/api/v1/kernel/settings/content.sites";
        let body = json!({"value": twice.to_string()});
        let answer = app.put(uri).token("boss").json(body).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.text());

        // Người của nhánh A chỉ thấy website của nhánh mình.
        let (_, north) = call(&app, "GET", "/addresses", "north", None).await;
        let sites: Vec<&Value> =
            north["data"]["websites"].as_array().unwrap().iter().map(|one| &one["site"]).collect();
        assert_eq!(sites, [&json!("a")]);
        let (status, _) =
            call(&app, "POST", "/addresses/check", "north", Some(json!({"site": "b"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Tool MCP: cùng service, cùng lỗi.
        let client = app.mcp("boss").await.unwrap();
        let seen = client.call_tool(tool("content.get_addresses", json!({}))).await.unwrap();
        let seen = seen.structured_content.clone().unwrap_or_else(|| panic!("{seen:?}"));
        assert_eq!(seen["data"]["websites"].as_array().unwrap().len(), 3, "{seen}");
        let tried = tool("content.check_addresses", json!({"tag_prefix": "/tin"}));
        let tried = format!("{:?}", client.call_tool(tried).await);
        assert!(tried.contains("content.prefix_duplicate"), "{tried}");
    })
    .await
    .unwrap();
}

/// Nhiều lần đổi slug cùng lúc trên hai chuyên mục trao địa chỉ cho nhau: không treo, mỗi địa chỉ cũ một chuyển hướng, và
/// mọi chuyển hướng tự động trỏ thẳng địa chỉ hiện tại của chủ nó.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn doi_slug_cung_luc_chuyen_huong_van_dung() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let app = Arc::new(app);
        let mut ids = Vec::new();
        for slug in ["a", "b"] {
            let made = term(&app, "boss", tree.root, "category", slug).await;
            post(&app, "boss", tree.root, &format!("bai-{slug}"), &[&made]).await;
            ids.push(made);
        }
        let mut tasks = Vec::new();
        for round in 0..6 {
            let (app, id) = (app.clone(), ids[round % 2].clone());
            let slug = ["c", "a", "b", "d", "c", "b"][round];
            tasks.push(tokio::spawn(async move { rename(&app, "boss", &id, "vi", slug).await }));
        }
        for task in tasks {
            let status = task.await.unwrap();
            assert!([StatusCode::OK, StatusCode::CONFLICT].contains(&status), "{status}");
        }
        let tenant = app.default_tenant();
        let rows = tenant.db().read().find::<Redirect>().all().await.unwrap();
        for id in &ids {
            let (_, now) = call(&app, "GET", &format!("/terms/{id}"), "boss", None).await;
            let texts = now["data"]["translations"].as_array().unwrap();
            let slug = texts.iter().find(|text| text["locale"] == "vi").unwrap()["slug"].clone();
            let slug = slug.as_str().unwrap();
            assert_eq!(at(&app, "", &format!("/chuyen-muc/{slug}")).await, format!("term:{slug}"));
            let own = Some(Uuid::parse_str(id).unwrap());
            for row in rows.iter().filter(|row| row.term_id == own) {
                assert_eq!((row.source.as_str(), row.scope.as_str()), (AUTO, CATEGORIES));
                assert_eq!(row.to_url.as_deref(), Some(format!("/{slug}").as_str()), "{row:?}");
                assert_ne!(row.from_path, format!("/{slug}"), "vòng");
                assert_ne!(row.status_code, GONE);
            }
        }
    })
    .await
    .unwrap();
}

/// Chuyên mục chưa có bài đi qua một địa chỉ cũ của chuyên mục khác (đổi slug vào đó, rồi rời đi) thì người đọc của địa chỉ cũ
/// vẫn tới đúng chuyên mục cũ. Có bài rồi thì địa chỉ là của nó, trừ khi đó là địa chỉ cũ của một website khác.
#[tokio::test]
async fn chuyen_muc_chua_hien_khong_lay_dia_chi_cu_cua_chuyen_muc_khac() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({})).await;
        // Chỉ tiếng Việt: slug tiếng Anh của `term` trùng nhau giữa các chuyên mục cùng slug.
        let named = async |who: &str, org: OrgId, slug: &str| {
            let text = json!([{"locale": "vi", "name": slug, "slug": slug}]);
            let body = json!({"kind": "category", "org_id": org.as_uuid(), "translations": text});
            id(&made(&app, "/terms", who, body).await)
        };
        let news = named("north", tree.a, "tin").await;
        post(&app, "north", tree.a, "bai", &[&news]).await;
        assert_eq!(rename(&app, "north", &news, "vi", "tin-moi").await, StatusCode::OK);
        let old = async || at(&app, "&site=a", "/chuyen-muc/tin").await;
        assert_eq!(old().await, "301 /chuyen-muc/tin-moi");

        // Tạo ở địa chỉ cũ rồi đổi ý; đổi slug vào địa chỉ cũ rồi lại rời đi; rồi xoá.
        let empty = named("north", tree.a, "tin").await;
        for slug in ["khac", "tin", "khac-2"] {
            assert_eq!(rename(&app, "north", &empty, "vi", slug).await, StatusCode::OK, "{slug}");
            assert_eq!(old().await, "301 /chuyen-muc/tin-moi", "{slug}");
        }
        assert_eq!(rename(&app, "north", &empty, "vi", "tin").await, StatusCode::OK);
        // Website khác: có bài đang đăng cũng không lấy được địa chỉ cũ của website này. Đổi slug thì 409, xoá thì để nguyên.
        call(&app, "DELETE", &format!("/terms/{empty}"), "north", None).await;
        assert_eq!(old().await, "301 /chuyen-muc/tin-moi", "xoá");
        let south = named("south", tree.b, "tin").await;
        post(&app, "south", tree.b, "bai-nam", &[&south]).await;
        assert_eq!(at(&app, "&site=b", "/chuyen-muc/tin").await, "term:tin");
        assert_eq!(rename(&app, "south", &south, "vi", "nam").await, StatusCode::CONFLICT);
        assert_eq!(old().await, "301 /chuyen-muc/tin-moi", "website khác đổi slug");
        call(&app, "DELETE", &format!("/terms/{south}"), "south", None).await;
        assert_eq!(old().await, "301 /chuyen-muc/tin-moi", "website khác xoá");

        // Có bài: địa chỉ là của chuyên mục mới, và đi theo nó.
        let live = named("north", tree.a, "tin").await;
        post(&app, "north", tree.a, "bai-hai", &[&live]).await;
        assert_eq!(old().await, "term:tin");
        assert_eq!(rename(&app, "north", &live, "vi", "nong").await, StatusCode::OK);
        assert_eq!(old().await, "301 /chuyen-muc/nong");
    })
    .await
    .unwrap();
}

/// Bản dịch của trang con cũng không vào được địa chỉ của tiền tố, như tạo và chuyển trang.
#[tokio::test]
async fn ban_dich_trang_con_khong_chiem_tien_to() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({"post_prefix": "/tin/bai"})).await;
        let page = |slug: &str, parent: Option<&str>| {
            json!({"kind": "page", "locale": "vi", "title": slug, "slug": slug, "parent_id": parent})
        };
        let parent = id(&made(&app, "/entries", "boss", page("cha", None)).await);
        let child = id(&made(&app, "/entries", "boss", page("con", Some(&parent))).await);
        let english = |slug: &str| json!({"locale": "en", "title": slug, "slug": slug});
        made(&app, &format!("/entries/{parent}/translations"), "boss", english("tin")).await;
        let uri = format!("/entries/{child}/translations");
        let (status, answer) = call(&app, "POST", &uri, "boss", Some(english("bai"))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(answer["code"], "content.path_is_prefix", "{answer}");
        made(&app, &uri, "boss", english("khac")).await;
    })
    .await
    .unwrap();
}

/// Chuyên mục đang hiện đổi slug ở nơi còn dòng chuyển hướng của chuyên mục nút khác: dòng không còn dẫn tới đâu (đã xoá, chưa
/// từng có bài) thì nhường, địa chỉ cũ đi theo chuyên mục đang hiện; dòng còn người đọc dùng thì 409, không mất lặng lẽ.
#[tokio::test]
async fn dia_chi_cu_o_nut_khac_nhuong_khi_khong_con_ai_dung() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({})).await;
        let named = async |who: &str, org: OrgId, slug: &str| {
            let text = json!([{"locale": "vi", "name": slug, "slug": slug}]);
            let body = json!({"kind": "category", "org_id": org.as_uuid(), "translations": text});
            id(&made(&app, "/terms", who, body).await)
        };
        // Nút gốc: chuyên mục đang hiện bị xoá, còn lại 410. Nút anh em: chuyên mục chưa từng có bài đổi slug.
        let root = named("boss", tree.root, "mot").await;
        post(&app, "boss", tree.root, "bai-goc", &[&root]).await;
        call(&app, "DELETE", &format!("/terms/{root}"), "boss", None).await;
        assert_eq!(at(&app, "&site=a", "/chuyen-muc/mot").await, "content.public_gone");
        let empty = named("south", tree.b, "hai").await;
        assert_eq!(rename(&app, "south", &empty, "vi", "hai-nam").await, StatusCode::OK);
        for slug in ["mot", "hai"] {
            let live = named("north", tree.a, slug).await;
            post(&app, "north", tree.a, &format!("bai-{slug}"), &[&live]).await;
            let new = format!("{slug}-moi");
            assert_eq!(rename(&app, "north", &live, "vi", &new).await, StatusCode::OK, "{slug}");
            let found = at(&app, "&site=a", &format!("/chuyen-muc/{slug}")).await;
            assert_eq!(found, format!("301 /chuyen-muc/{new}"));
        }

        // Nút gốc: địa chỉ cũ của chuyên mục còn hiện. Website dưới đổi slug thì được báo, địa chỉ nào cũng còn nguyên.
        let shared = named("boss", tree.root, "ba").await;
        post(&app, "boss", tree.root, "bai-chung", &[&shared]).await;
        assert_eq!(rename(&app, "boss", &shared, "vi", "ba-moi").await, StatusCode::OK);
        let own = named("north", tree.a, "ba").await;
        post(&app, "north", tree.a, "bai-ba", &[&own]).await;
        assert_eq!(rename(&app, "north", &own, "vi", "ba-bac").await, StatusCode::CONFLICT);
        assert_eq!(at(&app, "&site=a", "/chuyen-muc/ba").await, "term:ba");
        assert_eq!(at(&app, "&site=b", "/chuyen-muc/ba").await, "301 /chuyen-muc/ba-moi");
    })
    .await
    .unwrap();
}

/// Lưu cài đặt mà tiền tố rơi đúng trang đang đăng thì bị từ chối, ở cả khách lẫn website; bỏ một cài đặt cũng được kiểm như đặt. Chỗ sai có từ
/// trước thì không cản việc sửa chỗ khác.
#[tokio::test]
async fn luu_tien_to_dung_trang_dang_dang_thi_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        two_sites(&app, &tree, json!({})).await;
        for (who, org, slug) in [("boss", tree.root, "tin"), ("south", tree.b, "chuyen")] {
            let page = id(&entry(&app, who, Some(org), "page", slug, slug).await);
            publish(&app, who, &page).await;
        }
        let save = async |name: &str, value: Value| {
            let uri = format!("/api/v1/kernel/settings/{name}");
            let put = app.put(&uri).token("boss").json(json!({"value": value}));
            let answer = put.send().await.unwrap();
            let status = answer.status_code().as_u16();
            (status, if status < 300 { Value::Null } else { answer.json()["code"].clone() })
        };
        let sites = |of_a: Value, of_b: Value| {
            let site = |org: OrgId, more: &Value| {
                let mut site = json!({"org_id": org.as_uuid()});
                site.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
                site
            };
            json!(json!({"a": site(tree.a, &of_a), "b": site(tree.b, &of_b)}).to_string())
        };
        let page = (409, json!("content.prefix_is_page"));
        assert_eq!(save("content.post_prefix", json!("/tin")).await, page);
        let tin = json!({"post_prefix": "/tin"});
        assert_eq!(save("content.sites", sites(tin, json!({}))).await, page);
        // Trang của nhánh B không vướng website của nhánh A.
        let own = json!({"post_prefix": "/chuyen"});
        assert_eq!(save("content.sites", sites(json!({}), own.clone())).await, page);
        assert_eq!(save("content.sites", sites(own, json!({}))).await.0, 200);
        let (_, all) = call(&app, "GET", "/addresses", "boss", None).await;
        assert_eq!(
            all["data"]["websites"][0]["post_prefix"], "/bai-viet",
            "lệnh hỏng không lưu gì"
        );

        // Bộ sai có từ trước (trang đang đăng ở đúng tiền tố thẻ) không cản cài đặt khác, và sửa được.
        stored(&app, "boss", "content.tag_prefix", "/tin").await;
        assert_eq!(save("content.category_prefix", json!("/muc")).await.0, 200);
        assert_eq!(save("content.post_prefix", json!("/muc")).await.1, "content.prefix_duplicate");
        assert_eq!(save("content.tag_prefix", json!("/nhan")).await.0, 200);

        // Bỏ một cài đặt là quay về giá trị của chương trình: đụng thì cũng từ chối.
        assert_eq!(save("content.post_prefix", json!("/chuyen-muc")).await.0, 200);
        let uri = "/api/v1/kernel/settings/content.category_prefix";
        let answer = app.delete(uri).token("boss").send().await.unwrap();
        assert_eq!(answer.json()["code"], "content.prefix_duplicate", "{}", answer.text());
    })
    .await
    .unwrap();
}
