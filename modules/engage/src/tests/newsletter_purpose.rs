//! Bản tin nối với một mục đích của module `privacy`: đồng ý ghi vào sổ chung khi xác nhận, hỏi lại trước từng thư, từ chối mọi bản tin
//! thì rút. Sổ chung ở đây là đồ giả giữ đúng hợp đồng của kernel.

use autoxide_kernel::privacy::SubjectConsents;
use autoxide_kernel::time::Duration;
use serde_json::{Value, json};

use self::register::Register;
use super::newsletter::{ADA, ALL, API, PUBLIC, Site, token_in, with_mailer};
use super::newsletter_sending::state;
use super::*;

// Khối `mod … {}` ngay trong file: sổ giả trả đúng mã lỗi của module `privacy`, luật mã lỗi của core chỉ bỏ qua mã test viết ở dạng này.
#[cfg(test)]
pub(super) mod register {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use autoxide_kernel::error::Error;
    use autoxide_kernel::privacy::{CurrentNotice, Subject, SubjectConsent, SubjectConsents};
    use autoxide_kernel::tenancy::{TenantContext, TenantId};

    /// Sổ đồng ý giả: hai mục đích `newsletter`, `marketing`, thông báo của cả hai cùng số phiên bản (đổi được).
    #[derive(Default)]
    pub(crate) struct Register {
        pub(crate) version: Mutex<i32>,
        answers: Mutex<HashMap<(TenantId, String), bool>>,
    }

    impl Register {
        pub(crate) fn says(&self, tenant: TenantId, email: &str) -> Option<bool> {
            self.answers.lock().unwrap().get(&(tenant, email.to_owned())).copied()
        }

        pub(crate) fn set(&self, tenant: TenantId, email: &str, granted: bool) {
            self.answers.lock().unwrap().insert((tenant, email.to_owned()), granted);
        }
    }

    fn address(subject: &Subject) -> String {
        match subject {
            Subject::Email(email) => email.clone(),
            _ => panic!("the newsletter knows people by email"),
        }
    }

    #[autoxide_kernel::async_trait]
    impl SubjectConsents for Register {
        async fn current_notice(
            &self,
            _: &TenantContext,
            purpose: &str,
        ) -> Result<CurrentNotice, Error> {
            if !["newsletter", "marketing"].contains(&purpose) {
                return Err(Error::not_found("privacy.purpose_not_found", "No such purpose."));
            }
            Ok(CurrentNotice::new(*self.version.lock().unwrap(), "Chúng tôi gửi tin qua email."))
        }

        async fn has_subject_consent(
            &self,
            tenant: &TenantContext,
            subject: &Subject,
            _: &str,
        ) -> Result<bool, Error> {
            Ok(self.says(tenant.id(), &address(subject)) == Some(true))
        }

        async fn record_subject_consent(
            &self,
            tenant: &TenantContext,
            subject: &Subject,
            consent: SubjectConsent,
        ) -> Result<bool, Error> {
            assert!(!consent.evidence.unwrap().contains('@'));
            let granted = consent.granted_version;
            if granted.is_some_and(|version| version != *self.version.lock().unwrap()) {
                return Err(Error::conflict(
                    "privacy.notice_outdated",
                    "Another version is in use.",
                ));
            }
            self.set(tenant.id(), &address(subject), granted.is_some());
            Ok(granted.is_some())
        }

        async fn withdrawal_token(
            &self,
            _: &TenantContext,
            _: &Subject,
            _: &str,
        ) -> Result<String, Error> {
            Err(Error::internal("not used"))
        }
    }
}

pub(super) async fn site(test: &TestDatabase) -> (Site, Arc<Register>) {
    let register = Arc::new(Register::default());
    *register.version.lock().unwrap() = 1;
    let (builder, mailer) = with_mailer(test);
    let app = builder
        .provide::<dyn SubjectConsents>(register.clone())
        .user("boss", 1, &ALL)
        .publish_users()
        .build()
        .await
        .unwrap();
    let site = Site::ready(app, mailer).await;
    site.sender().await;
    (site, register)
}

