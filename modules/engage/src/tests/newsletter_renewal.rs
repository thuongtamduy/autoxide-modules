//! Đồng ý trong sổ chung của `privacy` mất hiệu lực rồi có lại: người đang nhận đăng ký lại được, link đã bấm không đồng ý thay ai, và
//! rút đồng ý hay phản đối ở trang tài khoản dừng bản tin.

use autoxide_kernel::event::Outbox;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::privacy::SubjectConsents;
use autoxide_kernel::time::Duration;
use serde_json::json;
use uuid::Uuid;

use self::stub::{Answer, EVENTS, PrivacyStub, Recorded, Restricted};
use super::newsletter::{ADA, ALL, API, PUBLIC, Site, rows, token_in};
use super::newsletter_purpose::register::Register;
use super::newsletter_purpose::{signup, site};
use super::*;
use crate::newsletter::WithdrawConsent;
use crate::newsletter::entity::{Blocked, Consent, Subscription};

impl Site {
    fn later(&self) {
        self.app.clock().advance(Duration::from_secs(60));
    }

    /// ADA gửi form với phiên bản thông báo `notice` rồi bấm link; `false`: không có thư nào để bấm.
    async fn agree(&self, notice: i32) -> bool {
        self.later();
        self.mailer.clear();
        let answer = self.subscribe(signup(ADA, json!(notice))).await;
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        self.work().await;
        let Some(mail) = self.mailer.last() else { return false };
        self.later();
        let answer = self.confirm(&token_in(&mail)).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        true
    }
}

#[tokio::test]
async fn nguoi_dang_nhan_dong_y_lai_duoc() {
    TestDatabase::run(async |test| {
        let (site, register) = site(test).await;
        let tenant = site.tenant().id();
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        site.set("boss", "engage.newsletter_purpose", "newsletter").await;

        // Nhận từ trước khi khách nối mục đích.
        assert!(site.agree(1).await);
        assert_eq!(register.says(tenant, ADA), Some(true));
        // Đồng ý đang có hiệu lực thì không hỏi lại.
        assert!(!site.agree(1).await);
        // Thông báo mới phải xin lại, hay chính họ rút ở nơi khác rồi đổi ý.
        for version in [2, 2] {
            *register.version.lock().unwrap() = version;
            register.set(tenant, ADA, false);
            // Một hộp thư nhận tối đa ba thư xác nhận mỗi ngày.
            site.app.clock().advance(Duration::from_days(1));
            assert!(site.agree(version).await);
            assert_eq!(register.says(tenant, ADA), Some(true));
        }
        // Link đã bấm rồi: bấm lại không đồng ý thay người vừa rút.
        let used = token_in(&site.mailer.last().unwrap());
        register.set(tenant, ADA, false);
        site.later();
        assert_eq!(site.confirm(&used).await.status_code(), StatusCode::OK);
        assert_eq!(register.says(tenant, ADA), Some(false));
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("subscribed"));
        assert_eq!(site.log().await, ["confirmed"; 4]);
    })
    .await
    .unwrap();
}

/// Lời từ chối còn nằm trong hàng đợi mà người đó đã đăng ký và xác nhận lại: job chạy trễ không rút đồng ý mới.
#[tokio::test]
async fn rut_tre_khong_xoa_dong_y_moi() {
    TestDatabase::run(async |test| {
        let (site, register) = site(test).await;
        let tenant = site.tenant().id();
        site.list("weekly").await;
        site.set("boss", "engage.newsletter_purpose", "newsletter").await;
        assert!(site.agree(1).await);
        site.later();
        site.done(&format!("{API}/refusals"), json!({"email": ADA, "channel": "phone"})).await;
        site.work().await;
        assert_eq!(register.says(tenant, ADA), Some(false));
        assert!(site.agree(1).await);
        // Hàng đợi giao lại job của lần từ chối cũ.
        let log: Vec<Consent> = rows(&site.app).await;
        let refused = log.iter().find(|row| row.action == "unsubscribed").unwrap();
        let queue = JobQueue::new("engage");
        let transaction = site.tenant().db().begin_write().await.unwrap();
        let late = WithdrawConsent { operation_id: refused.operation_id };
        queue.enqueue(&transaction, &site.tenant(), &late, Default::default()).await.unwrap();
        transaction.commit().await.unwrap();
        site.work().await;
        assert_eq!(register.says(tenant, ADA), Some(true));
    })
    .await
    .unwrap();
}

