//! Test của module, trên database `TEST_DATABASE_URL` chọn: không đặt là SQLite, URL `postgres://…` là PostgreSQL.
//! Chạy trên cả hai — `./check.sh` làm việc đó. Mỗi phần một file test riêng (`forms.rs`, `newsletter.rs`…).
//!
//! `TestApp` dựng module như server (migration → `start` → route và tool → các lớp HTTP của core) cùng module `content`
//! và một hộp thư giả, rồi gọi qua REST và MCP thật.

mod base;
mod comments;
mod comments_events;
mod comments_moderation;
mod comments_orgs;
mod comments_privacy;
mod duties;
mod forms;
mod forms_inbox;
mod forms_isolation;
mod forms_privacy;
mod forms_submit;
mod limits;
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
mod subjects;
mod upgrade;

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
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use autoxide_kernel::access::{Grant, Principal, Scope};
    use autoxide_kernel::error::Error;
    use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId};
    use autoxide_kernel::time::Duration;
    use autoxide_kernel::unstable::access::StepUp;
    pub(super) use autoxide_kernel::unstable::db::SqlQueries;
    pub(super) use autoxide_kernel::unstable::entitlement::Entitlements;
    use autoxide_kernel::unstable::entitlement::{Limit, TenantAccess, TenantEntitlements};
    pub(super) use autoxide_kernel::unstable::tenancy::OrgNodes;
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
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
    }

    /// Đứng thay module `organizations`: nút nào có trong cây thì gắn được tên miền (đã xin core, `docs/CORE-REQUESTS.md`).
    pub(super) struct Nodes;

    #[autoxide_kernel::async_trait]
    impl OrgNodes for Nodes {
        async fn has_node(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error> {
            OrgTree::contains(&tenant.db().read_latest(), tenant.id(), org).await
        }
    }

    /// Gói dịch vụ giả của mọi khách (trừ khách mặc định): bật đủ module; khoá thì khách chỉ đọc.
    #[derive(Default)]
    pub(super) struct Plan(AtomicBool);

    impl Plan {
        pub(super) fn lock(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[autoxide_kernel::async_trait]
    impl Entitlements for Plan {
        async fn snapshot(&self, _: TenantId) -> Result<Arc<TenantEntitlements>, Error> {
            let mut plan =
                TenantEntitlements::default().enable_module("content").enable_module("engage");
            if self.0.load(Ordering::SeqCst) {
                plan.access = TenantAccess::ReadOnly;
            }
            Ok(Arc::new(plan))
        }

        async fn reserve(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
            Ok(())
        }

        async fn confirm(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
            Ok(())
        }

        async fn release(&self, _: TenantId, _: &Limit, _: &str) -> Result<(), Error> {
            Ok(())
        }

        async fn record_usage(&self, _: TenantId, _: &Limit, _: i64, _: &str) -> Result<(), Error> {
            Ok(())
        }
    }
}