pub(super) fn signup(email: &str, notice: Value) -> Value {
    let lists = json!([{"key": "weekly", "consent": true, "consent_version": 1}]);
    json!({"email": email, "lists": lists, "notice_version": notice})
}

#[tokio::test]
async fn dong_y_vao_so_chung_va_hoi_lai_truoc_tung_thu() {
    TestDatabase::run(async |test| {
        let (site, register) = site(test).await;
        let tenant = site.tenant().id();
        let weekly = site.list("weekly").await;
        // Đăng ký từ trước khi nối: không có trong sổ chung.
        site.join("old@example.com", &["weekly"]).await;
        assert_eq!(register.says(tenant, "old@example.com"), None);
        site.set("boss", "engage.newsletter_purpose", "newsletter").await;

        let shown = site.app.get(&format!("{PUBLIC}/lists")).send().await.unwrap().json();
        assert_eq!(shown["data"][0]["privacy_notice"]["version"], 1, "{shown}");
        for (notice, code) in [(Value::Null, "required"), (json!(7), "outdated")] {
            let answer = site.subscribe(signup(ADA, notice)).await;
            let error = &answer.json()["errors"][0];
            assert_eq!((&error["field"], &error["code"]), (&json!("notice_version"), &json!(code)));
        }
        for email in [ADA, "bob@example.com"] {
            let answer = site.subscribe(signup(email, json!(1))).await;
            assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
            site.work().await;
            assert_eq!(register.says(tenant, email), None, "chưa bấm link thì chưa đồng ý");
            let token = token_in(&site.mailer.last().unwrap());
            assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);
            assert_eq!(register.says(tenant, email), Some(true));
        }
        // Bob rút đồng ý ở nơi khác; bấm lại link cũ không đồng ý lại thay Bob.
        register.set(tenant, "bob@example.com", false);
        let token = token_in(&site.mailer.to("bob@example.com")[0]);
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);
        assert_eq!(register.says(tenant, "bob@example.com"), Some(false));

        let id = site.draft(weekly, "Tin").await;
        site.ok(id, "send").await;
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 1, 2, 0)));
        assert_eq!(site.ads(ADA).len(), 1);

        // Từ chối mọi bản tin thì rút ở sổ chung; bỏ một danh sách thì không.
        let refusal = json!({"email": ADA, "channel": "phone", "list_ids": [weekly]});
        site.done(&format!("{API}/refusals"), refusal).await;
        site.work().await;
        assert_eq!(register.says(tenant, ADA), Some(true));
        site.done(&format!("{API}/refusals"), json!({"email": ADA, "channel": "phone"})).await;
        site.work().await;
        assert_eq!(register.says(tenant, ADA), Some(false));

        // Không ai được đồng ý thay với thông báo người đó chưa đọc.
        let import = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z",
                            "subscribers": [{"email": "c@example.com"}]});
        let answer = site.post(&format!("{API}/lists/{weekly}/import"), Some("boss"), import).await;
        assert_eq!(answer.json()["code"], "engage.newsletter_import_needs_consent");
    })
    .await
    .unwrap();
}

