//! Khai trường cho bộ quét nội dung: đủ mọi trường nhập thật, và mọi trường khai là quét đều nạp ra được.

use autoxide_kernel::unstable::content::Want;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use crate::tests::images::{PNG, app as with_files, set_public, upload};
use crate::tests::{app, id, ok, pan};

#[tokio::test]
async fn khai_du_moi_truong_nhap() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        assert_eq!(app.undeclared_content("catalog"), Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nap_du_moi_truong_da_khai() {
    TestDatabase::run(async |test| {
        let app = with_files(test).await;
        let image = upload(&app, "ada", "image/png", PNG).await;
        set_public(&app, &image, true).await;
        let names = |name: &str| json!({"vi": name});
        for body in [
            json!({"kind": "text", "code": "chat-lieu", "names": names("Chất liệu")}),
            json!({"kind": "number", "code": "do-day", "names": names("Độ dày"), "units": names("mm")}),
            json!({"kind": "choice", "code": "bep", "names": names("Bếp"),
                "choices": [{"code": "tu", "names": names("Từ")}]}),
        ] {
            ok(&app, "POST", "/attributes", Some(body)).await;
        }
        let product = id(&ok(&app, "POST", "/products", Some(pan())).await);
        let uri = format!("/products/{product}");
        let seo = json!({"meta_title": "SEO tên", "meta_description": "SEO mô tả"});
        let warranty = json!({"covered": true, "term": {"value": 12, "unit": "month"}, "translations": [
            {"locale": "vi", "place": "Tại cửa hàng", "conditions": "Lỗi đúc", "exclusions": "Rơi vỡ"}
        ]});
        for (method, uri, body) in [
            ("PUT", format!("{uri}/seo/vi"), seo.clone()),
            ("PATCH", format!("{uri}/attributes"), json!({"values": {"chat-lieu": names("Gang đúc"), "bep": "tu"}})),
            ("PUT", format!("{uri}/warranty"), warranty),
            ("PUT", format!("{uri}/images"), json!({"file_ids": [image]})),
            ("PUT", format!("{uri}/images/{image}/alts"), json!({"alts": names("Ảnh chảo")})),
        ] {
            ok(&app, method, &uri, Some(body)).await;
        }
        let category = json!({"translations": [{"locale": "vi", "name": "Bếp", "description": "Đồ bếp"}]});
        let category = id(&ok(&app, "POST", "/categories", Some(category)).await);
        ok(&app, "PUT", &format!("/categories/{category}/seo/vi"), Some(seo)).await;
        let picture = json!({"file_id": image, "alts": names("Ảnh bếp")});
        ok(&app, "PUT", &format!("/categories/{category}/image"), Some(picture)).await;
        let brand = id(&ok(&app, "POST", "/brands", Some(json!({"name": "Hãng A"}))).await);
        ok(&app, "PUT", &format!("/brands/{brand}/logo"), Some(json!({"file_id": image}))).await;
        let collection = json!({"product_ids": [product], "translations": [
            {"locale": "vi", "name": "Tết", "description": "Quà Tết", "meta_title": "Bộ Tết", "meta_description": "Mua Tết"}
        ]});
        ok(&app, "POST", "/collections", Some(collection)).await;

        let tenant = app.default_tenant();
        let missing = app.unloaded_content(&tenant, "catalog").await.unwrap();
        assert_eq!(missing, Vec::<String>::new());
        let contents = app.modules().contents();
        let product = Uuid::try_parse(&product).unwrap();
        let load = async |want| contents.load(&tenant, "catalog.product", &[product], want).await.unwrap();
        let products = load(Want::TextsAndPictures).await;
        assert_eq!((products[0].title.as_str(), products[0].public), ("Chảo gang", false));
        // Cả giá trị của tuỳ chọn, và mọi ngôn ngữ.
        let texts: Vec<&str> = products[0].texts.iter().map(|text| text.text.as_str()).collect();
        for expected in ["Cast iron pan", "Đúc nguyên khối", "28 cm", "Gang đúc", "Rơi vỡ", "Ảnh chảo", "CG26"] {
            assert!(texts.contains(&expected), "{expected}: {texts:?}");
        }
        // Chỉ cần chữ thì không nạp ảnh.
        let only = load(Want::Texts).await;
        assert!(only[0].pictures.is_empty());

        // Thùng rác: không nạp ra nữa, nên mục cần xem lại của nó đóng.
        ok(&app, "DELETE", &format!("/products/{product}"), None).await;
        assert_eq!(load(Want::Texts).await, Vec::new());
    })
    .await
    .unwrap();
}

/// Event của module, phần test cần đọc.
#[derive(autoxide_kernel::db::Record, Clone, Debug)]
#[record(table = "catalog_events", scope = tenant)]
struct Told {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: autoxide_kernel::db::TenantKey,
    name: String,
    subject: Option<String>,
}

/// Mỗi lần bản ghi đổi giữa công khai và không, một event mà bộ quét nghe phải nói tới đúng bản ghi đó: thứ chưa công khai không được gửi ra ngoài,
/// nên thiếu event lúc nó thành công khai thì không ai xem nó nữa.
#[tokio::test]
async fn doi_cong_khai_thi_bo_quet_duoc_bao() {
    use crate::restrictions::tests::{lift, restrict};
    use autoxide_kernel::db::Queries as _;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let contents = app.modules().contents();
        let product = id(&ok(&app, "POST", "/products", Some(pan())).await);
        let category = json!({"translations": [{"locale": "vi", "name": "Bếp"}]});
        let category = id(&ok(&app, "POST", "/categories", Some(category)).await);
        let state = async |kind: &str, record: &str| {
            let ids = [Uuid::try_parse(record).unwrap()];
            let public = contents.load(&tenant, kind, &ids, Want::Texts).await.unwrap()[0].public;
            let heard = contents.kind(kind).unwrap().changed();
            let told = tenant.db().read_latest().find::<Told>().all().await.unwrap();
            let subject = Some(format!("{kind}:{record}"));
            let about = |row: &&Told| row.subject == subject && heard.contains(&row.name.as_str());
            (public, told.iter().filter(about).count())
        };
        let order = || json!({"source": "self_found", "reason": "other", "basis": "x"});
        let (kind, uri) = ("catalog.product", format!("/products/{product}"));
        let mut before = state(kind, &product).await;
        assert!(!before.0);
        let mut turned = async |step: &str, kind: &str, record: &str, public: bool| {
            let after = state(kind, record).await;
            assert_eq!(after.0, public, "{step}");
            assert!(after.1 > before.1, "{step}: không event nào báo {kind} vừa đổi");
            before = after;
        };
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        turned("mở bán", kind, &product, true).await;
        let hidden = restrict(&app, &uri, order()).await;
        turned("ẩn", kind, &product, false).await;
        lift(&app, &hidden).await;
        turned("thôi ẩn", kind, &product, true).await;
        ok(&app, "POST", &format!("{uri}/stop-selling"), None).await;
        turned("ngừng bán", kind, &product, false).await;

        let (kind, uri) = ("catalog.category", format!("/categories/{category}"));
        let start = state(kind, &category).await;
        assert!(start.0);
        let hidden = restrict(&app, &uri, order()).await;
        let then = state(kind, &category).await;
        assert!(!then.0 && then.1 > start.1, "ẩn danh mục");
        lift(&app, &hidden).await;
        let last = state(kind, &category).await;
        assert!(last.0 && last.1 > then.1, "thôi ẩn danh mục");
    })
    .await
    .unwrap();
}

