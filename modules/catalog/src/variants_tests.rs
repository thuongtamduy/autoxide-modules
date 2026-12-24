//! Số đo của biến thể, bảo hành, và việc chúng nói thay nội dung nhãn: qua REST, MCP, trang công khai và `catalog::api`.

use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Catalog;
use crate::rules::tests::World;
use crate::tests::tools::{call, done};
use crate::tests::{app, id, ok, on_sale, problems, public, refused, simple};
use crate::variants_label::CODES;

fn drink() -> Value {
    let mut body = simple("Nước cam", "NC");
    let variant = &mut body["variants"][0];
    variant["net_content"] = json!({"value": 330, "unit": "ml", "count": 6});
    variant["shelf_life"] = json!({"value": 12, "unit": "month"});
    variant["track_lots"] = json!(true);
    variant["track_expiry"] = json!(true);
    body
}

#[tokio::test]
async fn so_do_doc_ghi_va_cho_kho() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", drink()).await;
        let variant = &made["variants"][0];
        let net =
            json!({"value": 330, "unit": "ml", "count": 6, "base_total": 1980, "base_unit": "ml"});
        assert_eq!(variant["net_content"], net);
        assert_eq!(variant["tracking"], json!({"lots": true, "serials": false, "expiry": true}));
        let uri = format!("/products/{}/variants/{}", id(&made), id(variant));

        // Kho và đơn hàng hỏi theo lô ID.
        let catalog = app.api::<dyn Catalog>().unwrap();
        let ids: [Uuid; 1] = [id(variant).parse().unwrap()];
        let found = catalog.variants(&app.default_tenant(), &ids, None).await.unwrap().remove(0);
        let content = found.net_content.unwrap();
        assert_eq!((content.base_total, content.base_unit.as_str()), (1980, "ml"));
        assert_eq!(
            found.shelf_life.map(|one| (one.value, one.unit)),
            Some((12, "month".to_owned()))
        );
        assert_eq!(
            (found.track_lots, found.track_serials, found.track_expiry),
            (true, false, true)
        );

        // Người mua thấy số đo bằng chữ, không thấy cách kho theo dõi.
        let (_, page) = public(&app, "/products/nuoc-cam?locale=vi").await;
        let shown = &page["data"]["variants"][0];
        assert_eq!(
            (&shown["net_content"]["text"], &shown["shelf_life"]["text"]),
            (&json!("6 × 330 ml"), &json!("12 tháng"))
        );
        assert_eq!(shown["net_content"]["base_total"], 1980);
        assert!(shown.get("tracking").is_none() && page["data"]["warranty"].is_null(), "{page}");

        // Trường vắng thì giữ, `null` thì bỏ; gửi lại y như cũ không đổi phiên bản.
        let same = ok(
            &app,
            "PATCH",
            &uri,
            Some(json!({"net_content": {"value": 330, "unit": "ml", "count": 6}})),
        )
        .await;
        assert_eq!(same["version"], made["version"]);
        let after =
            ok(&app, "PATCH", &uri, Some(json!({"net_content": null, "track_serials": true})))
                .await;
        let variant = &after["variants"][0];
        assert_eq!(
            (&variant["net_content"], &variant["shelf_life"]["value"]),
            (&Value::Null, &json!(12))
        );
        assert_eq!(variant["tracking"], json!({"lots": true, "serials": true, "expiry": true}));

        for (body, expected) in [
            (json!({"net_content": {"value": 0, "unit": "g"}}), "variants.net_content:range"),
            (
                json!({"net_content": {"value": 1_000_001, "unit": "g"}}),
                "variants.net_content:range",
            ),
            (
                json!({"net_content": {"value": 1, "unit": "g", "count": 0}}),
                "variants.net_content:count",
            ),
            (json!({"net_content": {"value": 1, "unit": "lb"}}), "variants.net_content:unit"),
            (json!({"shelf_life": {"value": 101, "unit": "year"}}), "variants.shelf_life:range"),
            (json!({"shelf_life": {"value": 1, "unit": "week"}}), "variants.shelf_life:unit"),
            (
                json!({"track_lots": false, "track_serials": false}),
                "variants.track_expiry:needs_lots",
            ),
        ] {
            let answer = refused(&app, "PATCH", &uri, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected]);
        }
        // Số lẻ bị từ chối, không làm tròn.
        let half = json!({"net_content": {"value": 1.5, "unit": "l"}});
        let (status, _) = crate::tests::send(&app, "ada", "PATCH", &uri, "*", Some(half)).await;
        assert!(status.is_client_error());
    })
    .await
    .unwrap();
}