/// Thông báo đổi trong lúc chờ bấm link: phải đăng ký lại. Mục đích hỏng: không nhận đăng ký, không gửi, nhưng vẫn từ chối được.
#[tokio::test]
async fn thong_bao_doi_va_muc_dich_hong() {
    TestDatabase::run(async |test| {
        let (site, register) = site(test).await;
        let weekly = site.list("weekly").await;
        site.set("boss", "engage.newsletter_purpose", "newsletter").await;
        site.subscribe(signup(ADA, json!(1))).await;
        site.work().await;
        let token = token_in(&site.mailer.last().unwrap());
        *register.version.lock().unwrap() = 2;
        let answer = site.confirm(&token).await;
        assert_eq!(answer.json()["code"], "engage.newsletter_notice_changed", "{}", answer.text());
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("pending"));
        site.subscribe(signup(ADA, json!(2))).await;
        site.work().await;
        let token = token_in(&site.mailer.last().unwrap());
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);

        site.set("boss", "engage.newsletter_purpose", "khong-co").await;
        let answer = site.subscribe(signup("bob@example.com", json!(2))).await;
        assert_eq!(answer.json()["code"], "engage.newsletter_purpose_unusable");
        let ready = site.app.get(&format!("{API}/readiness")).token("boss").send().await.unwrap();
        assert_eq!(ready.json()["data"]["missing"], json!(["engage.newsletter_purpose"]));
        let id = site.draft(weekly, "Tin").await;
        let answer = site.command(id, "send", Value::Null).await;
        assert_eq!(answer.json()["code"], "engage.newsletter_purpose_unusable");
        site.delivered(ADA, weekly, "link").await;
        let page = site.app.get(&format!("{PUBLIC}/preferences?token=link")).send().await.unwrap();
        assert_eq!(page.status_code(), StatusCode::OK, "{}", page.text());
        site.one_click("link").await;
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}

/// Khách đổi sang mục đích khác trong lúc chờ xác nhận. Thông báo của mục đích mới cũng đang ở "phiên bản 1", nhưng người đăng ký chưa đọc nó.
#[tokio::test]
async fn doi_muc_dich_trong_luc_cho_xac_nhan() {
    TestDatabase::run(async |test| {
        let (site, register) = site(test).await;
        let tenant = site.tenant().id();
        site.list("weekly").await;
        let ask = async || {
            site.mailer.clear();
            site.subscribe(signup(ADA, json!(1))).await;
            site.work().await;
            token_in(&site.mailer.last().unwrap())
        };
        site.set("boss", "engage.newsletter_purpose", "newsletter").await;
        let token = ask().await;
        site.set("boss", "engage.newsletter_purpose", "marketing").await;
        let answer = site.confirm(&token).await;
        assert_eq!(answer.json()["code"], "engage.newsletter_notice_changed");
        assert_eq!(register.says(tenant, ADA), None);
        let token = ask().await;
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);
        assert_eq!(register.says(tenant, ADA), Some(true));
    })
    .await
    .unwrap();
}

/// Khách thôi nối mục đích: không còn sổ nào để hỏi người đồng ý qua nó đã rút lại chưa, nên không gửi cho họ tới khi chính họ xác nhận lại.
#[tokio::test]
async fn bo_muc_dich_thi_phai_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (site, _) = site(test).await;
        let weekly = site.list("weekly").await;
        site.join("old@example.com", &["weekly"]).await;
        site.set("boss", "engage.newsletter_purpose", "newsletter").await;
        let ask = async |notice: Value| {
            site.mailer.clear();
            site.subscribe(signup(ADA, notice)).await;
            site.work().await;
            token_in(&site.mailer.last().unwrap())
        };
        let token = ask(json!(1)).await;
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);
        let uri = "/api/v1/kernel/settings/engage.newsletter_purpose";
        let answer = site.app.delete(uri).token("boss").send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());

        let send = async || {
            site.mailer.clear();
            let id = site.draft(weekly, "Tin").await;
            site.ok(id, "send").await;
            site.work().await;
            let mut to: Vec<_> = site.mailer.sent().into_iter().map(|mail| mail.to).collect();
            to.sort();
            to
        };
        assert_eq!(send().await, ["old@example.com"]);
        site.app.clock().advance(Duration::from_mins(1));
        let token = ask(Value::Null).await;
        assert_eq!(send().await, ["old@example.com"], "chưa bấm link thì chưa đồng ý lại");
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);
        assert_eq!(send().await, [ADA, "old@example.com"]);
    })
    .await
    .unwrap();
}
