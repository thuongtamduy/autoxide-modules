//! Test sitemap và feed (`sitemap.rs`, `feed.rs`, `site_http.rs`): nội dung, hreflang, loại `noindex` / nháp, chia tệp
//! keyset, thoát XML với dữ liệu độc, cache / ETag, số truy vấn không tăng theo số bài, cách ly khách. Chạy trên SQLite
//! và PostgreSQL như mọi test của module.

use std::sync::Arc;

use autoxide_kernel::event::Outbox;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{FakeTenantSettings, TestApp, TestDatabase, leak_check};
use serde_json::json;
use uuid::Uuid;

use crate::addresses::AddressBook;
use crate::public::PublicService;
use crate::public_tests::{PUBLISHER, act, author, entry, published, put, send, term};
use crate::publish::Published;
use crate::redirects::RedirectService;
use crate::service::EntryKind;
use crate::site::{SiteConfig, SiteResolver};
use crate::sitemap::{PageKind, SitemapQuery, SitemapService};
use crate::terms_model::TermKind;

const ADA: u128 = 0xada;
const SITEMAP: &str = "/api/v1/content/public/sitemap.xml";
const FEED: &str = "/api/v1/content/public/feed.xml?locale=vi";

/// `ada` có mọi quyền của `content` và được sửa cài đặt theo khách.
async fn app(test: &TestDatabase) -> TestApp {
    let mut permissions = PUBLISHER.to_vec();
    permissions.push("kernel.settings.manage");
    TestApp::builder(test)
        .user("ada", ADA, &permissions)
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Đặt cài đặt theo khách `name` bằng tài khoản `token`.
async fn set(app: &TestApp, token: &str, name: &str, value: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let answer = app.put(&uri).token(token).json(json!({"value": value})).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{name}: {}", answer.json());
}

/// `GET` không token: (mã, kiểu nội dung, thân).
async fn fetch(app: &TestApp, uri: &str) -> (StatusCode, String, String) {
    let answer = app.get(uri).send().await.unwrap();
    (answer.status_code(), answer.header("content-type").to_owned(), answer.text())
}

/// Tạo bản dịch `locale` của mục `id` rồi đăng, trả id.
async fn translated(app: &TestApp, id: &str, locale: &str, title: &str, slug: &str) -> String {
    let uri = format!("/api/v1/content/entries/{id}/translations");
    let (status, created) =
        send(app, &uri, json!({"locale": locale, "title": title, "slug": slug})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["data"]["id"].as_str().unwrap().to_owned();
    act(app, &id, "publish").await;
    id
}

/// Đặt SEO `noindex` cho mục rồi đăng lại (SEO bản đã đăng chép lúc đăng).
async fn noindex(app: &TestApp, id: &str) {
    put(app, &format!("/api/v1/content/entries/{id}/seo"), json!({"noindex": true})).await;
    act(app, id, "publish").await;
}

/// Các giá trị `<loc>` của tài liệu, theo thứ tự.
pub(crate) fn locs(xml: &str) -> Vec<String> {
    xml.split("<loc>")
        .skip(1)
        .filter_map(|part| part.split("</loc>").next())
        .map(str::to_owned)
        .collect()
}

/// Phần `<url>` có `loc` là `loc`.
pub(crate) fn url_block<'a>(xml: &'a str, loc: &str) -> &'a str {
    let start =
        xml.find(&format!("<loc>{loc}</loc>")).unwrap_or_else(|| panic!("thiếu {loc}: {xml}"));
    let end = xml[start..].find("</url>").map_or(xml.len(), |end| start + end);
    &xml[start..end]
}

