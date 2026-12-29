//! Trạng thái công khai mà bộ quét nhận được là điều website đang hiện, tính cả ngày hiện, danh mục cha, lệnh ẩn, thuộc tính và luật cấm trưng bày.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::content::{ContentRecord, Want};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::restrictions::tests::restrict;
use crate::rules::tests::{World, tobacco_banned};
use crate::tests::{ALL, id, ok, pan};

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .user("ada", 0xada, &ALL)
        .user("sam", 0x5a3, &["kernel.settings.manage"])
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .module(::moderation::module())
        .build()
        .await
        .unwrap()
}

async fn load(app: &TestApp, kind: &str, id: &str) -> ContentRecord {
    let contents = app.modules().contents();
    let ids = [Uuid::try_parse(id).unwrap()];
    let found = contents.load(&app.default_tenant(), kind, &ids, Want::TextsAndPictures).await;
    found.unwrap().remove(0)
}

async fn public(app: &TestApp, kind: &str, id: &str) -> bool {
    load(app, kind, id).await.public
}

fn names(name: &str) -> Value {
    json!([{"locale": "vi", "name": name}])
}

/// Danh mục cha và danh mục con của nó.
async fn family(app: &TestApp) -> (String, String) {
    let parent = json!({"translations": names("Cha")});
    let parent = id(&ok(app, "POST", "/categories", Some(parent)).await);
    let child = json!({"translations": names("Con"), "parent_id": parent});
    let child = id(&ok(app, "POST", "/categories", Some(child)).await);
    assert!(public(app, "catalog.category", &child).await);
    (parent, child)
}

#[tokio::test]
async fn danh_muc_duoi_danh_muc_dang_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (parent, child) = family(&app).await;
        let hide = Some(json!({"visible": false}));
        ok(&app, "PATCH", &format!("/categories/{parent}"), hide).await;
        assert!(!public(&app, "catalog.category", &child).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn danh_muc_duoi_danh_muc_co_lenh_an() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (parent, child) = family(&app).await;
        let order = json!({"source": "self_found", "reason": "other", "basis": "x"});
        restrict(&app, &format!("/categories/{parent}"), order).await;
        assert!(!public(&app, "catalog.category", &child).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_suu_tap_theo_ngay_hien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let day = Duration::from_days(1);
        let (past, later) = (Timestamp::now() - day, Timestamp::now() + day);
        for (at, (starts, ends, expected)) in [
            (None, None, true),
            (Some(past), Some(later), true),
            (Some(later), None, false),
            (Some(past - day), Some(past), false),
        ]
        .into_iter()
        .enumerate()
        {
            let set = json!({"translations": names(&format!("Tết {at}")), "starts_at": starts, "ends_at": ends});
            let set = id(&ok(&app, "POST", "/collections", Some(set)).await);
            let found = public(&app, "catalog.collection", &set).await;
            assert_eq!(found, expected, "{starts:?} {ends:?}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gia_tri_cua_thuoc_tinh_khong_hien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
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
        let mut texts = load(&app, "catalog.product", &product).await.texts;
        texts.retain(|text| text.field == "attributes");
        let mut found: Vec<_> = texts.into_iter().map(|text| (text.text, text.public)).collect();
        found.sort();
        assert_eq!(found, [("chữ hien".to_owned(), true), ("chữ noi-bo".to_owned(), false)]);
    })
    .await
    .unwrap();
}

/// Thuộc tính mà chưa hàng đang bán nào mang thì không ở đâu trên website; lựa chọn chưa hàng nào chọn cũng vậy.
#[tokio::test]
async fn thuoc_tinh_chua_ai_dung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let choices = json!([{"code": "gang", "names": {"vi": "Gang"}}, {"code": "thep", "names": {"vi": "Thép"}}]);
        let body = json!({"kind": "choices", "code": "chat", "names": {"vi": "Chất liệu"}, "visible": true, "choices": choices});
        let attribute = id(&ok(&app, "POST", "/attributes", Some(body)).await);
        let made = id(&ok(&app, "POST", "/products", Some(pan())).await);
        let uri = format!("/products/{made}");
        let values = json!({"values": {"chat": ["gang"]}});
        ok(&app, "PATCH", &format!("{uri}/attributes"), Some(values)).await;
        assert!(!public(&app, "catalog.attribute", &attribute).await, "hàng còn là nháp");
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let record = load(&app, "catalog.attribute", &attribute).await;
        assert!(record.public);
        let texts = record.texts.into_iter().map(|text| (text.text, text.public));
        let mut texts: Vec<_> = texts.collect();
        texts.sort();
        assert_eq!(texts, pairs(&[("Chất liệu", true), ("Gang", true), ("Thép", false)]));
    })
    .await
    .unwrap();
}

