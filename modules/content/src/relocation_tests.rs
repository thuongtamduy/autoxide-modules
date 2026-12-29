//! Tách một nhánh thành khách riêng và gộp hai khách THẬT (`TestApp::split_tenant` / `merge_tenant`, đúng đường máy chủ đi):
//! website của nhánh sang khách mới nguyên vẹn, phần còn lại không đổi, không bên nào thấy dữ liệu của bên kia; lịch đăng
//! vẫn chạy, bài bị ẩn vẫn bị ẩn; gộp không làm lộ, không ghi đè. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId};
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, relocation_violations};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{ALL, call, id, made, publish};
use crate::restrictions_public_tests::restrict;
use crate::schedules::Schedule;
use crate::schedules_tests::at;
use crate::support_tests::SqlQueries as _;

/// Người quản trị khách `acme`, khách `other` và khách mới tách ra.
const BOSS: u128 = 0xb055;
const TEMP: u128 = 0x7e4b;

/// Khách `acme`: gốc → Bắc → Cửa hàng; gốc → Nam. Khách `other` ở database riêng, một nút gốc.
pub(crate) struct World {
    pub(crate) app: TestApp,
    pub(crate) root: OrgId,
    pub(crate) north: OrgId,
    pub(crate) shop: OrgId,
    pub(crate) south: OrgId,
}

pub(crate) fn boss() -> Principal {
    let more = ["kernel.settings.manage", "files.upload", "files.share", "files.share_permanent"];
    let names = ALL.iter().chain(&more).map(|name| (*name).to_owned());
    Principal::new(Uuid::from_u128(BOSS), names)
}

impl World {
    pub(crate) async fn new(test: &TestDatabase) -> World {
        Self::with(test, false).await
    }

    /// `files`: kèm module `files` của core.
    pub(crate) async fn with(test: &TestDatabase, files: bool) -> World {
        let builder = TestApp::builder(test);
        let builder = if files { builder.module(autoxide_files::module()) } else { builder };
        Self::build(builder).await
    }

    pub(crate) async fn build(builder: TestAppBuilder<'_>) -> World {
        let app = builder
            .tenant("acme")
            .tenant_dedicated("other")
            .placement("spare")
            .placement("spare2")
            .principal_in("acme", "boss", boss())
            .principal_in("other", "other", boss())
            // Có đủ quyền ở `acme` nhưng không có tài khoản ở khách nào khác.
            .user_in("acme", "temp", TEMP, &ALL)
            .publish_users()
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let unit = || OrgId::from_uuid(Uuid::now_v7());
        let (north, shop, south) = (unit(), unit(), unit());
        let acme = app.tenant("acme").await.unwrap();
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, root, 8).await.unwrap();
        OrgTree::insert(&write, acme.id(), shop, north, 8).await.unwrap();
        OrgTree::insert(&write, acme.id(), south, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let other = app.tenant("other").await.unwrap();
        let write = autoxide_testkit::all_tenants(other.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, other.id()).await.unwrap();
        write.commit().await.unwrap();
        World { app, root, north, shop, south }
    }

    pub(crate) async fn split(&self) -> TenantContext {
        self.split_off(self.north, "north", "spare").await
    }

    /// Tách nút `unit` thành khách `acme-<who>`; `who`: người quản trị khách mới.
    pub(crate) async fn split_off(&self, unit: OrgId, who: &str, placement: &str) -> TenantContext {
        let slug = format!("acme-{who}");
        let moved = self.app.split_tenant("acme", unit, &slug, placement).await.unwrap();
        self.app.users().set(who, boss().in_tenant(moved.id()));
        moved
    }

    pub(crate) async fn tenant(&self, slug: &str) -> TenantContext {
        self.app.tenant(slug).await.unwrap()
    }

