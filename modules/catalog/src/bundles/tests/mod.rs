//! Test của combo, trên cả SQLite và PostgreSQL.

mod rules;
mod sale;
mod scope;

use autoxide_testkit::TestApp;
use serde_json::{Value, json};

use crate::tests::{id, ok, on_sale, simple};

/// Combo một biến thể, giá 150.000 đ, chưa có thành phần.
fn combo(name: &str, sku: &str) -> Value {
    let mut body = simple(name, sku);
    body["kind"] = json!("bundle");
    body["variants"][0]["price"]["amount_minor"] = json!(150_000);
    body
}

/// `{"components": …}` từ (biến thể, số lượng).
fn parts(of: &[(&Value, i32)]) -> Option<Value> {
    let list: Vec<Value> = of
        .iter()
        .map(|(variant, quantity)| json!({"variant_id": variant["id"], "quantity": quantity}))
        .collect();
    Some(json!({"components": list}))
}

fn first(product: &Value) -> &Value {
    &product["variants"][0]
}

/// Địa chỉ đặt thành phần cho biến thể đầu của `combo`.
fn slot(combo: &Value) -> String {
    format!("/products/{}/variants/{}/components", id(combo), id(first(combo)))
}

/// Combo đang bán gồm hai món đang bán: 2 × nồi, 1 × vung. Trả (combo, nồi, vung).
async fn selling(app: &TestApp) -> (Value, Value, Value) {
    let pot = on_sale(app, "ada", simple("Nồi", "NOI")).await;
    let lid = on_sale(app, "ada", simple("Vung", "VUNG")).await;
    let made = ok(app, "POST", "/products", Some(combo("Bộ nồi", "BO"))).await;
    ok(app, "PUT", &slot(&made), parts(&[(first(&pot), 2), (first(&lid), 1)])).await;
    let made = ok(app, "POST", &format!("/products/{}/put-on-sale", id(&made)), None).await;
    (made, pot, lid)
}