/// Dịch vụ, hàng số, combo không có số đo: lúc tạo, lúc thêm, và lúc đổi loại.
#[tokio::test]
async fn chi_hang_huu_hinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for kind in ["digital", "service", "bundle"] {
            let mut body = drink();
            body["kind"] = json!(kind);
            refused(&app, "POST", "/products", Some(body), (409, "catalog.physical_only")).await;
        }
        let made = ok(&app, "POST", "/products", Some(drink())).await;
        let uri = format!("/products/{}", id(&made));
        let kind = |kind: &str| Some(json!({"kind": kind}));
        refused(&app, "PATCH", &uri, kind("digital"), (409, "catalog.physical_only")).await;
        let bare = json!({"net_content": null, "shelf_life": null, "track_lots": false, "track_expiry": false});
        let variant = format!("{uri}/variants/{}", id(&made["variants"][0]));
        ok(&app, "PATCH", &variant, Some(bare)).await;
        ok(&app, "PATCH", &uri, kind("digital")).await;
        refused(&app, "PATCH", &variant, Some(json!({"track_lots": true})), (409, "catalog.physical_only")).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bao_hanh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = on_sale(&app, "ada", crate::tests::pan()).await;
        let uri = format!("/products/{}/warranty", id(&made));
        let full = json!({
            "term": {"value": 24, "unit": "month"},
            "translations": [
                {"locale": "vi", "place": "1 Phố Mẫu, Hà Nội", "conditions": "Lỗi đúc", "exclusions": "Rơi vỡ"},
                {"locale": "en", "place": "1 Sample St, Hanoi"},
            ],
        });
        let set = ok(&app, "PUT", &uri, Some(full.clone())).await;
        assert_eq!((&set["warranty"]["covered"], &set["warranty"]["starts"]), (&json!(true), &json!("delivery")));
        assert_ne!(set["version"], made["version"]);
        assert_eq!(ok(&app, "PUT", &uri, Some(full)).await["version"], set["version"], "không đổi gì");
        let (_, page) = public(&app, "/products/chao-gang?locale=vi").await;
        let expected = json!({"covered": true, "term": {"text": "24 tháng", "value": 24, "unit": "month"}, "starts": "delivery",
            "place": "1 Phố Mẫu, Hà Nội", "conditions": "Lỗi đúc", "exclusions": "Rơi vỡ"});
        assert_eq!(page["data"]["warranty"], expected);

        // Agent sửa MỘT ngôn ngữ: phần còn lại giữ nguyên, chữ của ngôn ngữ đó mang nhãn AI.
        let ada = app.mcp("ada").await.unwrap();
        let args = json!({"id": made["id"], "version": "*", "locale": "en", "conditions": "Casting faults"});
        let written = done(&ada, "set_warranty", args).await;
        let texts = &written["warranty"]["translations"];
        assert_eq!((&texts[0]["place"], &texts[0]["conditions"]), (&json!("1 Sample St, Hanoi"), &json!("Casting faults")));
        assert_eq!(texts[1]["exclusions"], "Rơi vỡ");
        let labels = |of: &Value| of["translations"].as_array().unwrap().iter().map(|one| one["ai_label"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(labels(&written), ["ai_generated", "none"], "en rồi vi");
        let (error, answer) = call(&ada, "set_warranty", json!({"id": made["id"], "version": "*", "term_value": 1})).await;
        assert!(error && answer.to_string().contains("term_value"), "{answer}");
        let args = json!({"id": made["id"], "version": "*", "variant_id": made["variants"][0]["id"], "net_value": 2, "net_unit": "kg"});
        let measured = done(&ada, "set_variant_measures", args).await;
        assert_eq!(measured["variants"].as_array().unwrap().iter().filter(|one| one["net_content"]["base_total"] == 2_000_000).count(), 1);
        ada.cancel().await.unwrap();

        for (body, expected) in [
            (json!({}), "warranty.term:required"),
            (json!({"term": {"value": 0, "unit": "day"}}), "warranty.term:range"),
            (json!({"term": {"value": 1, "unit": "day"}, "starts": "now"}), "warranty.starts:one_of"),
            (json!({"covered": false, "term": {"value": 1, "unit": "day"}}), "warranty.covered:contradiction"),
            (json!({"term": {"value": 1, "unit": "day"}, "translations": [{"locale": "vi", "place": "x".repeat(501)}]}), "warranty.place:length"),
        ] {
            let answer = refused(&app, "PUT", &uri, Some(body), (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [expected]);
        }
        let french = json!({"term": {"value": 1, "unit": "day"}, "translations": [{"locale": "fr", "place": "Paris"}]});
        refused(&app, "PUT", &uri, Some(french), (400, "catalog.locale_not_allowed")).await;

        // Khai rõ "không bảo hành" khác với chưa khai.
        ok(&app, "PUT", &uri, Some(json!({"covered": false}))).await;
        let (_, page) = public(&app, "/products/chao-gang?locale=vi").await;
        assert_eq!(page["data"]["warranty"]["covered"], false);
        assert_eq!(ok(&app, "DELETE", &uri, None).await["warranty"], Value::Null);
        for (method, body) in [("PUT", Some(json!({"covered": false}))), ("DELETE", None)] {
            let (status, _) = crate::tests::send(&app, "bob", method, &uri, "*", body).await;
            assert_eq!(status.as_u16(), 403, "{method}");
        }
    })
    .await
    .unwrap();
}