    /// `GET` thành công của `who`, trả cả thân.
    pub(crate) async fn get(&self, who: &str, uri: &str) -> Value {
        let (status, body) = call(&self.app, "GET", uri, who, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        body
    }

    /// Địa chỉ công khai `path` ở khách của `who`.
    pub(crate) async fn resolve(&self, who: &str, path: &str) -> (StatusCode, Value) {
        call(&self.app, "GET", &format!("/public/resolve?locale=vi&path={path}"), who, None).await
    }

    /// Đặt website theo nút của khách `who`.
    pub(crate) async fn sites(&self, who: &str, sites: Value) {
        let put = self.app.put("/api/v1/kernel/settings/content.sites").token(who);
        let answer = put.json(json!({"value": sites.to_string()})).send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
    }
}

/// Dữ liệu đủ loại của một website, mọi slug mang đuôi `tag`.
struct Website {
    /// Bài đang đăng, có bản nháp sửa dở, bản dịch, chuyên mục, thẻ, tác giả, SEO, phiên bản.
    post: String,
    /// Mọi địa chỉ quản trị phải đọc ra y như cũ sau khi dữ liệu đổi khách.
    uris: Vec<String>,
}

pub(crate) async fn put(app: &TestApp, who: &str, uri: &str, body: Value) {
    let (status, answer) = call(app, "PUT", uri, who, Some(body)).await;
    assert!(status.is_success(), "{uri}: {status} {answer}");
}

pub(crate) async fn draft(app: &TestApp, who: &str, org: Uuid, kind: &str, slug: &str) -> String {
    let body = json!({"kind": kind, "locale": "vi", "title": format!("Bài {slug}"), "slug": slug, "org_id": org});
    id(&made(app, "/entries", who, body).await)
}

pub(crate) async fn term(
    app: &TestApp,
    who: &str,
    org: Uuid,
    kind: &str,
    slug: &str,
    parent: Option<&str>,
) -> String {
    let mut body = json!({"kind": kind, "org_id": org, "translations": [{"locale": "vi", "name": format!("Tên {slug}"), "slug": slug}]});
    if let Some(parent) = parent {
        body["parent_id"] = json!(parent);
    }
    id(&made(app, "/terms", who, body).await)
}

impl Website {
    async fn build(app: &TestApp, who: &str, org: OrgId, tag: &str) -> Website {
        let org = org.as_uuid();
        let post = draft(app, who, org, "post", &format!("bai-{tag}")).await;
        let category = term(app, who, org, "category", &format!("muc-{tag}"), None).await;
        let child = term(app, who, org, "category", &format!("con-{tag}"), Some(&category)).await;
        let label = term(app, who, org, "tag", &format!("the-{tag}"), None).await;
        let author = json!({"name": format!("Tác giả {tag}"), "slug": format!("tac-gia-{tag}"), "org_id": org});
        let author = id(&made(app, "/authors", who, author).await);
        let seo = json!({"meta_title": format!("SEO mục {tag}"), "noindex": true});
        put(app, who, &format!("/terms/{child}/seo/vi"), seo).await;
        put(app, who, &format!("/entries/{post}/terms"), json!({"term_ids": [child, label]})).await;
        put(app, who, &format!("/entries/{post}/authors"), json!({"author_ids": [author]})).await;
        let seo = json!({"meta_title": format!("SEO {tag}"), "meta_description": "Mô tả", "canonical_url": "", "noindex": false});
        put(app, who, &format!("/entries/{post}/seo"), seo).await;
        publish(app, who, &post).await;
        let english =
            json!({"locale": "en", "title": format!("Post {tag}"), "slug": format!("post-{tag}")});
        let english = id(&made(app, &format!("/entries/{post}/translations"), who, english).await);
        publish(app, who, &english).await;
        // Địa chỉ đổi: chuyển hướng tự động; rồi sửa dở bản nháp.
        call(
            app,
            "PATCH",
            &format!("/entries/{post}"),
            who,
            Some(json!({"slug": format!("bai-moi-{tag}")})),
        )
        .await;
        publish(app, who, &post).await;
        call(app, "PATCH", &format!("/entries/{post}"), who, Some(json!({"title": "Đang sửa dở"})))
            .await;
        let parent = draft(app, who, org, "page", &format!("trang-{tag}")).await;
        publish(app, who, &parent).await;
        let page = json!({"kind": "page", "locale": "vi", "title": "Con", "slug": format!("duoi-{tag}"), "parent_id": parent, "org_id": org});
        let page = id(&made(app, "/entries", who, page).await);
        publish(app, who, &page).await;
        let redirect = json!({"from_path": format!("/cu-{tag}"), "to_url": format!("/trang-{tag}"), "org_id": org});
        let redirect = id(&made(app, "/redirects", who, redirect).await);
        let placement = json!({"key": "home.hero", "name": format!("Vị trí {tag}"), "org_id": org});
        made(app, "/placements", who, placement).await;
        let banner = format!("/placements/home.hero/banners?org_id={org}");
        let banner =
            id(&made(app, &banner, who, json!({"title": format!("Banner {tag}"), "locale": "vi"}))
                .await);
        let mut uris = vec![
            format!("/terms/{category}"),
            format!("/terms/{child}"),
            format!("/terms/{child}/seo"),
            format!("/terms/{label}"),
            format!("/authors/{author}"),
            format!("/redirects/{redirect}"),
            format!("/banners/{banner}"),
            format!("/placements/home.hero?org_id={org}"),
        ];
        for entry in [&post, &english, &parent, &page] {
            for part in [
                "",
                "/seo",
                "/terms",
                "/authors",
                "/ai",
                "/revisions",
                "/translations",
                "/schedules",
            ] {
                uris.push(format!("/entries/{entry}{part}"));
            }
        }
        Website { post, uris }
    }

