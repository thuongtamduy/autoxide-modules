//! Ngôn ngữ theo từng website (`locales`, `default_locale` trong `content.sites`): endpoint công khai, sitemap, feed, hreflang,
//! banner, tiền tố ngôn ngữ. Chạy trên SQLite và PostgreSQL.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::api::{Content, SiteChoice, SiteScope};
use crate::org_public_tests::{fetch, fetch_json, set};
use crate::org_tests::{app, call, entry, id, made, publish};

/// Website `en`: chỉ tiếng Anh; `ja`: tiếng Nhật rồi tiếng Việt, mặc định tiếng Việt; `all`: không khai.
#[tokio::test]
async fn moi_website_ngon_ngu_cua_minh() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        set(&app, "content.site_url", "https://example.com").await;
        set(&app, "content.locales", "vi,en,ja").await;
        let org = tree.a.as_uuid();
        let sites = json!({
            "all": {"org_id": org},
            "en": {"org_id": org, "url": "https://en.example.com", "locales": ["en"]},
            "ja": {"org_id": org, "locales": ["ja", "vi"], "default_locale": "vi"},
        });
        set(&app, "content.sites", &sites.to_string()).await;
        let news = json!({"kind": "tag", "org_id": org, "translations": [
            {"locale": "vi", "name": "Tin", "slug": "tin"}, {"locale": "en", "name": "News", "slug": "news"},
        ]});
        let news = id(&made(&app, "/terms", "north", news).await);
        let bai = id(&entry(&app, "north", Some(tree.a), "post", "Bài", "bai").await);
        let mut all = vec![bai.clone()];
        for (locale, slug) in [("en", "post"), ("ja", "kiji")] {
            let body = json!({"locale": locale, "title": slug, "slug": slug});
            all.push(id(&made(&app, &format!("/entries/{bai}/translations"), "north", body).await));
        }
        for one in &all {
            let body = Some(json!({"term_ids": [news]}));
            call(&app, "PUT", &format!("/entries/{one}/terms"), "north", body).await;
            publish(&app, "north", one).await;
        }

        // Tiền tố ngôn ngữ theo ngôn ngữ mặc định của website.
        let href = async |query: &str| {
            let (status, found) = fetch_json(&app, &format!("/resolve?{query}")).await;
            match status {
                StatusCode::OK => found["data"]["entry"]["href"].clone(),
                _ => json!([status.as_u16(), found["code"]]),
            }
        };
        assert_eq!(href("site=all&path=/en/bai-viet/post").await, "/en/bai-viet/post");
        assert_eq!(href("site=en&path=/bai-viet/post").await, "/bai-viet/post");
        assert_eq!(href("site=ja&path=/ja/bai-viet/kiji").await, "/ja/bai-viet/kiji");
        // Không phục vụ: như không có, ở mọi cách hỏi; ngôn ngữ khách chưa bật thì vẫn là lỗi đầu vào.
        assert_eq!(href("site=en&path=/bai-viet/bai").await, json!([404, "content.public_not_found"]));
        let missing = json!([404, "content.public_locale_not_found"]);
        assert_eq!(href("site=en&locale=vi&path=/bai-viet/bai").await, missing);
        assert_eq!(href("site=en&locale=fr&path=/x").await, json!([400, "content.locale_not_allowed"]));
        for uri in [
            "/entries?locale=vi",
            "/terms/tag/tin?locale=vi",
            "/authors/ai-do?locale=vi",
            "/feed.xml?locale=vi",
            "/sitemap.xml?locale=vi",
            "/placements/home.hero?locale=vi",
        ] {
            let answer = app.get(&format!("/api/v1/content/public{uri}&site=en")).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{uri}: {}", answer.text());
            assert_eq!(answer.json()["code"], "content.public_locale_not_found", "{uri}");
            assert!(answer.header("cache-control").starts_with("public"), "{uri}: cache ngắn");
        }

        // Bản dịch, hreflang, sitemap: chỉ ngôn ngữ của website.
        let others = async |site: &str, path: &str| -> Vec<Value> {
            let (_, found) = fetch_json(&app, &format!("/resolve?site={site}&path={path}")).await;
            let all = found["data"]["entry"]["translations"].as_array().unwrap().iter();
            all.map(|one| one["href"].clone()).collect()
        };
        assert_eq!(others("all", "/bai-viet/bai").await, ["/en/bai-viet/post", "/ja/bai-viet/kiji"]);
        assert_eq!(others("ja", "/bai-viet/bai").await, ["/ja/bai-viet/kiji"]);
        assert_eq!(others("en", "/bai-viet/post").await, Vec::<Value>::new());
        let (_, sitemap) = fetch(&app, "/sitemap.xml?site=en").await;
        assert!(sitemap.contains("<loc>https://en.example.com/bai-viet/post</loc>"), "{sitemap}");
        assert!(!sitemap.contains("/bai<") && !sitemap.contains("hreflang"), "{sitemap}");
        let (_, sitemap) = fetch(&app, "/sitemap.xml?site=ja").await;
        assert!(sitemap.contains("https://example.com/ja/bai-viet/kiji"), "{sitemap}");
        assert!(!sitemap.contains("/post"), "{sitemap}");
        let (_, feed) = fetch(&app, "/feed.xml?site=en&locale=en").await;
        assert!(feed.contains("https://en.example.com/bai-viet/post"), "{feed}");

        // Module khác (menu, bình luận) nhận cùng luật.
        let content = app.api::<dyn Content>().unwrap();
        let site = content.site(&app.default_tenant(), SiteChoice::Key("en")).await.unwrap();
        let SiteScope::Units(site) = site else { panic!("có website `en`") };
        assert!(site.addresses.serves("en") && !site.addresses.serves("vi"));
        assert_eq!(site.addresses.default_locale, "en");

        // Khách tắt tiếng Anh: website chỉ có tiếng Anh theo khách, không mất trắng; quản trị thấy vì sao.
        set(&app, "content.locales", "vi,ja").await;
        assert_eq!(href("site=en&path=/bai-viet/bai").await, "/bai-viet/bai");
        let (_, seen) = call(&app, "GET", "/addresses", "north", None).await;
        let english = seen["data"]["websites"].as_array().unwrap().iter();
        let english = english.clone().find(|one| one["site"] == "en").unwrap();
        assert_eq!(english["problems"][0]["code"], "content.site_locale_not_enabled", "{seen}");
        assert_eq!(english["locales"], json!(["vi", "ja"]));
    })
    .await
    .unwrap();
}

