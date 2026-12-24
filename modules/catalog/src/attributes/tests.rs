//! Test của thuộc tính, qua REST, MCP và endpoint công khai thật (`crate::tests`: app, cách gọi).

mod definitions;
mod filters;
mod measure;
mod same_code;
mod scope;
mod values;

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::tests::{app, id, ok, on_sale, pan, problems, public, refused, send, simple};

/// Lựa chọn từ các tên tiếng Việt; mã làm từ tên.
fn choices(names: &[&str]) -> Value {
    names.iter().map(|name| json!({"names": {"vi": name}})).collect()
}

/// Thuộc tính lọc được kiểu một lựa chọn.
fn choice(name: &str, names: &[&str]) -> Value {
    json!({"kind": "choice", "names": {"vi": name}, "choices": choices(names), "filterable": true})
}

/// Tạo thuộc tính, trả `data`.
async fn attribute(app: &TestApp, body: Value) -> Value {
    ok(app, "POST", "/attributes", Some(body)).await
}

/// Đặt giá trị thuộc tính của sản phẩm (`uri` là `/products/…`, có thể kèm `/variants/…`).
async fn set(app: &TestApp, uri: &str, values: Value) -> Value {
    ok(app, "PATCH", &format!("{uri}/attributes"), Some(json!({"values": values}))).await
}

/// `{mã: giá trị}` của danh sách `attributes` trong câu trả lời.
fn values(of: &Value) -> Value {
    let all = of["attributes"].as_array().unwrap().iter();
    all.map(|one| (one["code"].as_str().unwrap().to_owned(), one["value"].clone())).collect()
}

/// Áo hai tuỳ chọn: mỗi `(màu, cỡ, giá)` một biến thể; giá 0 là chưa đặt giá và đang tắt.
fn shirt(name: &str, variants: &[(&str, &str, i64)]) -> Value {
    let values = |at: fn(&(&str, &str, i64)) -> String| {
        let mut codes: Vec<String> = variants.iter().map(at).collect();
        codes.sort();
        codes.dedup();
        codes
            .into_iter()
            .map(|code| json!({"code": code, "names": {"vi": code}}))
            .collect::<Value>()
    };
    let variants = variants.iter().map(|(color, size, price)| {
        let mut variant = json!({"options": {"mau": color, "co": size}, "active": *price > 0});
        if *price > 0 {
            variant["price"] = json!({"amount_minor": price});
        }
        variant
    });
    json!({
        "kind": "physical",
        "translations": [{"locale": "vi", "name": name}],
        "options": [
            {"code": "mau", "names": {"vi": "Màu"}, "values": values(|one| one.0.to_owned())},
            {"code": "co", "names": {"vi": "Cỡ"}, "values": values(|one| one.1.to_owned())},
        ],
        "variants": variants.collect::<Value>(),
    })
}

/// `GET /public/product-filters?locale=vi…`, trả `data`.
async fn filters(app: &TestApp, query: &str) -> Value {
    let (status, body) = public(app, &format!("/product-filters?locale=vi{query}")).await;
    assert!(status.is_success(), "{query}: {status} {body}");
    body["data"].clone()
}

/// `mã=số` của các giá trị thuộc tính `code`, `*` khi đang chọn.
fn counted(filters: &Value, code: &str) -> Vec<String> {
    let all = filters["attributes"].as_array().unwrap();
    let Some(one) = all.iter().find(|one| one["code"] == code) else { return Vec::new() };
    let values = one["values"].as_array().unwrap().iter();
    values
        .map(|value| {
            let mark = if value["selected"] == true { "*" } else { "" };
            format!("{}={}{mark}", value["code"].as_str().unwrap(), value["count"])
        })
        .collect()
}