/// `privacy` ghi lời rút của người có tài khoản cho TÀI KHOẢN, không cho địa chỉ.
#[tokio::test]
async fn rut_o_trang_tai_khoan_thi_ngung_ban_tin() {
    TestDatabase::run(async |test| {
        let (register, mailer) = (Arc::new(Register::default()), Arc::new(FakeMailer::new()));
        *register.version.lock().unwrap() = 1;
        let app = provided(test, mailer.clone())
            .provide::<dyn SubjectConsents>(register.clone())
            .module(PrivacyStub)
            .module(content::module())
            .module(crate::module())
            .user("boss", 1, &ALL)
            .user("ada", 0xada, &[])
            .build()
            .await
            .unwrap();
        let site = Site::ready(app, mailer).await;
        let tenant = site.tenant();
        let weekly = site.list("weekly").await;
        site.set("boss", "engage.newsletter_purpose", "newsletter").await;
        let (ada, other) = (Uuid::from_u128(0xada), Uuid::from_u128(0xb0b));
        let join = async || {
            site.later();
            site.mailer.clear();
            site.subscribe(signup(ADA, json!(1))).await;
            site.work().await;
            let token = token_in(&site.mailer.last().unwrap());
            let uri = format!("{PUBLIC}/confirm");
            let answer = site.post(&uri, Some("ada"), json!({"token": token})).await;
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            site.later();
        };
        let status = async || site.status_of(ADA, weekly).await.unwrap();
        let hear = async |event: Heard| {
            let outbox = Outbox::standalone("privacy", EVENTS);
            let transaction = tenant.db().begin_write().await.unwrap();
            let by = autoxide_kernel::event::Actor::system();
            match event {
                Heard::Answer(event) => {
                    outbox.record(&transaction, &tenant, by, None, &event).await.unwrap()
                }
                Heard::Restriction(event) => {
                    outbox.record(&transaction, &tenant, by, None, &event).await.unwrap()
                }
            }
            transaction.commit().await.unwrap();
            while site.app.deliver_events().await.unwrap() > 0 {}
            site.work().await;
        };
        let by = |channel: &str, user: Uuid, purpose: &str, granted: bool| {
            let after = Answer {
                user_id: Some(user),
                purpose_key: purpose.to_owned(),
                granted,
                channel: channel.to_owned(),
                consent_remains: false,
            };
            Heard::Answer(Recorded { before: None, after })
        };
        let answer = |user, purpose, granted| by("web", user, purpose, granted);
        // Người đại diện rút phần của mình mà đồng ý của chính người đó vẫn tính.
        let partly = Heard::Answer(Recorded {
            before: None,
            after: Answer {
                user_id: Some(ada),
                purpose_key: "newsletter".to_owned(),
                granted: false,
                channel: "web".to_owned(),
                consent_remains: true,
            },
        });
        join().await;
        // Người khác, mục đích khác, một lần đồng ý, hay rút một phần: không phải lời từ chối.
        for event in [
            partly,
            answer(other, "newsletter", false),
            answer(ada, "khac", false),
            answer(ada, "newsletter", true),
        ] {
            hear(event).await;
            assert_eq!(status().await, "subscribed");
        }
        hear(answer(ada, "newsletter", false)).await;
        assert_eq!(status().await, "unsubscribed");
        assert_eq!(register.says(tenant.id(), ADA), Some(false));
        // Đăng ký lại rồi phản đối MỌI mục đích.
        join().await;
        assert_eq!(status().await, "subscribed");
        hear(Heard::Restriction(Restricted { user_id: ada, purpose_key: None })).await;
        assert_eq!(status().await, "unsubscribed");

        // Một hộp thư nhận tối đa ba thư xác nhận mỗi ngày.
        site.app.clock().advance(Duration::from_days(1));
        // Core vô hiệu đồng ý (người đại diện vừa được ghi): dừng thư và rút cả đồng ý của địa chỉ, nhưng không phải lời từ chối nên không có thư báo.
        join().await;
        assert_eq!(
            (status().await, register.says(tenant.id(), ADA)),
            ("subscribed".to_owned(), Some(true))
        );
        let blocked = rows::<Blocked>(&site.app).await.len();
        site.mailer.clear();
        hear(by("voided", ada, "newsletter", false)).await;
        assert_eq!(
            (status().await, register.says(tenant.id(), ADA)),
            ("unsubscribed".to_owned(), Some(false))
        );
        assert!(site.mailer.last().is_none());
        assert_eq!(rows::<Blocked>(&site.app).await.len(), blocked);
        let log: Vec<Consent> = rows(&site.app).await;
        assert!(log.iter().any(|row| row.channel == "voided" && row.action == "unsubscribed"));
        // Chỉ đăng ký và xác nhận lại mới nhận tiếp; event cũ giao lại không gỡ đồng ý mới.
        join().await;
        assert_eq!(
            (status().await, register.says(tenant.id(), ADA)),
            ("subscribed".to_owned(), Some(true))
        );
        // Đã rời danh sách bằng huỷ một chạm (sổ chung chưa đổi) rồi mới bị vô hiệu: đồng ý ở sổ chung cũng phải bị rút.
        let write = tenant.db().begin_write().await.unwrap();
        let gone = Subscription::STATUS.eq("subscribed".to_owned());
        let update = write.update::<Subscription>().filter(gone);
        update.set(Subscription::STATUS, "unsubscribed".to_owned()).exec().await.unwrap();
        write.commit().await.unwrap();
        hear(by("voided", ada, "newsletter", false)).await;
        assert_eq!(register.says(tenant.id(), ADA), Some(false));
    })
    .await
    .unwrap();
}