/// Mọi mã có cột riêng là mã thật của gói luật.
#[test]
fn ma_co_cot_la_ma_cua_goi() {
    let law = crate::rules::pack::law().unwrap();
    for code in CODES {
        assert!(law.field(code).is_some(), "{code}");
        assert!(
            crate::readiness::guide::all()
                .unwrap()
                .contains_key(&format!("attributes.{code}:required")),
            "{code}"
        );
    }
}

/// Khai ở cột là đủ cho quy tắc nhãn, không phải điền thuộc tính nữa; thuộc tính điền từ trước thì thôi hiện: một nguồn.
#[tokio::test]
async fn nhan_lay_tu_cot() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let food = world.grouped("Thực phẩm", &["label-02"]).await;
        let made = world.draft("Bánh", &[&food]).await;
        world.fill(&made, &["bao-quan", "canh-bao", "huong-dan-su-dung", "thanh-phan"]).await;
        assert_eq!(world.blocked(&made).await, ["attributes.dinh-luong:required"]);
        let report = world.readiness(&made).await;
        assert!(report["missing"][0]["fix"]["vi"].as_str().unwrap().contains("net_content"), "{report}");
        let uri = format!("/products/{}/variants/{}", id(&made), id(&made["variants"][0]));
        let net = |value: Value| Some(json!({"net_content": value}));
        ok(app, "PATCH", &uri, net(json!({"value": 500, "unit": "g"}))).await;
        world.open(&made).await;
        let label = async || {
            let (_, page) = public(app, "/products/banh?locale=vi").await;
            let lines = page["data"]["conditions"]["label"].as_array().unwrap().iter();
            let lines: Vec<Value> = lines.filter(|one| one["code"] == "dinh-luong").cloned().collect();
            let named = page["data"]["attributes"].as_array().unwrap().iter();
            (lines, named.filter(|one| one["code"] == "dinh-luong").count())
        };
        let line = |value: &str, variant: Value| json!({"variant_id": variant, "code": "dinh-luong", "name": "Định lượng", "value": value});
        assert_eq!(label().await, (vec![line("500 g", Value::Null)], 0));
        // Đang bán thì không bỏ được, như mọi nội dung nhãn.
        refused(app, "PATCH", &uri, net(Value::Null), (409, "catalog.not_ready")).await;
        // Thuộc tính nói khác: cột thắng ở mọi chỗ người mua thấy.
        world.fill(&made, &["dinh-luong"]).await;
        assert_eq!(label().await, (vec![line("500 g", Value::Null)], 0));
        // Có thuộc tính rồi thì bỏ cột được, và thuộc tính hiện lại.
        ok(app, "PATCH", &uri, net(Value::Null)).await;
        assert_eq!(label().await, (vec![line("Về dinh-luong", Value::Null)], 1));
    })
    .await
    .unwrap();
}