    /// Mọi thứ người quản trị `who` đọc được về website này.
    async fn read(&self, world: &World, who: &str) -> Vec<(String, Value)> {
        let mut all = Vec::new();
        for uri in &self.uris {
            all.push((uri.clone(), world.get(who, uri).await));
        }
        all
    }

    /// `who` không thấy gì của website này.
    async fn assert_hidden(&self, world: &World, who: &str) {
        for uri in &self.uris {
            let (status, body) = call(&world.app, "GET", uri, who, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
        }
    }
}

/// Bảng của module có dữ liệu cấp khách, trừ hàng đợi.
const TABLES: [&str; 18] = [
    "content_entry",
    "content_published",
    "content_seo",
    "content_entry_ai",
    "content_revision",
    "content_schedule",
    "content_entry_term",
    "content_entry_author",
    "content_term",
    "content_term_text",
    "content_term_seo",
    "content_author",
    "content_author_erased",
    "content_split",
    "content_redirect",
    "content_placement",
    "content_banner",
    "content_restriction",
];

/// Số dòng từng bảng của khách `owner` ở database của `at`.
async fn counts(at: &TenantContext, owner: TenantId) -> Vec<(&'static str, i64)> {
    let read = autoxide_testkit::all_tenants(at.database()).read();
    let mut all = Vec::new();
    for table in TABLES {
        let rows = read
            .sql(&format!("SELECT COUNT(*) FROM {table} WHERE tenant_id = :owner"))
            .bind("owner", owner.as_uuid())
            .all::<(i64,)>()
            .await
            .unwrap();
        all.push((table, rows[0].0));
    }
    all
}

fn total(counts: &[(&str, i64)]) -> i64 {
    counts.iter().map(|(_, rows)| rows).sum()
}

#[tokio::test]
async fn khai_du_moi_bang() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        assert_eq!(relocation_violations(&world.app).await.unwrap(), Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Tách nhánh Bắc: website của nó (và của cửa hàng dưới nó) sang khách mới từng chữ một; gốc và Nam không đổi; hai khách không
/// thấy gì của nhau; không dòng nào mất, không dòng nào nằm lạc. Gộp về lại đúng như trước.
#[tokio::test]
async fn tach_giu_nguyen_website_roi_gop_ve_nhu_cu() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let north = Website::build(app, "boss", world.north, "bac").await;
        let shop = Website::build(app, "boss", world.shop, "tiem").await;
        let south = Website::build(app, "boss", world.south, "nam").await;
        let shared = Website::build(app, "boss", world.root, "chung").await;
        let acme = world.tenant("acme").await;
        let before = (north.read(&world, "boss").await, shop.read(&world, "boss").await);
        let staying = (south.read(&world, "boss").await, shared.read(&world, "boss").await);
        let rows = counts(&acme, acme.id()).await;
        world.sites("boss", json!({"bac": {"org_id": world.north.as_uuid()}})).await;
        let addresses =
            ["/bai-viet/bai-moi-bac", "/bai-viet/bai-bac", "/trang-bac/duoi-bac", "/cu-bac"];
        let mut shown = Vec::new();
        for path in addresses {
            shown.push(world.resolve("boss", &format!("{path}&site=bac")).await);
        }
        assert_eq!(shown[0].1["data"]["entry"]["categories"][0]["slug"], "con-bac");
        assert_eq!(shown[0].1["data"]["entry"]["authors"][0]["name"], "Tác giả bac");

        let moved = world.split().await;
        assert_eq!(north.read(&world, "north").await, before.0);
        assert_eq!(shop.read(&world, "north").await, before.1);
        assert_eq!((south.read(&world, "boss").await, shared.read(&world, "boss").await), staying);
        for website in [&north, &shop] {
            website.assert_hidden(&world, "boss").await;
        }
        for website in [&south, &shared] {
            website.assert_hidden(&world, "north").await;
        }
        // Người đọc: cùng địa chỉ, cùng nội dung, nay ở khách mới (website của cả khách); khách cũ không còn trả gì.
        for (path, before) in addresses.iter().zip(&shown) {
            assert_eq!(&world.resolve("north", path).await, before, "{path}");
            assert_eq!(world.resolve("boss", path).await.0, StatusCode::NOT_FOUND, "{path}");
        }
        let banners = world.get("north", "/public/placements/home.hero?locale=vi").await;
        assert_eq!(banners["data"]["banners"][0]["title"], "Banner bac", "{banners}");
        // Đếm dòng: đủ, không dòng nào mang khách kia.
        let (left, gone) = (counts(&acme, acme.id()).await, counts(&moved, moved.id()).await);
        for ((all, left), gone) in rows.iter().zip(&left).zip(&gone) {
            assert_eq!(all.1, left.1 + gone.1, "{}", all.0);
        }
        assert_eq!(total(&counts(&acme, moved.id()).await), 0);
        assert_eq!(total(&counts(&moved, acme.id()).await), 0);
        // Khách mới làm việc tiếp được: đăng bản sửa dở, dùng dòng khoá tự tạo.
        publish(app, "north", &north.post).await;
        term(app, "north", world.north.as_uuid(), "category", "muc-moi", None).await;

        let people = crate::people::People::offline();
        modules_common::people_check::parted(&people, (&acme, &moved), boss().user_id())
            .await
            .unwrap();

        let before = (north.read(&world, "north").await, shop.read(&world, "north").await);
        app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        assert_eq!((north.read(&world, "boss").await, shop.read(&world, "boss").await), before);
        assert_eq!((south.read(&world, "boss").await, shared.read(&world, "boss").await), staying);
        modules_common::people_check::joined(&people, &acme, boss().user_id()).await.unwrap();
    })
    .await
    .unwrap();
}

