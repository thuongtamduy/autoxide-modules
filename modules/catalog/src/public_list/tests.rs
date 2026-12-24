//! Thứ tự, bộ lọc giá và con số hiện ra, trên cả SQLite và PostgreSQL. [`World::page`] đòi ở MỌI trang nó đọc: con số trong khoảng đang lọc,
//! đúng thứ tự, và bằng giá ở trang sản phẩm.

mod bundles;
mod filters;
mod paging;
mod prices;
mod random;

use autoxide_kernel::time::Timestamp;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::price_plans::tests::{World, at, variant};
use crate::tests::{id, ok, on_sale, public};

/// Mọi trang của `/products?locale=vi<query>`: (tên, giá từ), theo thứ tự.
pub(crate) async fn walk(app: &TestApp, query: &str) -> Vec<(String, i64)> {
    walk_from(app, query, None).await
}

/// Như [`walk`], từ con trỏ `cursor`.
pub(super) async fn walk_from(
    app: &TestApp,
    query: &str,
    cursor: Option<&str>,
) -> Vec<(String, i64)> {
    let mut found = Vec::new();
    let mut cursor = cursor.map(|cursor| format!("&cursor={cursor}")).unwrap_or_default();
    for _ in 0..100 {
        let uri = format!("/products?locale=vi{query}{cursor}");
        let (status, body) = public(app, &uri).await;
        assert!(status.is_success(), "{uri}: {body}");
        found.extend(body["data"].as_array().unwrap().iter().map(shown));
        match body["pagination"]["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => return found,
        }
    }
    panic!("{query}: trang không bao giờ hết");
}

fn shown(one: &Value) -> (String, i64) {
    let price = one["price_from"]["amount_minor"].as_i64().unwrap();
    (one["name"].as_str().unwrap().to_owned(), price)
}

pub(super) fn list(expected: &[(&str, i64)]) -> Vec<(String, i64)> {
    expected.iter().map(|(name, price)| ((*name).to_owned(), *price)).collect()
}

/// Áo tên `name`, mỗi `(cỡ, giá)` một biến thể.
pub(super) fn sized(name: &str, sizes: &[(&str, i64)]) -> Value {
    let values = sizes.iter().map(|(size, _)| json!({"code": size, "names": {"vi": size}}));
    let variants = sizes
        .iter()
        .map(|(size, price)| json!({"options": {"co": size}, "price": {"amount_minor": price}}));
    json!({
        "kind": "physical",
        "translations": [{"locale": "vi", "name": name}],
        "options": [{"code": "co", "names": {"vi": "Cỡ"}, "values": values.collect::<Value>()}],
        "variants": variants.collect::<Value>(),
    })
}

/// Bộ lọc `co` với các cỡ này.
pub(super) async fn sizes(app: &TestApp, codes: &[&str]) {
    let choices = codes.iter().map(|code| json!({"code": code, "names": {"vi": code}}));
    let body = json!({
        "kind": "choice", "code": "co", "names": {"vi": "Cỡ"}, "filterable": true,
        "choices": choices.collect::<Value>(),
    });
    ok(app, "POST", "/attributes", Some(body)).await;
}

/// Đặt giá `amount` cho biến thể đầu của `product`.
pub(super) fn price(product: &Value, amount: i64, more: Value) -> Value {
    let mut body = json!({"items": [{"variant_id": variant(product), "amount_minor": amount}]});
    for (key, value) in more.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

pub(super) fn between(from: Timestamp, to: Timestamp) -> Value {
    json!({"starts_at": from, "ends_at": to})
}