/// Công khai là website ĐANG hiện: danh mục cha ẩn, bộ sưu tập chưa tới ngày hay đã hết hạn, thuộc tính không hiện thì không.
#[tokio::test]
async fn chi_thu_website_dang_hien_la_cong_khai() {
    use autoxide_kernel::time::{Duration, Timestamp};
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let contents = app.modules().contents();
        let load = async |kind: &str, record: &str| {
            let ids = [Uuid::try_parse(record).unwrap()];
            contents.load(&tenant, kind, &ids, Want::Texts).await.unwrap().remove(0)
        };
        let names = |name: &str| json!([{"locale": "vi", "name": name}]);
        let parent = json!({"translations": names("Cha")});
        let parent = id(&ok(&app, "POST", "/categories", Some(parent)).await);
        let child = json!({"translations": names("Con"), "parent_id": parent});
        let child = id(&ok(&app, "POST", "/categories", Some(child)).await);
        assert!(load("catalog.category", &child).await.public);
        let hide = Some(json!({"visible": false}));
        ok(&app, "PATCH", &format!("/categories/{parent}"), hide).await;
        assert!(!load("catalog.category", &child).await.public);

        let (past, later) =
            (Timestamp::now() - Duration::from_days(1), Timestamp::now() + Duration::from_days(1));
        for (starts, ends, public) in [
            (None, None, true),
            (Some(past), Some(later), true),
            (Some(later), None, false),
            (Some(past - Duration::from_days(1)), Some(past), false),
        ] {
            let set = json!({"translations": names("Tết"), "starts_at": starts, "ends_at": ends});
            let set = id(&ok(&app, "POST", "/collections", Some(set)).await);
            assert_eq!(
                load("catalog.collection", &set).await.public,
                public,
                "{starts:?} {ends:?}"
            );
        }

        let mut values = serde_json::Map::new();
        for (code, visible) in [("hien", true), ("noi-bo", false)] {
            let body =
                json!({"kind": "text", "code": code, "names": {"vi": code}, "visible": visible});
            ok(&app, "POST", "/attributes", Some(body)).await;
            values.insert(code.to_owned(), json!({"vi": format!("chữ {code}")}));
        }
        let product = id(&ok(&app, "POST", "/products", Some(pan())).await);
        let uri = format!("/products/{product}/attributes");
        ok(&app, "PATCH", &uri, Some(json!({"values": values}))).await;
        let mut texts: Vec<_> = load("catalog.product", &product).await.texts;
        texts.retain(|text| text.field == "attributes");
        let mut found: Vec<_> = texts.into_iter().map(|text| (text.text, text.public)).collect();
        found.sort();
        assert_eq!(found, [("chữ hien".to_owned(), true), ("chữ noi-bo".to_owned(), false)]);
    })
    .await
    .unwrap();
}

