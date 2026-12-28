//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL.
//! Chạy trên cả hai — `./check.sh` làm việc đó. Mỗi phần một file test riêng (`forms.rs`, `newsletter.rs`…).
//!
//! `TestApp` dựng module như server (migration → `start` → route và tool → các lớp HTTP của core) cùng module `content`
//! và một hộp thư giả, rồi gọi qua REST và MCP thật.

mod base;
mod comments;
mod comments_events;
mod comments_forgotten;
mod comments_moderation;
mod comments_orgs;
mod comments_privacy;
mod duties;
mod find;
mod forms;
mod forms_inbox;
mod forms_isolation;
mod forms_privacy;
mod forms_submit;
mod limits;
mod missed;
mod newsletter;
mod newsletter_access;
mod newsletter_files;
mod newsletter_pace;
mod newsletter_privacy;
mod newsletter_purpose;
mod newsletter_renewal;
mod newsletter_sending;
mod newsletter_tenants;
mod newsletter_tools;
mod newsletter_units;
mod notices;
mod plan;
mod relocation;
mod relocation_comments;
mod relocation_newsletter;
mod subjects;
mod upgrade;
mod upgrade_arrivals;

use std::sync::Arc;

use autoxide_kernel::access::AccountVerification;
use autoxide_kernel::mail::Mailer;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{
    FakeAccountVerification, FakeMailer, FakeTenantSettings, TestApp, TestAppBuilder, TestDatabase,
};

/// Thứ module cần từ module khác, dạng giả: hộp thư `mailer`, và sổ xác thực tài khoản (lấy lại bằng
/// `app.api::<FakeAccountVerification>()`). Chưa có module nào: bên gọi thêm theo thứ tự khởi động.
fn provided(test: &TestDatabase, mailer: Arc<FakeMailer>) -> TestAppBuilder<'_> {
    let accounts = Arc::new(FakeAccountVerification::default());
    TestApp::builder(test)
        .provide::<dyn Mailer>(mailer)
        .provide::<dyn AccountVerification>(accounts.clone())
        .provide::<FakeAccountVerification>(accounts)
        // Test điền form ngay lập tức; người thật thì không (gửi trong 3 giây bị giữ lại).
        .setting("AUTOXIDE_ANTISPAM_MIN_FILL_SECONDS", "0")
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
        // Địa chỉ công khai `https` là máy chủ chạy thật: core đòi khoá đặt sẵn. Khoá này chỉ dùng trong test.
        .setting("AUTOXIDE_SECRET_KEY", "khoa-chi-dung-trong-test-0123456789-abcdef")
}

/// App có module `content`, `engage` và hộp thư giả; mỗi file test thêm người dùng, khách, cài đặt của mình rồi `build`.
pub(crate) fn builder(test: &TestDatabase) -> TestAppBuilder<'_> {
    with_mail(test, Arc::new(FakeMailer::new()))
}

/// Như [`builder`], với hộp thư giả `mailer` để test đọc thư.
fn with_mail(test: &TestDatabase, mailer: Arc<FakeMailer>) -> TestAppBuilder<'_> {
    provided(test, mailer).module(content::module()).module(crate::module())
}

/// Token của form công khai `scope`, như trang web lấy lúc hiện form cho người chưa đăng nhập.
async fn form_token(app: &TestApp, scope: &str) -> String {
    let uri = format!("/api/v1/antispam/token?scope={scope}");
    let answer = app.get(&uri).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"]["token"].as_str().unwrap().to_owned()
}

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::access::{Grant, Principal, Scope};
    use autoxide_kernel::tenancy::OrgId;
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::access::StepUp;
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
    use uuid::Uuid;

    /// Người có `names` ở nhánh `unit`, đăng nhập đã lâu, và khách bắt `marked` phải xác nhận lại đăng nhập.
    pub(super) fn stale(user: u128, names: &[&str], unit: OrgId, marked: &str) -> Principal {
        let grants =
            names.iter().map(|name| ((*name).to_owned(), Grant::new(unit, Scope::Subtree)));
        let step_up = StepUp::new(None, Duration::from_mins(15));
        Principal::with_grants(Uuid::from_u128(user), grants)
            .with_step_up(step_up.with_marked([marked.to_owned()]))
    }

    /// Giao mọi event đang chờ, như bộ phát của máy chủ.
    pub(super) async fn deliver(app: &autoxide_testkit::TestApp) {
        while app.deliver_events().await.unwrap() > 0 {}
    }
}