/// Chuyên mục và tác giả ở nút trên mà bài của nhánh dùng được chép sang khách mới, kèm các chuyên mục trên nó: trang của bài y như
/// trước. Thứ ở nút trên mà nhánh không dùng thì không sang. Hai bên sửa riêng; hai nhánh cùng dùng một chuyên mục tách được vào CÙNG
/// một database; gộp về thì khách nhận giữ bản của mình.
#[tokio::test]
async fn chuyen_muc_va_tac_gia_o_nut_tren_duoc_chep() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let (root, north, south) =
            (world.root.as_uuid(), world.north.as_uuid(), world.south.as_uuid());
        let top = term(app, "boss", root, "category", "bao", None).await;
        let news = term(app, "boss", root, "category", "tin", Some(&top)).await;
        let own = term(app, "boss", north, "category", "tin-bac", Some(&news)).await;
        let unused = term(app, "boss", root, "category", "khac", Some(&top)).await;
        let seo = json!({"meta_title": "SEO tin"});
        put(app, "boss", &format!("/terms/{news}/seo/vi"), seo).await;
        let author = async |name: &str, slug: &str| {
            let body = json!({"name": name, "slug": slug, "org_id": root});
            id(&made(app, "/authors", "boss", body).await)
        };
        let (editor, stranger) = (author("Toà soạn", "toa-soan").await, author("Lạ", "la").await);
        let mut posts = Vec::new();
        for (org, slug, terms) in
            [(north, "bai", json!([news, own])), (south, "bai-nam", json!([news]))]
        {
            let post = draft(app, "boss", org, "post", slug).await;
            put(app, "boss", &format!("/entries/{post}/terms"), json!({"term_ids": terms})).await;
            let authors = json!({"author_ids": [editor]});
            put(app, "boss", &format!("/entries/{post}/authors"), authors).await;
            publish(app, "boss", &post).await;
            posts.push(post);
        }
        let before = world.resolve("boss", "/bai-viet/bai").await;
        assert_eq!(before.1["data"]["entry"]["categories"].as_array().unwrap().len(), 2);
        let page = "/public/terms/category/tin?locale=vi";
        assert_eq!(world.get("boss", page).await["data"]["entries"].as_array().unwrap().len(), 2);

        let moved = world.split().await;
        assert_eq!(world.resolve("north", "/bai-viet/bai").await, before);
        // Cả nhánh cây: chuyên mục trên cùng có bài của mọi chuyên mục dưới nó.
        for slug in ["bao", "tin", "tin-bac"] {
            let page = format!("/public/terms/category/{slug}?locale=vi");
            let entries = world.get("north", &page).await["data"]["entries"].clone();
            assert_eq!(entries[0]["slug"], "bai", "{slug}: {entries}");
        }
        assert_eq!(world.get("north", page).await["data"]["term"]["seo"]["meta_title"], "SEO tin");
        for (copied, parent) in [(&top, Value::Null), (&news, json!(top)), (&own, json!(news))] {
            let term = world.get("north", &format!("/terms/{copied}")).await["data"].clone();
            assert_eq!(
                (&term["parent_id"], &term["org_id"]),
                (&parent, &json!(moved.id().as_uuid()))
            );
        }
        for uri in [format!("/terms/{unused}"), format!("/authors/{stranger}")] {
            assert_eq!(
                call(app, "GET", &uri, "north", None).await.0,
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
        let left = world.get("boss", page).await["data"].clone();
        assert_eq!(left["entries"].as_array().unwrap().len(), 1, "{left}");
        assert_eq!(left["entries"][0]["slug"], "bai-nam");

        // Mỗi bên sửa bản của mình.
        let renamed = json!({"name": "Toà soạn Bắc"});
        let (status, answer) =
            call(app, "PATCH", &format!("/authors/{editor}"), "north", Some(renamed)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let name = async |who: &str| {
            world.get(who, &format!("/authors/{editor}")).await["data"]["name"].clone()
        };
        assert_eq!(
            (name("north").await, name("boss").await),
            (json!("Toà soạn Bắc"), json!("Toà soạn"))
        );

        let second = app.split_tenant("acme", world.south, "acme-south", "spare").await.unwrap();
        app.users().set("south", boss().in_tenant(second.id()));
        let (_, found) = world.resolve("south", "/bai-viet/bai-nam").await;
        assert_eq!(found["data"]["entry"]["categories"][0]["slug"], "tin", "{found}");
        assert_eq!(found["data"]["entry"]["authors"][0]["name"], "Toà soạn");
        assert_eq!(name("north").await, "Toà soạn Bắc");

        // Cả hai bên sửa chữ, SEO, và cùng thêm một ngôn ngữ cho chuyên mục dùng chung: gộp vẫn chạy, giữ bản của khách nhận.
        for who in ["boss", "north"] {
            let texts = json!({"translations": [
                {"locale": "vi", "name": "Tin", "description": format!("Của {who}")},
                {"locale": "en", "name": format!("News {who}"), "slug": "news"},
            ]});
            let (status, answer) =
                call(app, "PATCH", &format!("/terms/{news}"), who, Some(texts)).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            for locale in ["vi", "en"] {
                let seo = json!({"meta_title": format!("SEO {who}")});
                put(app, who, &format!("/terms/{news}/seo/{locale}"), seo).await;
            }
        }
        app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        let (_, found) = world.resolve("boss", "/bai-viet/bai").await;
        assert_eq!(found["data"]["entry"]["categories"].as_array().unwrap().len(), 2, "{found}");
        assert_eq!(found["data"]["entry"]["authors"][0]["name"], "Toà soạn");
        let kept = world.get("boss", &format!("/terms/{news}")).await["data"].to_string();
        assert!(kept.contains("Của boss") && kept.contains("News boss"), "{kept}");
        assert!(!kept.contains("north"), "{kept}");
    })
    .await
    .unwrap();
}

