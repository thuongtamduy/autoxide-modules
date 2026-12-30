//! Ô tìm, gợi ý, từ đồng nghĩa, trên cả SQLite và PostgreSQL.

mod finder;
mod finding;
mod moved_units;
mod suggest;
mod synonyms;

use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use crate::price_plans::tests::World;
use crate::tests::{
    Tree, app, id, ok, ok_as, on_sale, public, public_names, refused, send, simple,
};

/// Chạy hết event và job đang chờ.
pub(super) async fn settle(app: &TestApp) {
    while app.deliver_events().await.unwrap() > 0 {}
    while app.run_jobs().await.unwrap() > 0 {}
}

/// Tên các hàng `q` tìm ra, khớp nhất trước.
pub(super) async fn found(app: &TestApp, q: &str) -> Vec<String> {
    public_names(app, &format!("/products?locale=vi&q={}", encoded(q))).await
}

pub(super) fn encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => char::from(byte).to_string(),
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

/// `/public/product-suggestions?q=…`: (tên hàng, tên hãng).
pub(super) async fn suggested(app: &TestApp, q: &str, more: &str) -> (Vec<String>, Vec<String>) {
    let uri = format!("/product-suggestions?locale=vi&q={}{more}", encoded(q));
    let (status, body) = public(app, &uri).await;
    assert!(status.is_success(), "{uri}: {body}");
    let names = |of: &str| {
        let all = body["data"][of].as_array().unwrap().iter();
        all.map(|one| one["name"].as_str().unwrap().to_owned()).collect()
    };
    (names("products"), names("brands"))
}

pub(super) fn terms(terms: &[&str]) -> Option<Value> {
    Some(json!({ "terms": terms }))
}

/// Một nút của `tenant` vừa đổi cha: giao event của core cho bên tính lại danh sách, rồi chạy hết việc nó xếp.
pub(crate) async fn unit_moved(app: &TestApp, tenant: &autoxide_kernel::tenancy::TenantContext) {
    use super::refresh::{Moved, Refresher, UNIT_MOVED};
    use autoxide_kernel::event::{Delivered, EventHandler as _};
    let jobs = autoxide_kernel::job::JobQueue::new("catalog");
    let event = Delivered::new(tenant.clone(), "organizations", UNIT_MOVED, json!({}));
    Moved(Refresher::new(jobs)).handle(&event).await.unwrap();
    crate::tests::whole::settle(app).await;
}