/// Hai cỡ khai hai lượng tịnh thì mỗi cỡ một dòng; cỡ chưa khai bị đếm. Hạn dùng, nơi bảo hành, mã vạch, khối lượng vàng cũng lấy từ cột.
#[tokio::test]
async fn nhan_theo_bien_the_va_cac_ma_khac() {
    TestDatabase::run(async |test| {
        let world = World::before_tobacco_ban(test).await;
        let app = &world.app;
        let gold = world.grouped("Vàng", &["label-69"]).await;
        let device = world.grouped("Thiết bị", &["label-13"]).await;
        let mut body = crate::tests::pan();
        body["category_ids"] = json!([gold, device]);
        let made = ok(app, "POST", "/products", Some(body)).await;
        let lacking = async |code: &str| {
            let wanted = format!("attributes.{code}:required");
            world.blocked(&made).await.contains(&wanted)
        };
        for code in ["khoi-luong", "co-so-bao-hanh"] {
            assert!(lacking(code).await, "{code}");
        }
        let variant = |at: usize| format!("/products/{}/variants/{}", id(&made), id(&made["variants"][at]));
        let net = |value: i32, unit: &str| Some(json!({"net_content": {"value": value, "unit": unit}}));
        ok(app, "PATCH", &variant(0), net(5, "g")).await;
        ok(app, "PATCH", &variant(1), net(1, "piece")).await;
        assert!(lacking("khoi-luong").await, "đếm cái thì chưa nói khối lượng");
        ok(app, "PATCH", &variant(1), net(10, "g")).await;
        assert!(!lacking("khoi-luong").await);
        let warranty = format!("/products/{}/warranty", id(&made));
        let place = |locale: &str| Some(json!({"term": {"value": 1, "unit": "year"}, "translations": [{"locale": locale, "place": "Hà Nội"}]}));
        ok(app, "PUT", &warranty, place("en")).await;
        assert!(lacking("co-so-bao-hanh").await, "nhãn phải có tiếng Việt");
        ok(app, "PUT", &warranty, place("vi")).await;
        assert!(!lacking("co-so-bao-hanh").await);

        let smoke = world.grouped("Thuốc lá", &["label-08"]).await;
        let pack = world.draft("Bao", &[&smoke]).await;
        world.fill(&pack, &["dinh-luong", "canh-bao"]).await;
        let own = format!("/products/{}/variants/{}", id(&pack), id(&pack["variants"][0]));
        ok(app, "PATCH", &own, Some(json!({"barcode": "NOI-BO-1"}))).await;
        assert_eq!(world.blocked(&pack).await, ["attributes.ma-so-ma-vach:required"], "mã nội bộ không phải GTIN");
        ok(app, "PATCH", &own, Some(json!({"barcode": "96385074"}))).await;
        world.open(&pack).await;

        let medicine = world.grouped("Thuốc", &["label-12", "medicine-otc"]).await;
        let pill = world.draft("Viên", &[&medicine]).await;
        let asked = async || world.blocked(&pill).await.contains(&"attributes.han-dung:required".to_owned());
        assert!(asked().await);
        let own = format!("/products/{}/variants/{}", id(&pill), id(&pill["variants"][0]));
        ok(app, "PATCH", &own, Some(json!({"shelf_life": {"value": 36, "unit": "month"}}))).await;
        assert!(!asked().await);
    })
    .await
    .unwrap();
}