/// Nhóm hàng mà luật cấm trưng bày: từ ngày cấm, hàng và danh mục của nó không còn trang nào, trước cả khi có job ngừng bán.
#[tokio::test]
async fn hang_luat_cam_trung_bay() {
    TestDatabase::run(async |test| {
        let world =
            World::before_tobacco_ban_with(test, |builder| builder.module(::moderation::module()))
                .await;
        let app = &world.app;
        let tobacco = world.grouped("Thuốc lá", &["label-08"]).await;
        let made = world.draft("Bao", &[&tobacco]).await;
        let lacking = world.blocked(&made).await;
        let label = lacking
            .iter()
            .filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&made, &label.collect::<Vec<_>>()).await;
        world.open(&made).await;
        // Combo có một món là hàng đó cũng vậy.
        let gift = world.draft("Hộp quà", &[]).await;
        let slot = format!("/products/{}", id(&gift));
        ok(app, "PATCH", &slot, Some(json!({"kind": "bundle"}))).await;
        let parts = json!({"components": [{"variant_id": made["variants"][0]["id"]}]});
        let slot = format!("{slot}/variants/{}/components", id(&gift["variants"][0]));
        ok(app, "PUT", &slot, Some(parts)).await;
        ok(app, "POST", &format!("/products/{}/put-on-sale", id(&gift)), None).await;
        // Danh mục dùng chung mà chỉ một nhánh xếp vào nhóm này: website của nhánh đó không hiện nó.
        let shared = crate::tests::categories::category(app, "Phụ kiện", None).await;
        let of_branch = json!({"groups": ["label-08"], "org_id": world.tree.a.as_uuid()});
        ok(app, "PUT", &format!("/categories/{shared}/rule-groups"), Some(of_branch)).await;
        let all = async || {
            [
                public(app, "catalog.category", &tobacco).await,
                public(app, "catalog.category", &shared).await,
                public(app, "catalog.product", &id(&made)).await,
                public(app, "catalog.product", &id(&gift)).await,
            ]
        };
        assert_eq!(all().await, [true; 4]);
        world.go(tobacco_banned());
        assert_eq!(all().await, [false; 4]);
    })
    .await
    .unwrap();
}

/// Lựa chọn của thuộc tính mà chỉ hàng đang ẩn mang: website không hiện nó ở đâu, nên không phải nội dung công khai.
#[tokio::test]
async fn lua_chon_chi_cua_hang_dang_an() {
    TestDatabase::run(async |test| {
        let world =
            World::before_tobacco_ban_with(test, |builder| builder.module(::moderation::module()))
                .await;
        let app = &world.app;
        let choices = json!([{"code": "gang", "names": {"vi": "Gang"}}, {"code": "thep", "names": {"vi": "Thép"}},
            {"code": "nhom", "names": {"vi": "Nhôm"}}]);
        let body = json!({"kind": "choices", "code": "chat", "names": {"vi": "Chất liệu"}, "visible": true, "choices": choices});
        let attribute = id(&ok(app, "POST", "/attributes", Some(body)).await);
        let tobacco = world.grouped("Thuốc lá", &["label-08"]).await;
        let banned = world.draft("Bao", &[&tobacco]).await;
        let lacking = world.blocked(&banned).await;
        let label = lacking
            .iter()
            .filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&banned, &label.collect::<Vec<_>>()).await;
        let usual = world.grouped("Đồ bếp", &["label-other"]).await;
        let ordered = world.draft("Nồi", &[&usual]).await;
        let plain = world.draft("Chảo", &[&usual]).await;
        for (made, choice) in [(&banned, "gang"), (&ordered, "thep"), (&plain, "nhom")] {
            let uri = format!("/products/{}/attributes", id(made));
            ok(app, "PATCH", &uri, Some(json!({"values": {"chat": [choice]}}))).await;
            world.open(made).await;
        }
        let shown = async || {
            let texts = load(app, "catalog.attribute", &attribute).await.texts.into_iter();
            let mut texts: Vec<_> = texts.map(|text| (text.text, text.public)).collect();
            texts.sort();
            texts
        };
        let state = |gang: bool, thep: bool| {
            let mut all =
                pairs(&[("Chất liệu", true), ("Gang", gang), ("Nhôm", true), ("Thép", thep)]);
            all.sort();
            all
        };
        assert_eq!(shown().await, state(true, true));
        let order = json!({"source": "self_found", "reason": "other", "basis": "x"});
        restrict(app, &format!("/products/{}", id(&ordered)), order).await;
        assert_eq!(shown().await, state(true, false), "có lệnh ẩn");
        world.go(tobacco_banned());
        assert_eq!(shown().await, state(false, false), "luật cấm trưng bày");
    })
    .await
    .unwrap();
}