/// Thân XML "sạch": mọi `&` mở một thực thể đã biết, không ký tự không hợp lệ của XML 1.0, không thẻ lạ.
pub(crate) fn assert_well_escaped(xml: &str) {
    for (index, _) in xml.match_indices('&') {
        let rest = &xml[index..];
        let known = ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;", "&#9;", "&#10;", "&#13;"];
        assert!(
            known.iter().any(|entity| rest.starts_with(entity)),
            "`&` trần: {}",
            &rest[..rest.len().min(20)]
        );
    }
    for bad in ['\u{0}', '\u{1}', '\u{1F}', '\u{FFFE}', '\u{FFFF}'] {
        assert!(!xml.contains(bad), "ký tự không hợp lệ U+{:04X}", bad as u32);
    }
    for raw in ["<script", "]]>", "<![CDATA["] {
        assert!(!xml.contains(raw), "chữ người dùng lọt ra XML thô: {raw}");
    }
}

/// Sitemap: trang và bài đang đăng ở mọi ngôn ngữ đang bật, URL tuyệt đối theo quy ước (ngôn ngữ mặc định không tiền
/// tố, ngôn ngữ khác `/<mã>`, bài viết kèm tiền tố bài viết), `lastmod`, hreflang cho bản dịch đã đăng (gồm chính nó);
/// bỏ nháp, lưu trữ, `noindex`, ngôn ngữ không bật; lọc theo ngôn ngữ; cache / ETag / 304; chưa đặt địa chỉ: 404.
#[tokio::test]
async fn sitemap_trang_va_bai_dang_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = published(&app, "post", "vi", "Đà Lạt", "da-lat").await;
        translated(&app, &post, "en", "Da Lat", "da-lat-en").await;
        published(&app, "page", "vi", "Giới thiệu", "gioi-thieu").await;
        published(&app, "post", "en", "Only English", "only-english").await;
        entry(&app, "post", "vi", "Nháp", "nhap").await;
        let archived = published(&app, "post", "vi", "Lưu trữ", "luu-tru").await;
        act(&app, &archived, "archive").await;
        let hidden = published(&app, "page", "vi", "Cảm ơn", "cam-on").await;
        noindex(&app, &hidden).await;
        // Bản dịch `noindex`: không có `loc`, cũng không thành hreflang của bản kia.
        let hue = published(&app, "post", "vi", "Huế", "hue").await;
        let hue_en = translated(&app, &hue, "en", "Hue", "hue-en").await;
        noindex(&app, &hue_en).await;

        // Chưa đặt địa chỉ website: 404 có mã riêng, cache ngắn như 404 công khai khác.
        let missing = app.get(SITEMAP).send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(missing.json()["code"], "content.public_site_url_missing");
        assert!(missing.header("cache-control").starts_with("public"));
        set(&app, "ada", "content.site_url", "https://example.com/").await;

        let answer = app.get(SITEMAP).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert!(answer.header("content-type").starts_with("application/xml"));
        assert!(answer.header("cache-control").starts_with("public"), "{}", answer.header("cache-control"));
        let etag = answer.header("etag").to_owned();
        assert!(etag.starts_with("W/\""), "{etag}");
        let xml = answer.text();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"), "{xml}");
        assert!(xml.contains("<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\""));
        let mut found = locs(&xml);
        found.sort();
        assert_eq!(
            found,
            [
                "https://example.com/bai-viet/da-lat",
                "https://example.com/bai-viet/hue",
                "https://example.com/en/bai-viet/da-lat-en",
                "https://example.com/en/bai-viet/only-english",
                "https://example.com/gioi-thieu",
            ]
        );
        // Hai bản dịch đều liệt kê cả hai ngôn ngữ (gồm chính nó); mục không có bản dịch không có hreflang.
        for loc in ["https://example.com/bai-viet/da-lat", "https://example.com/en/bai-viet/da-lat-en"] {
            let block = url_block(&xml, loc);
            assert!(block.contains("<lastmod>20"), "{block}");
            assert!(
                block.contains(
                    "<xhtml:link rel=\"alternate\" hreflang=\"en\" href=\"https://example.com/en/bai-viet/da-lat-en\"/>"
                ),
                "{block}"
            );
            assert!(
                block.contains("<xhtml:link rel=\"alternate\" hreflang=\"vi\" href=\"https://example.com/bai-viet/da-lat\"/>"),
                "{block}"
            );
        }
        assert!(!url_block(&xml, "https://example.com/gioi-thieu").contains("xhtml:link"));
        assert!(!url_block(&xml, "https://example.com/bai-viet/hue").contains("xhtml:link"));
        for absent in ["nhap", "luu-tru", "cam-on", "hue-en"] {
            assert!(!xml.contains(absent), "{absent} lọt vào sitemap: {xml}");
        }

        // 304 khi gửi lại ETag.
        let again = app.get(SITEMAP).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::NOT_MODIFIED);

        // Một ngôn ngữ; ngôn ngữ sai dạng / chưa bật: 400 không cache.
        let (status, _, english) = fetch(&app, &format!("{SITEMAP}?locale=en")).await;
        assert_eq!(status, StatusCode::OK);
        let mut found = locs(&english);
        found.sort();
        assert_eq!(found, ["https://example.com/en/bai-viet/da-lat-en", "https://example.com/en/bai-viet/only-english"]);
        // Bản `en` vẫn liệt kê bản `vi` làm hreflang.
        assert!(english.contains("hreflang=\"vi\""));
        for (locale, code) in [("VI", "content.public_locale_invalid"), ("fr", "content.locale_not_allowed")] {
            let answer = app.get(&format!("{SITEMAP}?locale={locale}")).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::BAD_REQUEST, "{locale}");
            assert_eq!(answer.json()["code"], code);
            assert!(!answer.header("cache-control").starts_with("public"));
        }

        // Tham số lạ (né cache CDN): 422.
        let (status, _, _) = fetch(&app, &format!("{SITEMAP}?locale=vi&x=1")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Tắt ngôn ngữ `en`: bản `en` và hreflang trỏ tới nó biến mất.
        set(&app, "ada", "content.locales", "vi").await;
        let (_, _, only_vi) = fetch(&app, SITEMAP).await;
        let mut found = locs(&only_vi);
        found.sort();
        assert_eq!(
            found,
            ["https://example.com/bai-viet/da-lat", "https://example.com/bai-viet/hue", "https://example.com/gioi-thieu"]
        );
        assert!(!only_vi.contains("xhtml:link"), "{only_vi}");
    })
    .await
    .unwrap();
}