/// Đo, không phải kiểm: `cargo test -p catalog --lib -- --ignored --nocapture do_toc_do_quet`. In thời gian quét lại `HANG` sản phẩm có sẵn
/// (mặc định 30.000), và thời gian lưu một sản phẩm khi có và không có module `moderation`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "đo tốc độ"]
async fn do_toc_do_quet() {
    use crate::entity::{Product, ProductText};
    use autoxide_kernel::db::{Queries as _, TenantKey};
    use std::time::Instant;

    const HANG: usize = 30_000;
    TestDatabase::run(async |test| {
        let mut ada = crate::tests::ALL.to_vec();
        ada.extend(["moderation.read", "moderation.manage"]);
        let build = |with: bool| {
            let builder = autoxide_testkit::TestApp::builder(test)
                .user("ada", 0xada, &ada)
                .setting("APP_CATALOG_LAW_PACK", "none")
                .module(content::module())
                .module(crate::module());
            if with { builder.module(::moderation::module()) } else { builder }
        };
        let app = build(true).build().await.unwrap();
        let tenant = app.default_tenant();
        let sample = id(&ok(&app, "POST", "/products", Some(pan())).await);
        let sample = Uuid::try_parse(&sample).unwrap();
        let read = tenant.db().read_latest();
        let product = read.find::<Product>().filter(Product::ID.eq(sample)).one().await.unwrap();
        let text = read.find::<ProductText>().filter(ProductText::PRODUCT_ID.eq(sample));
        let (product, text) = (product.unwrap(), text.all().await.unwrap().remove(0));
        // Mô tả khoảng 1.000 ký tự, như một trang hàng thật; cứ 100 hàng có một hàng khớp.
        let about = "Chảo gang đúc nguyên khối, giữ nhiệt tốt, dùng được trên mọi loại bếp. ".repeat(14);
        for part in 0..HANG / 1_000 {
            let (mut products, mut texts) = (Vec::new(), Vec::new());
            for n in 0..1_000 {
                let at = Uuid::now_v7();
                products.push(Product { id: at, options: "[]".to_owned(), ..product.clone() });
                let word = if n % 100 == 0 { "Thuốc lá điện tử." } else { "" };
                texts.push(ProductText {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    product_id: at,
                    slug: format!("hang-{part}-{n}"),
                    description: format!("{about}{word}"),
                    ..text.clone()
                });
            }
            let write = tenant.db().begin_write().await.unwrap();
            write.insert_many(products).exec().await.unwrap();
            write.insert_many(texts).exec().await.unwrap();
            write.commit().await.unwrap();
        }
        let run = app.post("/api/v1/moderation/rescans").token("ada").send().await.unwrap();
        assert!(run.status_code().is_success(), "{}", run.text());
        let started = Instant::now();
        while app.run_jobs().await.unwrap() > 0 {}
        let runs = app.get("/api/v1/moderation/rescans").token("ada").send().await.unwrap().json();
        println!("quét lại {HANG} hàng: {:?}, {}", started.elapsed(), runs["data"][0]["status"]);
        let listing = Instant::now();
        let page = app.get("/api/v1/moderation/items?limit=50&count=true").token("ada");
        let page = page.send().await.unwrap().json();
        println!("danh sách 50 / {}: {:?}", page["pagination"]["total"], listing.elapsed());

        // Lưu xen kẽ ở hai chương trình chung một database: chỉ khác nhau module `moderation`.
        let plain = build(false).build().await.unwrap();
        let mut times: [Vec<u128>; 2] = [Vec::new(), Vec::new()];
        for n in 0..400 {
            // Mỗi lần một nội dung khác (lưu lại đúng chữ cũ thì gần như không ghi gì), đảo thứ tự để không bên nào luôn chạy sau.
            let which = (n + n / 2) % 2;
            let app = if which == 1 { &app } else { &plain };
            let words = json!([{"locale": "vi", "name": format!("Chảo {n}"), "description": format!("{about}{n}")}]);
            let started = Instant::now();
            ok(app, "PATCH", &format!("/products/{sample}"), Some(json!({"translations": words}))).await;
            times[which].push(started.elapsed().as_micros());
        }
        for (what, times) in ["không có", "có"].iter().zip(&mut times) {
            times.sort_unstable();
            println!("lưu một hàng, {what} moderation: giữa {} µs, p95 {} µs (n = {})", times[times.len() / 2], times[times.len() * 95 / 100], times.len());
        }
        let started = Instant::now();
        let mut events = 0;
        loop {
            let done = app.deliver_events().await.unwrap();
            if done == 0 {
                break;
            }
            events += done;
        }
        println!("giao {events} event (mọi module): {:?}", started.elapsed());
    })
    .await
    .unwrap();
}
