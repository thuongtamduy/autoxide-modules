//! Nhãn AI: chữ người mua thấy mà bên không phải người vừa viết thì ngôn ngữ đó phải mang nhãn. So trang công khai trước và sau từng lệnh.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::tests::tools::done;
use crate::tests::{ALL, id, ok, ok_as, public, send, simple};

/// Hàng hoá ba ngôn ngữ, mặc định tiếng Anh; gói luật bật khi `law`. `bot`: agent mọi quyền.
async fn app(test: &TestDatabase, law: bool) -> TestApp {
    let bot = Principal::new(Uuid::from_u128(0xb07), ALL.map(str::to_owned))
        .via_api_key(Uuid::from_u128(9))
        .with_actor_kind(ActorKind::Agent);
    TestApp::builder(test)
        .user("ada", 0xada, &ALL)
        .principal("bot", bot)
        .publish_users()
        .module(content::module())
        .setting("APP_CONTENT_LOCALES", "en,vi,fr")
        .setting("APP_CONTENT_DEFAULT_LOCALE", "en")
        .setting("APP_CATALOG_LOCALES", "en,vi,fr")
        .setting("APP_CATALOG_DEFAULT_LOCALE", "en")
        .setting("APP_CATALOG_LAW_PACK", if law { "vn" } else { "none" })
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Sản phẩm người viết ở ba ngôn ngữ, slug `ao-<ngôn ngữ>`.
fn three(sku: &str) -> Value {
    let mut body = simple("x", sku);
    let texts = ["en", "vi", "fr"].map(|locale| json!({"locale": locale, "name": format!("Ao {locale}"), "slug": format!("ao-{locale}")}));
    body["translations"] = json!(texts);
    body
}

/// Người hạ nhãn của cả ba ngôn ngữ.
fn unlabelled() -> Value {
    let texts = ["en", "vi", "fr"].map(
        |locale| json!({"locale": locale, "name": format!("Ao {locale}"), "ai_label": "none"}),
    );
    json!({"translations": texts})
}

/// Trang công khai ở từng ngôn ngữ, bỏ những gì không phải chữ của sản phẩm (nhãn, phiên bản).
async fn pages(app: &TestApp) -> Vec<(&'static str, Value, Value)> {
    let mut pages = Vec::new();
    for locale in ["en", "vi", "fr"] {
        let (status, page) = public(app, &format!("/products/ao-{locale}?locale={locale}")).await;
        assert!(status.is_success(), "{page}");
        let mut data = page["data"].clone();
        let label = data["ai"]["label"].clone();
        data["ai"] = Value::Null;
        data["updated_at"] = Value::Null;
        pages.push((locale, data, label));
    }
    pages
}

/// Mọi lệnh có trong REST và MCP mà chạm chữ, kể cả trường thêm sau (bảo hành, thuộc tính của biến thể): trang ngôn ngữ nào đổi thì trang đó
/// phải mang nhãn. Đổi con số (lượng tịnh, cân nặng) thì không tính là viết.
#[tokio::test]
async fn trang_nao_doi_chu_thi_trang_do_co_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test, false).await;
        let note = json!({"code": "note", "kind": "text", "names": {"en": "Note"}});
        ok(&app, "POST", "/attributes", Some(note)).await;
        let mut body = three("AO");
        body["options"] = json!([{"code": "mau", "names": {"en": "Colour"}, "values": [{"code": "do", "names": {"en": "Red"}}]}]);
        body["variants"][0]["options"] = json!({"mau": "do"});
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&made));
        let variant = format!("{uri}/variants/{}", id(&made["variants"][0]));
        ok(&app, "PUT", &format!("{uri}/warranty"), Some(json!({"term": {"value": 12, "unit": "month"}, "translations": [{"locale": "en", "place": "Shop"}, {"locale": "vi", "place": "Tiệm"}]}))).await;
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let options = json!([{"code": "mau", "names": {"en": "Shade", "vi": "Sắc"}, "values": [{"code": "do", "names": {"en": "Red", "fr": "Rouge"}}]}]);
        let commands = [
            ("PUT", format!("{uri}/warranty"), json!({"term": {"value": 12, "unit": "month"}, "translations": [{"locale": "en", "place": "Shop"}, {"locale": "vi", "place": "Tiệm mới"}]})),
            ("PUT", format!("{uri}/warranty"), json!({"term": {"value": 12, "unit": "month"}, "translations": [{"locale": "en", "conditions": "Bring the bill"}]})),
            ("PATCH", format!("{uri}/attributes"), json!({"values": {"note": {"en": "Wash", "vi": "Rửa"}}})),
            ("PATCH", format!("{variant}/attributes"), json!({"values": {"note": {"fr": "Laver"}}})),
            ("PATCH", uri.clone(), json!({"options": options})),
            ("PUT", format!("{uri}/seo/fr"), json!({"meta_title": "Bon"})),
            ("PATCH", uri.clone(), json!({"translations": [{"locale": "vi", "name": "Ao vi", "unit": "cái"}]})),
        ];
        let mut wrong = Vec::new();
        for (method, target, body) in commands {
            // Người hạ mọi nhãn trước mỗi lượt.
            let clear = unlabelled();
            ok(&app, "PATCH", &uri, Some(clear)).await;
            let before = pages(&app).await;
            assert!(before.iter().all(|(.., label)| label.is_null()), "{before:?}");
            ok_as(&app, "bot", method, &target, Some(body.clone())).await;
            for ((locale, old, _), (_, new, label)) in before.iter().zip(pages(&app).await) {
                // Dòng nhãn hàng mượn chữ tiếng Việt, nên sửa nơi bảo hành tiếng Việt thì trang thiếu tiếng đó cũng mang nhãn, kể cả khi hàng này
                // không phải khai dòng nhãn ấy: gắn thừa thì người hạ được, sót thì trang thiếu thông báo.
                let spare = locale == &"fr" && target.ends_with("/warranty");
                if (*old != new) != (label == "ai_generated") && !(spare && *old == new) {
                    wrong.push(format!("{method} {target} {body}: trang {locale} đổi {}, nhãn {label}", *old != new));
                }
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
        // Qua MCP bằng tài khoản của người: cùng luật với trường mới.
        let clear = unlabelled();
        ok(&app, "PATCH", &uri, Some(clear)).await;
        let ada = app.mcp("ada").await.unwrap();
        let args = json!({"id": made["id"], "version": "*", "locale": "vi", "exclusions": "Rơi vỡ"});
        done(&ada, "set_warranty", args).await;
        let measures = json!({"id": made["id"], "version": "*", "variant_id": made["variants"][0]["id"], "net_value": 5, "net_unit": "g"});
        done(&ada, "set_variant_measures", measures).await;
        ada.cancel().await.unwrap();
        let labels: Vec<Value> = pages(&app).await.into_iter().map(|(.., label)| label).collect();
        assert_eq!(labels, [Value::Null, json!("ai_generated"), Value::Null]);
    })
    .await
    .unwrap();
}