/// Dựng `SitemapService` thẳng (như `public_tests`) với số mục mỗi tệp nhỏ, để thử chia tệp mà không phải tạo hàng
/// nghìn bài.
pub(crate) fn small_service(settings: &Arc<FakeTenantSettings>, per_file: usize) -> SitemapService {
    let book = || AddressBook::plain(Some(settings.clone()));
    let redirects = Arc::new(RedirectService::new(
        Outbox::standalone("content", crate::redirects::events()),
        book(),
    ));
    let public = Arc::new(PublicService::new(
        book(),
        redirects,
        Arc::new(crate::sites::SiteDirectory::new(Some(settings.clone()))),
        None,
    ));
    let site = SiteResolver::new(SiteConfig::default(), Some(settings.clone()));
    SitemapService::new(public, site).with_per_file(per_file)
}

/// Query của một link tệp con trong sitemap index.
fn child_query(loc: &str) -> SitemapQuery {
    let query =
        loc.split_once('?').map(|(_, query)| query).unwrap_or_default().replace("&amp;", "&");
    let mut parsed = SitemapQuery::default();
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap();
        match key {
            "locale" => parsed.locale = Some(value.to_owned()),
            "kind" => {
                parsed.kind = Some(match value {
                    "post" => PageKind::Entry(EntryKind::Post),
                    "page" => PageKind::Entry(EntryKind::Page),
                    "category" => PageKind::Term(TermKind::Category),
                    "tag" => PageKind::Term(TermKind::Tag),
                    other => panic!("loại lạ {other}"),
                })
            }
            "after" => parsed.after = Some(value.parse::<Uuid>().unwrap()),
            "to" => parsed.to = Some(value.parse::<Uuid>().unwrap()),
            other => panic!("tham số lạ {other}"),
        }
    }
    parsed
}