enum Heard {
    Answer(Recorded),
    Restriction(Restricted),
}

// Khối `mod … {}` ngay trong file: luật dịch của core chỉ bỏ qua mã test viết ở dạng này.
#[cfg(test)]
pub(super) mod stub {
    use autoxide_kernel::error::Error;
    use autoxide_kernel::event::{Event, EventInfo};
    use autoxide_kernel::http::Schema;
    use autoxide_kernel::migration::{HelperTable, Plan, drop_helper_tables, helper_tables};
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use serde::Serialize;
    use uuid::Uuid;

    /// Module giả mang tên `privacy`: chỉ để phát hai event như module `privacy` của core (`modules/privacy/src/events.rs`, chỉ các trường
    /// `engage` đọc).
    pub(crate) struct PrivacyStub;

    /// A consent that was recorded.
    #[derive(Serialize, Schema)]
    pub(crate) struct Recorded {
        pub before: Option<Answer>,
        pub after: Answer,
    }

    /// An answer to a purpose.
    #[derive(Serialize, Schema)]
    pub(crate) struct Answer {
        pub user_id: Option<Uuid>,
        pub purpose_key: String,
        pub granted: bool,
        pub channel: String,
        pub consent_remains: bool,
    }

    /// Processing must pause.
    #[derive(Serialize, Schema)]
    pub(crate) struct Restricted {
        pub user_id: Uuid,
        pub purpose_key: Option<String>,
    }

    impl Event for Recorded {
        const NAME: &'static str = "privacy.consent_recorded";
    }

    impl Event for Restricted {
        const NAME: &'static str = "privacy.processing_restricted";
    }

    pub(crate) const EVENTS: [EventInfo; 2] = [
        EventInfo::of::<Recorded>("A consent was recorded."),
        EventInfo::of::<Restricted>("Processing must pause."),
    ];

    struct Tables;

    impl autoxide_kernel::migration::Migration for Tables {
        fn name(&self) -> &'static str {
            "m0001_events"
        }

        fn up(&self, plan: &mut Plan) {
            helper_tables(plan, "privacy", &[HelperTable::Events]);
        }

        fn down(&self, plan: &mut Plan) {
            drop_helper_tables(plan, "privacy", &[HelperTable::Events]);
        }
    }

    impl Module for PrivacyStub {
        fn manifest(&self) -> Manifest {
            Manifest::new("privacy", "Stand-in for the privacy module.")
                .migrations(|| vec![Box::new(Tables)])
                .events(EVENTS)
        }

        fn start(&mut self, _context: &mut StartContext<'_>) -> Result<(), Error> {
            Ok(())
        }
    }
}