/// Dòng nhãn hàng hoá thiếu ngôn ngữ của trang thì mượn TIẾNG VIỆT (`rules/public.rs`), không mượn ngôn ngữ mặc định như phần còn lại của trang.
/// `ai_label::said_elsewhere` chỉ tính theo ngôn ngữ mặc định, nên chữ tiếng Việt agent viết hiện ở trang tiếng Pháp mà không có nhãn.
#[tokio::test]
async fn dong_nhan_muon_tieng_viet_khong_co_nhan_ai() {
    TestDatabase::run(async |test| {
        let app = app(test, true).await;
        let shelf = json!({"translations": [{"locale": "en", "name": "Other"}]});
        let shelf = id(&ok(&app, "POST", "/categories", Some(shelf)).await);
        let groups = json!({"groups": ["label-other"]});
        ok(&app, "PUT", &format!("/categories/{shelf}/rule-groups"), Some(groups.clone())).await;
        ok(&app, "POST", "/rules/attributes", Some(groups)).await;
        let mut body = three("AO");
        body["category_ids"] = json!([shelf]);
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&made));
        let both = json!({"vi": "Người viết", "en": "By hand"});
        let values = json!({"values": {"xuat-xu": both, "don-vi-chiu-trach-nhiem": both, "dia-chi-chiu-trach-nhiem": both}});
        ok(&app, "PATCH", &format!("{uri}/attributes"), Some(values)).await;
        let (status, answer) = send(&app, "ada", "POST", &format!("{uri}/put-on-sale"), "*", None).await;
        assert!(status.is_success(), "{answer}");
        let written = json!({"values": {"xuat-xu": {"vi": "Máy viết", "en": "By hand"}}});
        ok_as(&app, "bot", "PATCH", &format!("{uri}/attributes"), Some(written)).await;
        let (_, page) = public(&app, "/products/ao-fr?locale=fr").await;
        let shown = page["data"]["conditions"]["label"].to_string().contains("Máy viết");
        assert!(
            !shown || page["data"]["ai"]["label"] == "ai_generated",
            "trang tiếng Pháp hiện chữ của agent mà nhãn là {}: {}",
            page["data"]["ai"],
            page["data"]["conditions"]["label"]
        );
    })
    .await
    .unwrap();
}