/// Mọi `loc` của mọi tệp con của sitemap index `xml`.
pub(crate) async fn all_children(
    service: &SitemapService,
    tenant: &TenantContext,
    xml: &str,
) -> Vec<String> {
    let mut found = Vec::new();
    for loc in locs(xml) {
        assert!(loc.starts_with("https://example.com/sitemap.xml?locale="), "{loc}");
        let child = service
            .sitemap(tenant, crate::api::SiteChoice::Tenant, &child_query(&loc))
            .await
            .unwrap();
        assert!(child.contains("<urlset"), "{child}");
        found.extend(locs(&child));
    }
    found
}

/// Quá một tệp: sitemap index; index chia khối ở nửa số mục mỗi tệp (4 → khối 2), mỗi tệp con là một khoảng keyset
/// `(after, to]` của một (ngôn ngữ, loại); gộp các tệp con được đúng mọi mục, không trùng. Bài đăng SAU khi dựng index
/// vẫn có mặt: bài mới vào tệp cuối (không `to`) dù tệp đó đã đầy khối, nháp cũ được đăng vào khoảng của tệp đầu. Số
/// câu SQL của index theo số tệp, không theo số mục.
#[tokio::test]
async fn sitemap_index_chia_tep_keyset() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let settings = Arc::new(FakeTenantSettings::default());
        settings.set(tenant.id(), "content.site_url", "https://example.com");
        let service = small_service(&settings, 4);
        // Nháp tạo trước mọi bài nên có id nhỏ nhất; đăng sau khi dựng index.
        let old_draft = entry(&app, "post", "vi", "Cũ", "cu").await;
        let mut expected = Vec::new();
        for index in 0..4 {
            published(&app, "post", "vi", &format!("Bài {index}"), &format!("bai-{index}")).await;
            expected.push(format!("https://example.com/bai-viet/bai-{index}"));
        }
        published(&app, "page", "vi", "Trang", "trang").await;
        expected.push("https://example.com/trang".to_owned());
        published(&app, "post", "en", "English", "english").await;
        expected.push("https://example.com/en/bai-viet/english".to_owned());

        let (index, statements) = app
            .statements(service.sitemap(
                &tenant,
                crate::api::SiteChoice::Tenant,
                &SitemapQuery::default(),
            ))
            .await;
        let index = index.unwrap();
        assert!(index.contains("<sitemapindex"), "{index}");
        let children = locs(&index);
        // vi/post: hai khối 2 + 2 (khối cuối đầy, không `to`); vi/page, en/post: một tệp mỗi loại; en/page: không có.
        assert_eq!(children.len(), 4, "{index}");
        let open_ended: Vec<&String> =
            children.iter().filter(|loc| !loc.contains("&amp;to=")).collect();
        assert_eq!(
            open_ended.len(),
            3,
            "mỗi (ngôn ngữ, loại) một tệp cuối không `to`: {children:?}"
        );
        let mut sorted = expected.clone();
        sorted.sort();
        let mut found = all_children(&service, &tenant, &index).await;
        found.sort();
        assert_eq!(found, sorted);
        for loc in &children {
            assert!(loc.contains("&amp;after="), "mọi tệp con có `after`: {loc}");
            let child = service
                .sitemap(&tenant, crate::api::SiteChoice::Tenant, &child_query(loc))
                .await
                .unwrap();
            assert!(locs(&child).len() <= 2, "{loc}: {child}");
        }
        // Số câu: một câu gốc + mỗi (ngôn ngữ, loại) số khối đọc (vi/page 1, vi/post 3, en/page 1, en/post 1); chuyên mục
        // và thẻ không có gì: mỗi (ngôn ngữ, loại) một câu.
        assert_eq!(statements.len(), 11, "{statements:#?}");

        // Đăng sau khi dựng index (dùng lại index cũ, như CDN còn giữ): hai bài mới vào tệp cuối đã đầy khối, nháp cũ
        // vào khoảng `(…, to]` của tệp đầu — không mục nào bị cắt.
        for slug in ["moi-1", "moi-2"] {
            published(&app, "post", "vi", slug, slug).await;
            sorted.push(format!("https://example.com/bai-viet/{slug}"));
        }
        act(&app, &old_draft, "publish").await;
        sorted.push("https://example.com/bai-viet/cu".to_owned());
        sorted.sort();
        let mut found = all_children(&service, &tenant, &index).await;
        found.sort();
        assert_eq!(found, sorted);

        // Số câu theo số TỆP: vi/post giờ 7 mục = 4 khối (2 + 2 + 2 + 1) → 4 lần đọc, tổng 12 câu.
        let (_, more) = app
            .statements(service.sitemap(
                &tenant,
                crate::api::SiteChoice::Tenant,
                &SitemapQuery::default(),
            ))
            .await;
        assert_eq!(more.len(), 12, "{more:#?}");

        // Gốc lọc theo loại; vừa một tệp: trả thẳng `urlset`.
        let pages = SitemapQuery {
            kind: Some(PageKind::Entry(EntryKind::Page)),
            ..SitemapQuery::default()
        };
        let only_pages =
            service.sitemap(&tenant, crate::api::SiteChoice::Tenant, &pages).await.unwrap();
        assert!(only_pages.contains("<urlset"), "{only_pages}");
        assert_eq!(locs(&only_pages), ["https://example.com/trang"]);
        let roomy = small_service(&settings, 100);
        let whole = roomy
            .sitemap(&tenant, crate::api::SiteChoice::Tenant, &SitemapQuery::default())
            .await
            .unwrap();
        assert!(whole.contains("<urlset"), "{whole}");
        assert_eq!(locs(&whole).len(), sorted.len());
    })
    .await
    .unwrap();
}