/// Lựa chọn mà chỉ một biến thể đang tắt mang thì website không hiện.
#[tokio::test]
async fn lua_chon_chi_cua_bien_the_dang_tat() {
    TestDatabase::run(async |test| {
        let world =
            World::before_tobacco_ban_with(test, |builder| builder.module(::moderation::module()))
                .await;
        let app = &world.app;
        let choices = json!([{"code": "gang", "names": {"vi": "Gang"}}, {"code": "thep", "names": {"vi": "Thép"}}]);
        let body = json!({"kind": "choices", "code": "chat", "names": {"vi": "Chất liệu"}, "visible": true, "choices": choices});
        let attribute = id(&ok(app, "POST", "/attributes", Some(body)).await);
        let shelf = world.grouped("Đồ bếp", &["label-other"]).await;
        let size = |code: &str| json!({"code": code, "names": {"vi": code}});
        let variant = |code: &str| json!({"sku": format!("NOI-{code}"), "options": {"co": code}, "price": {"amount_minor": 1000}});
        let body = json!({"kind": "physical", "translations": [{"locale": "vi", "name": "Nồi"}], "category_ids": [shelf],
            "options": [{"code": "co", "names": {"vi": "Cỡ"}, "values": [size("a"), size("b")]}],
            "variants": [variant("a"), variant("b")]});
        let made = ok(app, "POST", "/products", Some(body)).await;
        let lacking = world.blocked(&made).await;
        let label = lacking
            .iter()
            .filter_map(|one| one.strip_prefix("attributes.")?.split([':', '|']).next());
        world.fill(&made, &label.collect::<Vec<_>>()).await;
        let uri = |n: usize| format!("/products/{}/variants/{}", id(&made), id(&made["variants"][n]));
        for (n, choice) in [(0, "gang"), (1, "thep")] {
            let values = Some(json!({"values": {"chat": [choice]}}));
            ok(app, "PATCH", &format!("{}/attributes", uri(n)), values).await;
        }
        world.open(&made).await;
        let shown = async || {
            let texts = load(app, "catalog.attribute", &attribute).await.texts.into_iter();
            let mut texts: Vec<_> = texts.map(|text| (text.text, text.public)).collect();
            texts.sort();
            texts
        };
        assert_eq!(shown().await, pairs(&[("Chất liệu", true), ("Gang", true), ("Thép", true)]));
        ok(app, "PATCH", &uri(1), Some(json!({"active": false}))).await;
        assert_eq!(shown().await, pairs(&[("Chất liệu", true), ("Gang", true), ("Thép", false)]));
    })
    .await
    .unwrap();
}

/// Chữ → công khai hay không, của trường `field`.
async fn told(app: &TestApp, product: &str, field: &str) -> Vec<(String, bool)> {
    let texts = load(app, "catalog.product", product).await.texts.into_iter();
    let texts = texts.filter(|text| text.field == field);
    let mut found: Vec<_> = texts.map(|text| (text.text, text.public)).collect();
    found.sort();
    found
}

fn pairs(rows: &[(&str, bool)]) -> Vec<(String, bool)> {
    rows.iter().map(|(text, public)| ((*text).to_owned(), *public)).collect()
}

/// Website chỉ hiện giá trị tuỳ chọn và thuộc tính của biến thể đang bán.
#[tokio::test]
async fn bien_the_khong_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "text", "code": "men", "names": {"vi": "Men"}, "visible": true});
        ok(&app, "POST", "/attributes", Some(body)).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let product = id(&made);
        let variant = |sku: &str| {
            let mut all = made["variants"].as_array().unwrap().iter();
            id(all.find(|one| one["sku"] == sku).unwrap())
        };
        for (sku, text) in [("CG24", "men 24"), ("CG26", "men 26")] {
            let variant = variant(sku);
            let uri = format!("/products/{product}/variants/{variant}/attributes");
            ok(&app, "PATCH", &uri, Some(json!({"values": {"men": {"vi": text}}}))).await;
        }
        ok(&app, "POST", &format!("/products/{product}/put-on-sale"), None).await;
        let uri = format!("/products/{product}/variants/{}", variant("CG26"));
        ok(&app, "PATCH", &uri, Some(json!({"active": false}))).await;
        let options = told(&app, &product, "options").await;
        let shown =
            [("24 cm", true), ("26 cm", false), ("28 cm", false), ("Cỡ", true), ("Size", true)];
        let mut shown = pairs(&shown);
        shown.sort();
        assert_eq!(options, shown);
        let values = told(&app, &product, "attributes").await;
        assert_eq!(values, pairs(&[("men 24", true), ("men 26", false)]));
    })
    .await
    .unwrap();
}

/// Khách chỉ còn bật tiếng Việt.
async fn only_vietnamese(app: &TestApp, name: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let answer = app.put(&uri).token("sam").json(json!({"value": "vi"})).send().await.unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.text());
}

/// Ngôn ngữ khách đã tắt thì website không phục vụ, dù chữ còn đó.
#[tokio::test]
async fn ngon_ngu_da_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let product = id(&crate::tests::on_sale(&app, "ada", pan()).await);
        let names = [("Cast iron pan", true), ("Chảo gang", true)];
        assert_eq!(told(&app, &product, "name").await, pairs(&names));
        only_vietnamese(&app, "catalog.locales").await;
        let names = [("Cast iron pan", false), ("Chảo gang", true)];
        assert_eq!(told(&app, &product, "name").await, pairs(&names));
    })
    .await
    .unwrap();
}