/// Nhập file bằng khoá của agent: chữ, thuộc tính, bảo hành, SEO của dòng đều mang nhãn; giá, cân nặng thì không.
#[tokio::test]
async fn nhap_file_bang_agent() {
    use crate::transfers::tests::import;
    TestDatabase::run(async |test| {
        let app = app(test, false).await;
        let note = json!({"code": "note", "kind": "text", "names": {"en": "Note"}});
        ok(&app, "POST", "/attributes", Some(note)).await;
        let mut wrong = Vec::new();
        for (at, (column, value, written)) in [
            ("price", "5", false),
            ("weight_grams", "7", false),
            ("net_content", "5 g", false),
            ("summary", "Hay", true),
            ("attributes", "\"{\"\"note\"\":{\"\"vi\"\":\"\"Rửa\"\"}}\"", true),
            ("variant_attributes", "\"{\"\"note\"\":{\"\"vi\"\":\"\"Rửa\"\"}}\"", true),
            ("meta_title", "Hay", true),
        ]
        .into_iter()
        .enumerate()
        {
            let mut body = simple(&format!("Mũ {at}"), &format!("MU{at}"));
            body["translations"] = json!([{"locale": "vi", "name": format!("Mũ {at}")}]);
            let made = ok(&app, "POST", "/products", Some(body)).await;
            let csv = format!("sku,locale,{column}\nMU{at},vi,{value}\n");
            let (_, errors) = import(&app, "bot", "catalog.products", &csv, false).await;
            assert_eq!(errors, [], "{column}");
            let after = ok(&app, "GET", &format!("/products/{}", id(&made)), None).await;
            assert_ne!(after["version"], made["version"], "{column} phải ghi");
            if (after["translations"][0]["ai_label"] == "ai_generated") != written {
                wrong.push(format!("{column}: {}", after["translations"][0]["ai_label"]));
            }
        }
        let text = "sku,locale,warranty,warranty_place\nMU0,vi,12 month|purchase,Tiệm\n";
        assert_eq!(import(&app, "bot", "catalog.products", text, false).await.1, []);
        let (_, list) = send(&app, "ada", "GET", "/products?q=mu0", "*", None).await;
        let first = ok(&app, "GET", &format!("/products/{}", id(&list["data"][0])), None).await;
        if first["translations"][0]["ai_label"] != "ai_generated" {
            wrong.push("warranty_place".to_owned());
        }
        assert_eq!(wrong, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Agent HOÁN hai chữ có sẵn (phần được bảo hành với phần loại trừ, tên hai giá trị tuỳ chọn, chữ của hai thuộc tính, mô tả hai ảnh): nghĩa của trang
/// đảo ngược. `ai_label::said_elsewhere` gom chữ thành một danh sách đã sắp, không kèm chỗ của từng chữ, nên trước và sau bằng nhau: không nhãn,
/// và `reviewed` của người duyệt trước đó còn nguyên.
#[tokio::test]
async fn hoan_chu_khong_bi_gan_nhan() {
    TestDatabase::run(async |test| {
        let app = app(test, false).await;
        for (code, name) in [("dung-cho", "For"), ("khong-dung-cho", "Not for")] {
            ok(&app, "POST", "/attributes", Some(json!({"code": code, "kind": "text", "names": {"en": name}}))).await;
        }
        let options = |red: &str, blue: &str| {
            json!([{"code": "mau", "names": {"en": "Colour"}, "values": [{"code": "do", "names": {"en": red}}, {"code": "xanh", "names": {"en": blue}}]}])
        };
        let warranty = |covered: &str, excluded: &str| {
            json!({"term": {"value": 12, "unit": "month"}, "translations": [{"locale": "en", "place": "Shop", "conditions": covered, "exclusions": excluded}]})
        };
        let uses = |yes: &str, no: &str| json!({"values": {"dung-cho": {"en": yes}, "khong-dung-cho": {"en": no}}});
        let mut body = three("AO");
        body["options"] = options("Red", "Blue");
        body["variants"] = json!([
            {"sku": "AO-1", "options": {"mau": "do"}, "price": {"amount_minor": 5}},
            {"sku": "AO-2", "options": {"mau": "xanh"}, "price": {"amount_minor": 6}},
        ]);
        let made = ok(&app, "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&made));
        ok(&app, "PUT", &format!("{uri}/warranty"), Some(warranty("Broken glass", "Scratches"))).await;
        ok(&app, "PATCH", &format!("{uri}/attributes"), Some(uses("Adults", "Children"))).await;
        ok(&app, "POST", &format!("{uri}/put-on-sale"), None).await;
        let mut wrong = Vec::new();
        for (method, target, body) in [
            ("PUT", format!("{uri}/warranty"), warranty("Scratches", "Broken glass")),
            ("PATCH", format!("{uri}/attributes"), uses("Children", "Adults")),
            ("PATCH", uri.clone(), json!({"options": options("Blue", "Red")})),
        ] {
            ok(&app, "PATCH", &uri, Some(unlabelled())).await;
            let before = pages(&app).await;
            ok_as(&app, "bot", method, &target, Some(body.clone())).await;
            let after = pages(&app).await;
            assert_ne!(before[0].1, after[0].1, "trang phải đổi");
            if after[0].2 != "ai_generated" {
                wrong.push(format!("{method} {body}: nhãn {}", after[0].2));
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    })
    .await
    .unwrap();
}
