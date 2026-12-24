//! Giá trị ở sản phẩm và biến thể: từng kiểu, một khối một phiên bản, thùng rác, chỉ mục lọc khớp.

use std::collections::BTreeSet;

use autoxide_kernel::db::Queries as _;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::tool;

use super::*;
use crate::attributes::entity::{AttributeValue, Facet};

/// Một thuộc tính mỗi kiểu, mã là tên kiểu.
async fn every_kind(app: &TestApp) {
    for kind in ["text", "number", "boolean", "date", "choice", "choices"] {
        let mut body = json!({"kind": kind, "code": kind, "names": {"vi": kind}});
        if kind.starts_with("choice") {
            body["choices"] = choices(&["Một", "Hai", "Ba"]);
        }
        attribute(app, body).await;
    }
}

/// Mọi dòng chỉ mục lọc: `mã=giá trị`, không lặp.
async fn indexed(app: &TestApp) -> BTreeSet<String> {
    let tenant = app.default_tenant();
    let rows = tenant.db().read_latest().find::<Facet>().all().await.unwrap();
    rows.into_iter().map(|row| format!("{}={}", row.code, row.value)).collect()
}

#[tokio::test]
async fn tung_kieu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        every_kind(&app).await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}", id(&made));
        let given = json!({
            "text": {"vi": " Giặt tay\r\n30 độ ", "en": "Hand wash"}, "number": 2.50, "boolean": false,
            "date": "2026-02-28", "choice": "hai", "choices": ["ba", "mot", "ba"],
        });
        let expected = json!({
            "text": {"vi": "Giặt tay\n30 độ", "en": "Hand wash"}, "number": 2.5, "boolean": false,
            "date": "2026-02-28", "choice": "hai", "choices": ["mot", "ba"],
        });
        let now = set(&app, &uri, given.clone()).await;
        assert_eq!(values(&now), expected);
        assert_ne!(now["version"], made["version"]);
        assert_eq!(ok(&app, "GET", &uri, None).await, now);
        // Gửi lại y như cũ: không đổi phiên bản.
        assert_eq!(set(&app, &uri, given).await["version"], now["version"]);
        for (values, problem) in [
            (json!({"text": "x"}), "values.text:invalid"),
            (json!({"text": {}}), "values.text:invalid"),
            (json!({"text": {"vi": " "}}), "values.text:required"),
            (json!({"text": {"vi": "a\u{202e}b"}}), "values.text:characters"),
            (json!({"text": {"vi": "a".repeat(2001)}}), "values.text:length"),
            (json!({"text": {"x": "a"}}), "values.text:format"),
            (json!({"text": {"VI": "a", "vi": "b"}}), "values.text:duplicate"),
            (json!({"number": "2.5"}), "values.number:invalid"),
            (json!({"number": 0.1234567}), "values.number:invalid"),
            (json!({"number": 1e9}), "values.number:invalid"),
            (json!({"boolean": "true"}), "values.boolean:invalid"),
            (json!({"date": "2026-02-30"}), "values.date:invalid"),
            (json!({"date": "28/02/2026"}), "values.date:invalid"),
            (json!({"choice": "bon"}), "values.choice:not_found"),
            (json!({"choice": ["mot"]}), "values.choice:not_found"),
            (json!({"choices": []}), "values.choices:length"),
            (json!({"choices": ["mot", "bon"]}), "values.choices:not_found"),
            (json!({"khong-co": 1}), "values.khong-co:not_found"),
        ] {
            let body = Some(json!({"values": values}));
            let answer = refused(&app, "PATCH", &format!("{uri}/attributes"), body, (422, "validation_failed")).await;
            assert_eq!(problems(&answer), [problem]);
        }
        let french = Some(json!({"values": {"text": {"fr": "x"}}}));
        refused(&app, "PATCH", &format!("{uri}/attributes"), french, (400, "catalog.locale_not_allowed")).await;
        assert_eq!(ok(&app, "GET", &uri, None).await, now, "lệnh hỏng không ghi gì");
        // `null` bỏ, vắng thì giữ; phiên bản cũ thì 412.
        let stale = send(&app, "ada", "PATCH", &format!("{uri}/attributes"), made["version"].as_str().unwrap(), Some(json!({"values": {"text": null}}))).await;
        assert_eq!(stale.0.as_u16(), 412);
        let left = set(&app, &uri, json!({"text": null, "number": null, "choice": "mot", "date": null})).await;
        assert_eq!(values(&left), json!({"boolean": false, "choice": "mot", "choices": ["mot", "ba"]}));
    })
    .await
    .unwrap();
}