/// Ảnh đi theo bản ghi: ảnh của bài, tác giả, banner của nhánh hiện ở khách mới và tải được; địa chỉ phát ra trước khi tách vẫn mở
/// được; ảnh hai bên cùng dùng thì mỗi bên một bản; ảnh đang bị đóng thì vẫn đóng. Lịch đăng một bài có ảnh chạy được.
#[tokio::test]
async fn anh_di_theo_ban_ghi() {
    TestDatabase::run(async |test| {
        let world = World::with(test, true).await;
        let app = &world.app;
        let (root, north) = (world.root.as_uuid(), world.north.as_uuid());
        let shown = async |name: &str| {
            let file = crate::seo_tests::upload(
                app,
                "boss",
                name,
                "image/png",
                &crate::images_tests::picture(600, 400),
            )
            .await;
            crate::images_tests::set_public(app, "boss", &file, true).await;
            file
        };
        let (inside, face, wide, both, bad, later) = (
            shown("than.png").await,
            shown("tac-gia.png").await,
            shown("banner.png").await,
            shown("chung.png").await,
            shown("vi-pham.png").await,
            shown("hen.png").await,
        );
        while app.run_jobs().await.unwrap() > 0 {}
        let editor = json!({"name": "Toà soạn", "slug": "toa-soan", "org_id": root, "photo_file_id": face});
        let editor = id(&made(app, "/authors", "boss", editor).await);
        let post = async |org: Uuid, slug: &str, image: &str| {
            let post = draft(app, "boss", org, "post", slug).await;
            crate::images_tests::set_body(app, "boss", &post, &[image]).await;
            put(app, "boss", &format!("/entries/{post}/seo"), json!({"featured_file_id": both})).await;
            let authors = json!({"author_ids": [editor]});
            put(app, "boss", &format!("/entries/{post}/authors"), authors).await;
            post
        };
        let live = post(north, "bai", &inside).await;
        let stays = post(world.south.as_uuid(), "o-lai", &both).await;
        let banned = post(north, "vi-pham", &bad).await;
        let waiting = post(north, "hen", &later).await;
        for entry in [&live, &stays, &banned] {
            publish(app, "boss", entry).await;
        }
        let bad_url = world.resolve("boss", "/bai-viet/vi-pham").await.1["data"]["entry"]["body_images"][0]["url"].clone();
        restrict(app, "boss", &banned).await;
        let when = json!({"action": "publish", "run_at": at(30)});
        made(app, &format!("/entries/{waiting}/schedules"), "boss", when).await;
        let placement = json!({"key": "home.hero", "name": "Đầu trang", "org_id": north});
        made(app, "/placements", "boss", placement).await;
        let banner = json!({"title": "Lớn", "locale": "vi", "image_file_id": wide});
        made(app, &format!("/placements/home.hero/banners?org_id={north}"), "boss", banner).await;
        let images = async |who: &str, slug: &str| {
            let (status, found) = world.resolve(who, &format!("/bai-viet/{slug}")).await;
            assert_eq!(status, StatusCode::OK, "{found}");
            let entry = &found["data"]["entry"];
            [&entry["body_images"][0], &entry["seo"]["featured_image"], &entry["authors"][0]["photo"]]
                .map(Clone::clone)
        };
        let loads = async |image: &Value| {
            let whole = image["url"].as_str().unwrap().to_owned();
            let sizes = image["sizes"].as_array().unwrap().iter();
            let mut all = vec![whole];
            all.extend(sizes.map(|size| size["url"].as_str().unwrap().to_owned()));
            assert!(all.len() > 1 && image["width"] == 600, "{image}");
            for url in all {
                let answer = app.get(&url).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK, "{url}");
            }
        };
        let before = images("boss", "bai").await;

        world.split().await;
        for image in images("north", "bai").await.iter().chain(&images("boss", "o-lai").await) {
            loads(image).await;
        }
        for image in &before {
            loads(image).await;
        }
        let banners = world.get("north", "/public/placements/home.hero?locale=vi").await;
        loads(&banners["data"]["banners"][0]["image"]).await;
        let closed = app.get(bad_url.as_str().unwrap()).send().await.unwrap();
        assert_eq!(closed.status_code(), StatusCode::NOT_FOUND);

        app.clock().advance(Duration::from_mins(31));
        while app.run_jobs().await.unwrap() > 0 {}
        loads(&images("north", "hen").await[0]).await;

        // Khách mới xoá bài của mình: ảnh dùng chung ở khách cũ không việc gì.
        let (status, answer) = call(app, "DELETE", &format!("/entries/{live}"), "north", None).await;
        assert!(status.is_success(), "{answer}");
        for image in images("boss", "o-lai").await {
            loads(&image).await;
        }
        app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        for image in images("boss", "o-lai").await.iter().chain(&images("boss", "hen").await) {
            loads(image).await;
        }
        assert_eq!(app.get(bad_url.as_str().unwrap()).send().await.unwrap().status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Lịch đăng / gỡ còn chờ chạy đúng giờ ở khách nhận, sau khi tách và sau khi gộp, đúng một lần; lịch của phần ở lại không đổi.
#[tokio::test]
async fn lich_cho_van_chay_sau_tach_va_gop() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let first = draft(app, "boss", world.north.as_uuid(), "post", "som").await;
        let second = draft(app, "boss", world.shop.as_uuid(), "post", "muon").await;
        let stays = draft(app, "boss", world.south.as_uuid(), "post", "o-lai").await;
        for (entry, minutes) in [(&first, 30), (&second, 150), (&stays, 30)] {
            let body = json!({"action": "publish", "run_at": at(minutes)});
            made(app, &format!("/entries/{entry}/schedules"), "boss", body).await;
        }
        let foreign = draft(app, "boss", world.north.as_uuid(), "post", "nguoi-la").await;
        let body = json!({"action": "publish", "run_at": at(30)});
        made(app, &format!("/entries/{foreign}/schedules"), "temp", body).await;
        world.split().await;
        assert_eq!(world.resolve("north", "/bai-viet/som").await.0, StatusCode::NOT_FOUND);
        app.clock().advance(Duration::from_mins(40));
        while app.run_jobs().await.unwrap() > 0 {}
        let ran = world.get("north", &format!("/entries/{first}/schedules")).await;
        assert_eq!(ran["data"][0]["status"], "done", "{ran}");
        assert_eq!(world.resolve("north", "/bai-viet/som").await.0, StatusCode::OK);
        // Người hẹn không có ở khách mới: lịch hỏng và nói vì sao, bài không tự lên.
        let failed = world.get("north", &format!("/entries/{foreign}/schedules")).await;
        let failed = (&failed["data"][0]["status"], &failed["data"][0]["error_code"]);
        assert_eq!(failed, (&json!("failed"), &json!("actor_revoked")));
        assert_eq!(world.resolve("north", "/bai-viet/nguoi-la").await.0, StatusCode::NOT_FOUND);
        assert_eq!(world.resolve("north", "/bai-viet/muon").await.0, StatusCode::NOT_FOUND);
        assert_eq!(world.resolve("boss", "/bai-viet/o-lai").await.0, StatusCode::OK);
        assert_eq!(world.resolve("boss", "/bai-viet/som").await.0, StatusCode::NOT_FOUND);
        // Đúng một lần: cả hai job của lịch (đúng giờ, dự phòng) chạy hết mà bài chỉ đăng một lần.
        app.clock().advance(Duration::from_mins(70));
        while app.run_jobs().await.unwrap() > 0 {}
        let saved = world.get("north", &format!("/entries/{first}/revisions")).await;
        let saved = saved["data"].as_array().unwrap().iter();
        assert_eq!(saved.filter(|one| one["reason"] == "published").count(), 1);

        app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        app.clock().advance(Duration::from_mins(90));
        while app.run_jobs().await.unwrap() > 0 {}
        assert_eq!(world.resolve("boss", "/bai-viet/muon").await.0, StatusCode::OK);
        let list = world.get("boss", &format!("/entries/{second}/schedules")).await;
        assert_eq!(
            (list["data"].as_array().unwrap().len(), &list["data"][0]["status"]),
            (1, &json!("done"))
        );
    })
    .await
    .unwrap();
}