/// Feed Atom: N bài viết mới nhất ở một ngôn ngữ (cài đặt `content.feed_size`), mới trước; lọc chuyên mục / tác giả;
/// không thân bài, không trang, không nháp, không ngôn ngữ khác; id ổn định `urn:uuid:`; kiểu nội dung, cache, ETag.
#[tokio::test]
async fn feed_atom_bai_moi_nhat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let missing = app.get(FEED).send().await.unwrap();
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(missing.json()["code"], "content.public_site_url_missing");
        set(&app, "ada", "content.site_url", "https://example.com").await;
        set(&app, "ada", "content.site_name", "Báo Ví Dụ").await;

        let one = published(&app, "post", "vi", "Một", "mot").await;
        let two = published(&app, "post", "vi", "Hai", "hai").await;
        let three = published(&app, "post", "vi", "Ba", "ba").await;
        published(&app, "page", "vi", "Trang", "trang").await;
        published(&app, "post", "en", "English", "english").await;
        entry(&app, "post", "vi", "Nháp", "nhap").await;
        let travel = term(&app, "category", &[("vi", "Du lịch", "du-lich")]).await;
        put(&app, &format!("/api/v1/content/entries/{one}/terms"), json!({"term_ids": [travel]}))
            .await;
        let an = author(&app, json!({"name": "An", "slug": "an"})).await;
        put(&app, &format!("/api/v1/content/entries/{two}/authors"), json!({"author_ids": [an]}))
            .await;

        let answer = app.get(FEED).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert!(answer.header("content-type").starts_with("application/atom+xml"));
        assert!(answer.header("cache-control").starts_with("public"));
        let etag = answer.header("etag").to_owned();
        let xml = answer.text();
        assert!(
            xml.contains(
                "<feed xmlns=\"http://www.w3.org/2005/Atom\" xmlns:ai=\"urn:autoxide:content:ai\" xml:lang=\"vi\">"
            ),
            "{xml}"
        );
        assert!(xml.contains("<title type=\"text\">Báo Ví Dụ</title>"));
        assert!(xml.contains("<id>https://example.com/feed.xml?locale=vi</id>"));
        assert!(xml.contains(
            "<link rel=\"alternate\" type=\"text/html\" href=\"https://example.com/\"/>"
        ));
        assert!(xml.contains("<author><name>Báo Ví Dụ</name></author>"));
        let titles: Vec<&str> = xml
            .split("<entry>")
            .skip(1)
            .filter_map(|part| part.split("<title type=\"text\">").nth(1)?.split("</title>").next())
            .collect();
        assert_eq!(titles, ["Ba", "Hai", "Một"]);
        assert!(xml.contains(&format!("<id>urn:uuid:{three}</id>")));
        assert_eq!(xml.matches("<published>20").count(), 3, "{xml}");
        // `updated` của feed + một mỗi bài.
        assert_eq!(xml.matches("<updated>20").count(), 4, "{xml}");
        let (status, _, _) = fetch(&app, &format!("{FEED}&utm=1")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(xml.contains("href=\"https://example.com/bai-viet/ba\""));
        assert!(xml.contains("<summary type=\"text\">Tóm tắt Ba</summary>"));
        assert!(xml.contains("<category term=\"du-lich\" label=\"Du lịch\"/>"));
        assert!(xml.contains("<author><name>An</name></author>"));
        for absent in ["Trang", "English", "Nháp", "Xin chào", "\"type\""] {
            assert!(!xml.contains(absent), "{absent} lọt vào feed: {xml}");
        }
        let again = app.get(FEED).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::NOT_MODIFIED);

        // Lọc chuyên mục / tác giả; link `self` mang bộ lọc.
        let (_, _, by_term) = fetch(&app, &format!("{FEED}&term={travel}")).await;
        assert_eq!(by_term.matches("<entry>").count(), 1, "{by_term}");
        assert!(by_term.contains("Một"));
        assert!(by_term.contains(&format!("feed.xml?locale=vi&amp;term={travel}")), "{by_term}");
        let (_, _, by_author) = fetch(&app, &format!("{FEED}&author={an}")).await;
        assert_eq!(by_author.matches("<entry>").count(), 1, "{by_author}");
        assert!(by_author.contains("Hai"));

        // Số bài theo cài đặt; ngôn ngữ khác có tiền tố; sai giá trị bị từ chối.
        set(&app, "ada", "content.feed_size", "2").await;
        let (_, _, short) = fetch(&app, FEED).await;
        assert_eq!(short.matches("<entry>").count(), 2, "{short}");
        let refused = app
            .put("/api/v1/kernel/settings/content.feed_size")
            .token("ada")
            .json(json!({"value": "500"}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let (_, _, english) = fetch(&app, "/api/v1/content/public/feed.xml?locale=en").await;
        assert!(english.contains("href=\"https://example.com/en/bai-viet/english\""), "{english}");
        assert!(english.contains("href=\"https://example.com/en/\""), "{english}");
        let (status, _, _) = fetch(&app, "/api/v1/content/public/feed.xml?locale=fr").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = fetch(&app, "/api/v1/content/public/feed.xml").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Dữ liệu độc trong tiêu đề, tóm tắt, tên tác giả, tên chuyên mục, tên website: feed thoát đúng (`& < > " '`), bỏ ký tự
/// không hợp lệ của XML 1.0 (U+0001, U+FFFE), không có `]]>` / `<script>` thô, không thân bài. (U+0000 không lưu được
/// trên PostgreSQL nên chỉ thử ở test đơn vị của `xml.rs`.)
#[tokio::test]
async fn feed_thoat_xml_du_lieu_doc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        set(&app, "ada", "content.site_url", "https://example.com").await;
        set(&app, "ada", "content.site_name", "A&B <Tin> \"nhanh\" 'gọn' ]]>").await;
        let poison = "]]><script>alert('x')</script> &amp; \"q\"";
        let body = json!({"kind": "post", "locale": "vi", "title": format!("T {poison}"), "slug": "doc",
            "excerpt": format!("E {poison}"),
            "body": {"type": "doc", "content": [{"type": "paragraph", "content": [
                {"type": "text", "text": "THÂN-BÀI <b>không được lộ</b>"}]}]}});
        let (status, created) = send(&app, "/api/v1/content/entries", body).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let writer = author(&app, json!({"name": "<script>x</script> & ]]>", "slug": "tac-gia"})).await;
        put(&app, &format!("/api/v1/content/entries/{id}/authors"), json!({"author_ids": [writer]})).await;
        let tag = term(&app, "tag", &[("vi", "\"><img src=x onerror=1>", "the")]).await;
        put(&app, &format!("/api/v1/content/entries/{id}/terms"), json!({"term_ids": [tag]})).await;
        act(&app, &id, "publish").await;
        // Chữ lưu từ trước khi có `text_check.rs` còn ký tự điều khiển: API nay từ chối nên ghi thẳng.
        let old = app.default_tenant().db().begin_write().await.unwrap();
        old.update::<Published>()
            .set(Published::TITLE, format!("T {poison} \u{1}\u{FFFE}"))
            .set(Published::EXCERPT, format!("E {poison} \u{1}\u{FFFE}"))
            .filter(Published::ENTRY_ID.eq(id.parse::<Uuid>().unwrap()))
            .exec()
            .await
            .unwrap();
        old.commit().await.unwrap();

        let (status, _, xml) = fetch(&app, FEED).await;
        assert_eq!(status, StatusCode::OK, "{xml}");
        assert_well_escaped(&xml);
        assert!(
            xml.contains(
                "T ]]&gt;&lt;script&gt;alert(&apos;x&apos;)&lt;/script&gt; &amp;amp; &quot;q&quot; </title>"
            ),
            "{xml}"
        );
        assert!(xml.contains("<summary type=\"text\">E ]]&gt;&lt;script&gt;"), "{xml}");
        assert!(xml.contains("<name>&lt;script&gt;x&lt;/script&gt; &amp; ]]&gt;</name>"), "{xml}");
        assert!(xml.contains("label=\"&quot;&gt;&lt;img src=x onerror=1&gt;\""), "{xml}");
        assert!(xml.contains("A&amp;B &lt;Tin&gt; &quot;nhanh&quot; &apos;gọn&apos; ]]&gt;"), "{xml}");
        assert!(!xml.contains("THÂN-BÀI"), "feed không có thân bài: {xml}");

        // Sitemap của cùng dữ liệu cũng sạch (chỉ URL ASCII).
        let (status, _, sitemap) = fetch(&app, SITEMAP).await;
        assert_eq!(status, StatusCode::OK);
        assert_well_escaped(&sitemap);
        assert!(sitemap.contains("<loc>https://example.com/bai-viet/doc</loc>"));
    })
    .await
    .unwrap();
}