/// Thử trước ngôn ngữ của một website; khai sai thì core từ chối ngay lúc lưu.
#[tokio::test]
async fn khai_ngon_ngu_sai_bao_loi_ro() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let org = tree.a.as_uuid();
        let sites = json!({"a": {"org_id": org, "locales": ["en", "vi"]}});
        set(&app, "content.sites", &sites.to_string()).await;
        let check = async |body: Value| {
            let (status, answer) = call(&app, "POST", "/addresses/check", "boss", Some(body)).await;
            (status.as_u16(), answer)
        };
        let (status, fine) = check(json!({"site": "a", "default_locale": "vi"})).await;
        assert_eq!(status, 200, "{fine}");
        assert_eq!(
            fine["data"]["locales"],
            json!(["en", "vi"]),
            "trường không gửi giữ như đang đặt"
        );
        assert_eq!(fine["data"]["default_locale"], "vi");
        for (body, code) in [
            (json!({"site": "a", "locales": ["en", "ja"]}), "content.site_locale_not_enabled"),
            (json!({"site": "a", "locales": ["vi"], "default_locale": "en"}), "validation_failed"),
            (json!({"site": "a", "locales": []}), "validation_failed"),
            (json!({"locales": ["vi"]}), "validation_failed"),
        ] {
            let (status, answer) = check(body.clone()).await;
            assert_eq!((status, &answer["code"]), (422, &json!(code)), "{body}: {answer}");
        }
        for wrong in [json!({"locales": "vi"}), json!({"locales": ["vi"], "default_locale": "en"})]
        {
            let mut site = json!({"org_id": org});
            site.as_object_mut().unwrap().extend(wrong.as_object().unwrap().clone());
            let body = json!({"value": json!({"a": site}).to_string()});
            let uri = "/api/v1/kernel/settings/content.sites";
            let answer = app.put(uri).token("boss").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
        }

        // Lưu thẳng: cùng lỗi với thử trước, và ngôn ngữ mặc định của khách không ra ngoài danh sách được.
        let save = async |name: &str, value: &str| {
            let uri = format!("/api/v1/kernel/settings/{name}");
            let put = app.put(&uri).token("boss").json(json!({"value": value}));
            let answer = put.send().await.unwrap();
            let status = answer.status_code().as_u16();
            (status, if status < 300 { Value::Null } else { answer.json()["code"].clone() })
        };
        let japanese = json!({"a": {"org_id": org, "locales": ["en", "ja"]}}).to_string();
        let refused = (422, json!("content.site_locale_not_enabled"));
        assert_eq!(save("content.sites", &japanese).await, refused);
        let refused = (422, json!("validation_failed"));
        assert_eq!(save("content.default_locale", "ja").await, refused);
        assert_eq!(save("content.default_locale", "vi").await.0, 200);
        assert_eq!(save("content.locales", "en").await, refused);
        assert_eq!(save("content.default_locale", "en").await.0, 200);
        assert_eq!(save("content.locales", "en").await.0, 200);
        assert_eq!(save("content.default_locale", "vi").await, refused);
    })
    .await
    .unwrap();
}