/// Job lịch chạy ngay khi khách mới mở, trước cả event báo tách xong: bản chụp quyền còn mang khách cũ, nhưng lịch vẫn chạy bằng quyền
/// tài khoản đó đang có ở khách này.
#[tokio::test]
async fn lich_chay_bang_quyen_o_khach_nay() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let post = draft(app, "boss", world.north.as_uuid(), "post", "bai").await;
        let body = json!({"action": "publish", "run_at": at(30)});
        let schedule = made(app, &format!("/entries/{post}/schedules"), "boss", body).await;
        let schedule: Uuid = id(&schedule).parse().unwrap();
        let moved = world.split().await;
        let rows = moved.db().read_latest().find::<Schedule>().all().await.unwrap();
        let acme = world.tenant("acme").await.id().as_uuid().to_string();
        assert!(rows[0].requested_by.as_ref().unwrap().contains(&acme), "bản chụp của khách cũ");
        app.clock().advance(Duration::from_mins(40));
        crate::schedules_tests::service(app).run_schedule(&moved, schedule).await.unwrap();
        let list = world.get("north", &format!("/entries/{post}/schedules")).await;
        assert_eq!(list["data"][0]["status"], "done", "{list}");
    })
    .await
    .unwrap();
}

/// Bài bị ẩn vì lý do pháp lý vẫn 451 ở khách mới và sau khi gộp, sổ lệnh ẩn đi theo; bản nháp và bài lưu trữ không thành công khai.
#[tokio::test]
async fn bai_bi_an_va_ban_nhap_van_kin() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let north = world.north.as_uuid();
        let banned = draft(app, "boss", north, "post", "vi-pham").await;
        publish(app, "boss", &banned).await;
        let order = restrict(app, "boss", &banned).await;
        draft(app, "boss", north, "post", "nhap").await;
        let archived = draft(app, "boss", north, "post", "luu-tru").await;
        call(app, "POST", &format!("/entries/{archived}/archive"), "boss", None).await;
        let closed = async |who: &str| {
            let (status, body) = world.resolve(who, "/bai-viet/vi-pham").await;
            assert_eq!(status.as_u16(), 451, "{body}");
            for path in ["/bai-viet/nhap", "/bai-viet/luu-tru"] {
                assert_eq!(world.resolve(who, path).await.0, StatusCode::NOT_FOUND, "{path}");
            }
            let list = world.get(who, "/public/entries?locale=vi").await;
            assert_eq!(list["data"], json!([]), "{list}");
            let kept = world.get(who, &format!("/restrictions/{order}")).await;
            assert_eq!(kept["data"]["restriction"]["entry_id"], json!(banned), "{kept}");
            assert_eq!(kept["data"]["restriction"]["lifted_at"], Value::Null, "{kept}");
            let (status, body) =
                call(app, "POST", &format!("/entries/{banned}/publish"), who, None).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        };
        closed("boss").await;
        world.split().await;
        closed("north").await;
        assert_eq!(
            call(app, "GET", &format!("/restrictions/{order}"), "boss", None).await.0,
            StatusCode::NOT_FOUND
        );
        app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        closed("boss").await;
    })
    .await
    .unwrap();
}

