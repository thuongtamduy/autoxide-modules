//! Test của địa chỉ và SEO, qua REST thật như `crate::tests`.

mod addresses;
mod neighbours;
mod pictures;
mod redirects;
mod seo;
mod shared_addresses;
mod sitemap;

use autoxide_testkit::TestApp;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};

use crate::tests::public;

/// Giao mọi event đang chờ (sổ tiền tố, gỡ file).
async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

async fn setting(app: &TestApp, name: &str, value: &str) -> StatusCode {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let put = app.put(&uri).token("ada").json(json!({"value": value})).send().await.unwrap();
    put.status_code()
}

/// `GET /public/resolve` với địa chỉ đúng như người đọc gõ: `product`, `301 <href>`, hay `<mã HTTP>`.
async fn at(app: &TestApp, path: &str) -> String {
    at_site(app, path, "").await
}

async fn at_site(app: &TestApp, path: &str, query: &str) -> String {
    let (status, body) = public(app, &format!("/resolve?path={path}{query}")).await;
    if status != StatusCode::OK {
        return status.as_u16().to_string();
    }
    let data = &body["data"];
    match data["result"].as_str().unwrap() {
        "redirect" => {
            format!("{} {}", data["redirect"]["status"], data["redirect"]["href"].as_str().unwrap())
        }
        kind => {
            assert_ne!(data[kind], Value::Null, "{body}");
            kind.to_owned()
        }
    }
}
