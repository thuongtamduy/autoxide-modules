//! Trang chuyên mục / thẻ trong sitemap (`sitemap_terms.rs`): đúng những trang website mở được, `noindex` và canonical theo ngôn
//! ngữ, hreflang, website, chia tệp, số câu không theo số term, cách ly khách. Chạy trên SQLite và PostgreSQL.

use std::collections::BTreeSet;

use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::org_public_tests::{fetch, fetch_json, set};
use crate::org_tests::{app, call, entry, id, made, publish};
use crate::restrictions_public_tests::restrict;
use crate::sitemap_tests::{all_children, locs, small_service, url_block};

async fn term(app: &TestApp, org: OrgId, kind: &str, slug: &str, parent: Option<&str>) -> String {
    let body = json!({"kind": kind, "org_id": org.as_uuid(), "parent_id": parent, "translations": [
        {"locale": "vi", "name": slug, "slug": slug},
        {"locale": "en", "name": slug, "slug": format!("{slug}-en")},
    ]});
    id(&made(app, "/terms", "boss", body).await)
}

/// Bài `locale` ở nút `org` mang `terms`; đăng khi `live`.
async fn post(
    app: &TestApp,
    org: OrgId,
    locale: &str,
    slug: &str,
    terms: &[&str],
    live: bool,
) -> String {
    let body = json!({"kind": "post", "locale": locale, "title": slug, "slug": slug, "org_id": org.as_uuid()});
    let post = id(&made(app, "/entries", "boss", body).await);
    let body = Some(json!({"term_ids": terms}));
    let (status, answer) = call(app, "PUT", &format!("/entries/{post}/terms"), "boss", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    if live {
        publish(app, "boss", &post).await;
    }
    post
}

/// Đường dẫn của mọi `loc` trong sitemap `query`, không kể bài.
async fn pages(app: &TestApp, query: &str) -> BTreeSet<String> {
    let (status, xml) = fetch(app, &format!("/sitemap.xml?{query}")).await;
    assert_eq!(status, StatusCode::OK, "{xml}");
    let short = |loc: String| loc.replace("https://example.com", "");
    locs(&xml).into_iter().map(short).filter(|path| !path.contains("/bai-viet/")).collect()
}

fn paths(all: &[&str]) -> BTreeSet<String> {
    all.iter().map(|path| (*path).to_owned()).collect()
}

#[tokio::test]
async fn trang_chuyen_muc_the_dang_hien() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        set(&app, "content.site_url", "https://example.com").await;
        let sites = json!({
            "a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid(), "tag_prefix": "/tu-khoa"},
            "en": {"org_id": tree.a.as_uuid(), "locales": ["en"]},
        });
        set(&app, "content.sites", &sites.to_string()).await;
        let root = term(&app, tree.root, "category", "goc", None).await;
        let child = term(&app, tree.root, "category", "con", Some(&root)).await;
        let empty = term(&app, tree.root, "category", "trong", Some(&root)).await;
        let tag = term(&app, tree.root, "tag", "the-chung", None).await;
        let draft = term(&app, tree.root, "tag", "the-nhap", None).await;
        let only_b = term(&app, tree.b, "tag", "the-b", None).await;
        let shown = post(&app, tree.a, "vi", "bai-vi", &[&child, &tag], true).await;
        post(&app, tree.a, "vi", "nhap", &[&empty, &draft], false).await;
        post(&app, tree.b, "vi", "bai-b", &[&only_b], true).await;

        // Chuyên mục cha hiện nhờ bài của con; thẻ, chuyên mục chỉ có bài nháp thì không; `en` chưa có bài nên không có trang.
        let of_a = ["/chuyen-muc/goc", "/chuyen-muc/con", "/the/the-chung"];
        assert_eq!(pages(&app, "site=a").await, paths(&of_a));
        assert_eq!(pages(&app, "site=b").await, paths(&["/tu-khoa/the-b"]));
        assert_eq!(pages(&app, "").await, paths(&[&of_a[..], &["/the/the-b"]].concat()));
        assert_eq!(pages(&app, "kind=category").await, paths(&of_a[..2]));
        assert_eq!(pages(&app, "kind=tag&site=a").await, paths(&of_a[2..]));
        assert_eq!(pages(&app, "kind=post").await, paths(&[]));
        assert_eq!(fetch(&app, "/sitemap.xml?kind=khac").await.0, StatusCode::UNPROCESSABLE_ENTITY);

        // Có bài `en`: trang `en`, hreflang hai chiều; hỏi một ngôn ngữ vẫn thấy bản kia.
        post(&app, tree.a, "en", "post-en", &[&child], true).await;
        let english = ["/en/chuyen-muc/goc-en", "/en/chuyen-muc/con-en"];
        assert_eq!(pages(&app, "site=a").await, paths(&[&of_a[..], &english].concat()));
        assert_eq!(pages(&app, "site=en").await, paths(&["/chuyen-muc/goc-en", "/chuyen-muc/con-en"]));
        for query in ["site=a", "site=a&locale=vi"] {
            let (_, xml) = fetch(&app, &format!("/sitemap.xml?{query}")).await;
            let block = url_block(&xml, "https://example.com/chuyen-muc/con");
            for (locale, href) in [("vi", "/chuyen-muc/con"), ("en", "/en/chuyen-muc/con-en")] {
                let link = format!("hreflang=\"{locale}\" href=\"https://example.com{href}\"");
                assert!(block.contains(&link), "{query}: {block}");
            }
            assert!(!block.contains("lastmod"), "{block}");
            assert!(!url_block(&xml, "https://example.com/the/the-chung").contains("hreflang"));
        }
        // Mọi trang sitemap kể ra thì website mở được.
        for path in pages(&app, "site=a").await {
            let (status, _) = fetch_json(&app, &format!("/resolve?site=a&path={path}")).await;
            assert_eq!(status, StatusCode::OK, "{path}");
        }

        // `noindex`, canonical trỏ nơi khác: theo từng ngôn ngữ, mất cả `loc` lẫn hreflang.
        let seo = async |term: &str, locale: &str, body: Value| {
            let uri = format!("/terms/{term}/seo/{locale}");
            let (status, answer) = call(&app, "PUT", &uri, "boss", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        };
        seo(&child, "en", json!({"noindex": true})).await;
        seo(&tag, "vi", json!({"canonical_url": "/chuyen-muc/goc"})).await;
        seo(&root, "vi", json!({"canonical_url": "https://example.com/chuyen-muc/goc"})).await;
        let left = ["/chuyen-muc/goc", "/chuyen-muc/con", "/en/chuyen-muc/goc-en"];
        assert_eq!(pages(&app, "site=a").await, paths(&left));
        let (_, xml) = fetch(&app, "/sitemap.xml?site=a").await;
        assert!(!url_block(&xml, "https://example.com/chuyen-muc/con").contains("hreflang"));

        // Bài duy nhất bị ẩn vì lý do pháp lý: trang của chuyên mục không còn.
        restrict(&app, "boss", &shown).await;
        assert_eq!(pages(&app, "site=a").await, paths(&["/en/chuyen-muc/goc-en"]));
    })
    .await
    .unwrap();
}