/// Hai khách lập riêng, gộp lại: slug trùng thì lượt gộp KHÔNG chạy và nói bảng nào, hai khách còn nguyên; sửa xong thì gộp được dù
/// cả hai đều có dòng khoá, vị trí cùng khoá. Website của khách nhận không hiện bài của khách bị gộp.
#[tokio::test]
async fn gop_trung_slug_thi_dung_va_khong_ghi_de() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let own = Website::build(app, "boss", world.root, "nha").await;
        let theirs = Website::build(
            app,
            "other",
            OrgId::from_uuid(world.tenant("other").await.id().as_uuid()),
            "khach",
        )
        .await;
        let twin = draft(app, "boss", world.root.as_uuid(), "post", "trung").await;
        let clash =
            draft(app, "other", world.tenant("other").await.id().as_uuid(), "post", "trung").await;
        let secret =
            draft(app, "other", world.tenant("other").await.id().as_uuid(), "post", "bi-mat").await;
        let before = (own.read(&world, "boss").await, theirs.read(&world, "other").await);

        let refused = app.merge_tenant("other", "acme", world.south).await.unwrap_err().to_string();
        assert!(refused.contains("content_entry") && refused.contains("unique"), "{refused}");
        assert_eq!((own.read(&world, "boss").await, theirs.read(&world, "other").await), before);

        let body = json!({"slug": "trung-khach"});
        call(app, "PATCH", &format!("/entries/{clash}"), "other", Some(body)).await;
        world.sites("boss", json!({"nha": {"org_id": world.root.as_uuid()}})).await;
        app.merge_tenant("other", "acme", world.south).await.unwrap();
        assert_eq!(own.read(&world, "boss").await, before.0);
        assert_eq!(theirs.read(&world, "boss").await, before.1);
        world.get("boss", &format!("/entries/{twin}")).await;
        // Bài của khách bị gộp nằm ở nút Nam trở xuống: website ở gốc không thấy; bản nháp không ở đâu thấy.
        for path in ["/bai-viet/bai-moi-khach", "/trang-khach", "/cu-khach", "/bai-viet/bai-khach"]
        {
            let (status, body) = world.resolve("boss", &format!("{path}&site=nha")).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        }
        assert_eq!(world.resolve("boss", "/bai-viet/bi-mat").await.0, StatusCode::NOT_FOUND);
        world.get("boss", &format!("/entries/{secret}")).await;
        let banners = world.get("boss", "/public/placements/home.hero?locale=vi&site=nha").await;
        assert_eq!(banners["data"]["banners"][0]["title"], "Banner nha", "{banners}");
        // Người chỉ có quyền ở nút khác không thấy thêm gì.
        let grants = ALL.map(|name| (name.to_owned(), Grant::new(world.north, Scope::Subtree)));
        let acme = world.tenant("acme").await;
        let clerk = Principal::with_grants(Uuid::from_u128(7), grants);
        app.users().set("clerk", clerk.in_tenant(acme.id()));
        theirs.assert_hidden(&world, "clerk").await;
        assert_eq!(world.get("clerk", "/entries").await["data"], json!([]));
    })
    .await
    .unwrap();
}