/// Không N+1: số câu SQL của sitemap và feed không tăng theo số bài — 2 hay 20 bài, mỗi bài có bản dịch, chuyên mục,
/// tác giả.
#[tokio::test]
async fn so_truy_van_sitemap_va_feed_khong_tang_theo_so_bai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        set(&app, "ada", "content.site_url", "https://example.com").await;
        let category = term(&app, "category", &[("vi", "Du lịch", "du-lich")]).await;
        let writer = author(&app, json!({"name": "An", "slug": "an"})).await;
        let add = async |index: usize| {
            let id =
                entry(&app, "post", "vi", &format!("Bài {index}"), &format!("bai-{index}")).await;
            put(
                &app,
                &format!("/api/v1/content/entries/{id}/terms"),
                json!({"term_ids": [category]}),
            )
            .await;
            put(
                &app,
                &format!("/api/v1/content/entries/{id}/authors"),
                json!({"author_ids": [writer]}),
            )
            .await;
            act(&app, &id, "publish").await;
            translated(&app, &id, "en", &format!("Post {index}"), &format!("post-{index}")).await;
        };
        let uris = [SITEMAP, FEED];
        let measure = async |expected: usize| {
            let mut counts = Vec::new();
            for uri in uris {
                // Lần đầu nạp cache cài đặt theo khách của core; đo lần sau.
                app.get(uri).send().await.unwrap();
                let (answer, statements) = app.statements(app.get(uri).send()).await;
                let answer = answer.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{uri}");
                let xml = answer.text();
                let items = xml.matches("<url>").count() + xml.matches("<entry>").count();
                assert_eq!(
                    items,
                    if uri == SITEMAP { expected * 2 + 1 } else { expected },
                    "{uri}: {xml}"
                );
                assert!(!statements.is_empty(), "{uri}: không đo được câu nào");
                counts.push(statements.len());
            }
            counts
        };
        for index in 0..2 {
            add(index).await;
        }
        let few = measure(2).await;
        for index in 2..20 {
            add(index).await;
        }
        let many = measure(20).await;
        assert_eq!(few, many, "số câu SQL tăng theo số bài (N+1)");
        // Sitemap: bốn câu của bài (mục, nhóm bản dịch, canonical, bản dịch đã đăng), rồi mỗi ngôn ngữ một câu thẻ và một
        // câu chuyên mục có bài, một câu tên của chúng, và một câu SEO của mọi chuyên mục / thẻ. Feed: một trang bài + phần kèm như `/public/entries`.
        assert!(many[0] <= 10, "sitemap chạy {} câu", many[0]);
        assert!(many[1] <= 6, "feed chạy {} câu", many[1]);
        println!("số câu SQL (sitemap, feed): {many:?}");
    })
    .await
    .unwrap();
}