/// Giá trị riêng của biến thể thay giá trị sản phẩm, đi cùng biến thể, và chỉ mục lọc theo đúng từng lệnh.
#[tokio::test]
async fn bien_the_va_chi_muc_loc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        every_kind(&app).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let uri = format!("/products/{}", id(&made));
        let set_of =
            |all: &[&str]| all.iter().map(|one| (*one).to_owned()).collect::<BTreeSet<String>>();
        assert_eq!(
            indexed(&app).await,
            set_of(&["size=24", "size=26"]),
            "tuỳ chọn vào chỉ mục ngay khi tạo"
        );
        set(&app, &uri, json!({"choice": "mot", "number": 3, "text": {"vi": "chữ"}})).await;
        let number = "number=1000000003000000";
        assert_eq!(indexed(&app).await, set_of(&["size=24", "size=26", "choice=mot", number]));
        let variants: Vec<String> = made["variants"].as_array().unwrap().iter().map(id).collect();
        let first = format!("{uri}/variants/{}", variants[0]);
        let now = set(&app, &first, json!({"choice": "hai"})).await;
        assert_eq!(values(&now["variants"][0]), json!({"choice": "hai"}));
        assert_eq!(values(&now["variants"][1]), json!({}));
        assert_eq!(values(&now)["choice"], "mot");
        // Biến thể kia vẫn mang giá trị chung.
        assert_eq!(
            indexed(&app).await,
            set_of(&["size=24", "size=26", "choice=mot", "choice=hai", number])
        );
        // Biến thể thứ hai cũng có giá trị riêng: giá trị chung không còn biến thể nào mang.
        set(&app, &format!("{uri}/variants/{}", variants[1]), json!({"choice": "ba"})).await;
        assert_eq!(
            indexed(&app).await,
            set_of(&["size=24", "size=26", "choice=hai", "choice=ba", number])
        );
        // Đổi cỡ, thêm biến thể, xoá biến thể.
        ok(&app, "PATCH", &first, Some(json!({"options": {"size": "28"}}))).await;
        ok(&app, "DELETE", &format!("{uri}/variants/{}", variants[1]), None).await;
        assert_eq!(indexed(&app).await, set_of(&["size=28", "choice=hai", number]));
        let tenant = app.default_tenant();
        let count = async || {
            let read = tenant.db().read_latest();
            (
                read.find::<AttributeValue>().count().await.unwrap(),
                read.find::<Facet>().count().await.unwrap(),
            )
        };
        assert_eq!(count().await, (4, 3), "giá trị của biến thể đã xoá đi cùng nó");
        ok(&app, "POST", &format!("{uri}/variants"), Some(json!({"options": {"size": "24"}})))
            .await;
        assert_eq!(
            indexed(&app).await,
            set_of(&["size=24", "size=28", "choice=mot", "choice=hai", number])
        );
        // Biến thể của sản phẩm khác: 404.
        let other = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let foreign = format!("{uri}/variants/{}/attributes", id(&other["variants"][0]));
        refused(
            &app,
            "PATCH",
            &foreign,
            Some(json!({"values": {"choice": "mot"}})),
            (404, "catalog.variant_not_found"),
        )
        .await;
        // Xoá hẳn thì không còn dòng nào.
        ok(&app, "DELETE", &uri, None).await;
        ok(&app, "DELETE", &format!("/trash{uri}"), None).await;
        assert_eq!(count().await, (0, 0));
    })
    .await
    .unwrap();
}

/// Hai người sửa cùng phiên bản: đúng một người được, không trộn giá trị.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hai_nguoi_cung_sua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        every_kind(&app).await;
        let mut now = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}/attributes", id(&now));
        for round in 0..5 {
            let version = now["version"].as_str().unwrap().to_owned();
            let edit = |values: Value| {
                send(&app, "ada", "PATCH", &uri, &version, Some(json!({"values": values})))
            };
            let (one, two) =
                tokio::join!(edit(json!({"number": round})), edit(json!({"number": -1 - round})));
            let mut codes = [one.0.as_u16(), two.0.as_u16()];
            codes.sort_unstable();
            assert_eq!(codes, [200, 412], "{} {}", one.1, two.1);
            now = if one.0.is_success() { one.1 } else { two.1 }["data"].clone();
        }
    })
    .await
    .unwrap();
}

async fn call(client: &McpClient, name: &str, args: Value) -> (bool, Value) {
    let answer = client.call_tool(tool(&format!("catalog.{name}"), args)).await.unwrap();
    (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
}

#[tokio::test]
async fn tool_lam_nhu_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let ada = app.mcp("ada").await.unwrap();
        let new = json!({"kind": "choice", "locale": "vi", "name": "Chất liệu", "choices": ["Gang", "Gỗ"], "filterable": true});
        let (error, made) = call(&ada, "create_attribute", new.clone()).await;
        assert!(!error, "{made}");
        let made = made["data"].clone();
        assert_eq!(ok(&app, "GET", &format!("/attributes/{}", id(&made)), None).await, made);
        assert_eq!(call(&ada, "get_attribute", json!({"id": made["id"]})).await.1["data"], made);
        let (error, problem) = call(&ada, "create_attribute", new).await;
        assert!(error && problem.to_string().contains("catalog.attribute_code_taken"), "{problem}");
        let weight = json!({"kind": "number", "locale": "vi", "name": "Nặng", "unit": "kg"});
        assert_eq!(call(&ada, "create_attribute", weight).await.1["data"]["units"], json!({"vi": "kg"}));
        let (_, list) = call(&ada, "list_attributes", json!({"limit": 1})).await;
        assert_eq!(list["data"], json!([made]));
        assert!(list["pagination"]["next_cursor"].is_string(), "{list}");
        let product = ok(&app, "POST", "/products", Some(pan())).await;
        let args = |values: Value| json!({"id": product["id"], "version": "*", "values": values});
        let (error, set) = call(&ada, "set_attributes", args(json!({"chat-lieu": "gang", "nang": 2.5}))).await;
        assert!(!error, "{set}");
        assert_eq!(values(&set["data"]), json!({"chat-lieu": "gang", "nang": 2.5}));
        let mut own = args(json!({"nang": 3}));
        own["variant_id"] = product["variants"][0]["id"].clone();
        assert_eq!(values(&call(&ada, "set_attributes", own).await.1["data"]["variants"][0]), json!({"nang": 3}));
        for (args, code) in [
            (args(json!({"chat-lieu": "sat"})), "validation_failed"),
            (json!({"id": product["id"], "version": product["version"], "values": {"nang": 1}}), "precondition_failed"),
        ] {
            let (error, problem) = call(&ada, "set_attributes", args).await;
            assert!(error && problem.to_string().contains(code), "{problem}");
        }
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