/// Quá một tệp: chuyên mục / thẻ thành tệp con riêng theo khoảng id; gộp lại đủ và không trùng. Số câu của một tệp không theo số
/// term.
#[tokio::test]
async fn chia_tep_va_so_cau() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let tenant = app.default_tenant();
        let settings = std::sync::Arc::new(autoxide_testkit::FakeTenantSettings::default());
        settings.set(tenant.id(), "content.site_url", "https://example.com");
        let mut expected = vec!["https://example.com/bai-viet/bai".to_owned()];
        let mut terms = Vec::new();
        for index in 0..7 {
            let kind = if index < 5 { "tag" } else { "category" };
            let slug = format!("t{index}");
            terms.push(term(&app, tree.root, kind, &slug, None).await);
            let prefix = if index < 5 { "the" } else { "chuyen-muc" };
            expected.push(format!("https://example.com/{prefix}/{slug}"));
        }
        let all: Vec<&str> = terms.iter().map(String::as_str).collect();
        post(&app, tree.root, "vi", "bai", &all[..3], true).await;
        let choice = || crate::api::SiteChoice::Tenant;
        let query = crate::sitemap::SitemapQuery::default();
        let roomy = small_service(&settings, 100);
        let (few, before) = app.statements(roomy.sitemap(&tenant, choice(), &query)).await;
        assert_eq!(locs(&few.unwrap()).len(), 4);
        let second = id(&entry(&app, "boss", Some(tree.root), "post", "Hai", "hai").await);
        let body = Some(json!({"term_ids": all}));
        call(&app, "PUT", &format!("/entries/{second}/terms"), "boss", body).await;
        publish(&app, "boss", &second).await;
        expected.push("https://example.com/bai-viet/hai".to_owned());
        let (whole, after) = app.statements(roomy.sitemap(&tenant, choice(), &query)).await;
        assert_eq!(locs(&whole.unwrap()).len(), 9);
        // Lúc đầu chưa có chuyên mục nào hiện: thêm đúng một câu đọc tên chuyên mục, dù thêm bốn trang.
        assert_eq!(after.len(), before.len() + 1, "{after:#?}");

        // Bài vừa một tệp nhưng cộng chuyên mục / thẻ thì không: vẫn là index.
        let small = small_service(&settings, 4);
        let index = small.sitemap(&tenant, choice(), &query).await.unwrap();
        assert!(index.contains("<sitemapindex"), "{index}");
        // vi: bài 1 tệp, chuyên mục 1, thẻ 3 (2 + 2 + 1).
        assert_eq!(locs(&index).len(), 5, "{index}");
        let mut found = all_children(&small, &tenant, &index).await;
        found.sort();
        expected.sort();
        assert_eq!(found, expected);
    })
    .await
    .unwrap();
}

/// Khách khác (chung hay riêng database) không thấy chuyên mục / thẻ của nhau.
#[tokio::test]
async fn khach_khong_thay_the_cua_nhau() {
    TestDatabase::run(async |test| {
        let all = ["content.read", "content.write", "content.publish", "content.manage", "kernel.settings.manage"];
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant_dedicated("own")
            .user_in("shared", "one", 1, &all)
            .user_in("own", "two", 2, &all)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for (who, slug) in [("one", "shared"), ("two", "own")] {
            let answer = app
                .put("/api/v1/kernel/settings/content.site_url")
                .token(who)
                .json(json!({"value": "https://example.com"}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK);
            let tag = json!({"kind": "tag", "translations": [{"locale": "vi", "name": slug, "slug": format!("the-{slug}")}]});
            let tag = id(&made(&app, "/terms", who, tag).await);
            let post = id(&entry(&app, who, None, "post", slug, slug).await);
            let body = Some(json!({"term_ids": [tag]}));
            call(&app, "PUT", &format!("/entries/{post}/terms"), who, body).await;
            publish(&app, who, &post).await;
        }
        for slug in ["shared", "own"] {
            let uri = "/api/v1/content/public/sitemap.xml";
            let xml = app.get(uri).header("autoxide-tenant", slug).send().await.unwrap().text();
            let mut found = locs(&xml);
            found.sort();
            let expected = ["bai-viet/", "the/the-"].map(|path| format!("https://example.com/{path}{slug}"));
            assert_eq!(found, expected);
        }
    })
    .await
    .unwrap();
}
