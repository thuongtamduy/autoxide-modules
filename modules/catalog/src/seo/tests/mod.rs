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

use self::kit::stored;

/// Giao mọi event đang chờ (sổ tiền tố, gỡ file).
async fn deliver(app: &TestApp) {
    while app.deliver_events().await.unwrap() > 0 {}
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

/// Chỗ test dùng phần thử nghiệm của core: khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::time::Timestamp;
    use autoxide_kernel::unstable::db::SqlQueries as _;
    use autoxide_testkit::TestApp;
    use autoxide_testkit::http::StatusCode;

    /// Cài đặt `name` của khách mặc định đã là `value` (`None`: chưa đặt) mà không qua bộ kiểm lúc lưu: có từ trước bộ kiểm, hay một trang được đăng đúng
    /// lúc đang lưu. Rồi lưu lại một cài đặt khác đúng như đang có, để bộ nhớ đệm được đọc lại và có event chờ giao.
    pub(super) async fn stored(app: &TestApp, name: &str, value: Option<&str>) {
        let owner = app.default_tenant().id().as_uuid();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        // raw-sql: bảng của kernel không có record công khai.
        let old = "DELETE FROM kernel_tenant_settings WHERE tenant_id = :owner AND name = :name";
        write.sql(old).bind("owner", owner).bind("name", name.to_owned()).execute().await.unwrap();
        if let Some(value) = value {
            let new = "INSERT INTO kernel_tenant_settings (tenant_id, name, value, secret, updated_at) \
                       VALUES (:owner, :name, :value, :secret, :now)";
            let new = write
                .sql(new)
                .bind("owner", owner)
                .bind("name", name.to_owned())
                .bind("value", value.to_owned());
            new.bind("secret", false).bind("now", Timestamp::now()).execute().await.unwrap();
        }
        write.commit().await.unwrap();
        let same = super::setting(app, "content.category_prefix", "/chuyen-muc").await;
        assert_eq!(same, StatusCode::OK);
    }
}