/// Khách cũ còn khai website của nhánh đã tách (cài đặt không đi theo) mà đăng bài tiếp: sổ tiền tố không ghi dòng nào cho nút
/// không còn trong cây, nên gộp về không vướng dòng trùng. Địa chỉ dưới tiền tố cũ của nhánh vẫn chuyển hướng ở cả hai chặng.
#[tokio::test]
async fn tien_to_cu_di_theo_va_khong_chan_gop_ve() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let site = |prefix: &str| {
            json!({"bac": {"org_id": world.north.as_uuid(), "post_prefix": prefix},
                "la": {"org_id": Uuid::now_v7(), "post_prefix": "/la"}})
        };
        world.sites("boss", site("/goc-bep")).await;
        let post = draft(app, "boss", world.north.as_uuid(), "post", "bai").await;
        publish(app, "boss", &post).await;
        world.sites("boss", site("/am-thuc")).await;
        crate::support_tests::deliver(app).await;
        let (_, found) = world.resolve("boss", "/goc-bep/bai&site=bac").await;
        assert_eq!(found["data"]["redirect"]["href"], "/am-thuc/bai", "{found}");

        world.split().await;
        for old in ["/goc-bep/bai", "/am-thuc/bai"] {
            let (_, found) = world.resolve("north", old).await;
            assert_eq!(found["data"]["redirect"]["href"], "/bai-viet/bai", "{old}: {found}");
        }
        let stays = draft(app, "boss", world.south.as_uuid(), "post", "o-lai").await;
        publish(app, "boss", &stays).await;
        // Dòng ghi cho nhánh ở khách cũ sẽ trùng dòng đã đi theo nhánh: kế hoạch gộp báo `unique` và không chạy.
        app.merge_tenant("acme-north", "acme", world.root).await.unwrap();
        let (_, found) = world.resolve("boss", "/goc-bep/bai&site=bac").await;
        assert_eq!(found["data"]["redirect"]["href"], "/am-thuc/bai", "{found}");
    })
    .await
    .unwrap();
}