/// Hai khách chung một database (và một khách database riêng), cùng slug, mỗi khách một địa chỉ website: sitemap và
/// feed của mỗi khách chỉ có bài và địa chỉ của chính nó; không route đọc nào lộ sang khách khác.
#[tokio::test]
async fn khach_khong_thay_nhau_qua_sitemap_va_feed() {
    TestDatabase::run(async |test| {
        let tenants = ["shared", "neighbour", "own"];
        let mut permissions = PUBLISHER.to_vec();
        permissions.push("kernel.settings.manage");
        let app = TestApp::builder(test)
            .tenant("shared")
            .tenant("neighbour")
            .tenant_dedicated("own")
            .user_in("shared", "token-shared", ADA, &permissions)
            .user_in("neighbour", "token-neighbour", ADA, &permissions)
            .user_in("own", "token-own", ADA, &permissions)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        for tenant in tenants {
            let token = format!("token-{tenant}");
            set(&app, &token, "content.site_url", &format!("https://{tenant}.example.com")).await;
            let body = json!({"kind": "post", "locale": "vi", "title": format!("LEAK-{tenant}"), "slug": "bai"});
            let answer = app.post("/api/v1/content/entries").token(&token).json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
            let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
            let uri = format!("/api/v1/content/entries/{id}/publish");
            let answer = app.post(&uri).token(&token).header("if-match", "*").send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        }
        for tenant in tenants {
            for uri in [SITEMAP, FEED] {
                let answer = app.get(uri).header("autoxide-tenant", tenant).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{tenant} {uri}");
                let xml = answer.text();
                assert!(xml.contains(&format!("https://{tenant}.example.com/bai-viet/bai")), "{tenant} {uri}: {xml}");
                assert_eq!(xml.matches("/bai-viet/bai").count(), 1, "{tenant} {uri}: {xml}");
                for other in tenants.iter().filter(|other| **other != tenant) {
                    assert!(!xml.contains(&format!("LEAK-{other}")), "{tenant} {uri}: {xml}");
                    assert!(!xml.contains(&format!("{other}.example.com")), "{tenant} {uri}: {xml}");
                }
            }
        }
        for owner in tenants {
            for other in tenants.iter().filter(|other| **other != owner) {
                let leaks = leak_check(&app, &format!("token-{other}"), &format!("LEAK-{owner}"), &[]).await.unwrap();
                assert_eq!(leaks, Vec::<String>::new());
            }
        }
    })
    .await
    .unwrap();
}
