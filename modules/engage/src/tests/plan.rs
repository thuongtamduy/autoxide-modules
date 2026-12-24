//! Gói dịch vụ của khách ở mức chỉ đọc (khác công tắc chỉ đọc của người vận hành, thứ không chặn job và event): việc luật bắt vẫn chạy
//! tới cùng, đồng ý và nội dung mới thì không.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::privacy::SubjectConsents;
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::{LAN, call, ok, published, ready, turn_on, write};
use super::kit::{Entitlements, Plan};
use super::newsletter::{ADA, PUBLIC, rows, token_in};
use super::newsletter_purpose::register::Register;
use super::newsletter_purpose::signup;
use super::newsletter_renewal::stub::{Answer, EVENTS, PrivacyStub, Recorded};
use super::*;
use crate::comments::entity::Thread;
use crate::newsletter::entity::{Subscriber, Subscription};

#[tokio::test]
async fn goi_chi_doc_van_tu_choi_go_va_don_duoc() {
    TestDatabase::run(async |test| {
        let (plan, register) = (Arc::new(Plan::default()), Arc::new(Register::default()));
        *register.version.lock().unwrap() = 1;
        let mailer = Arc::new(FakeMailer::new());
        let everything = [&super::newsletter::ALL[..], &super::comments::ALL[..]].concat();
        let app = with_mail(test, mailer.clone())
            .provide::<dyn Entitlements>(plan.clone())
            .provide::<dyn SubjectConsents>(register.clone())
            .module(PrivacyStub)
            .tenant("a")
            .domain("a", "a.example.com")
            .user_in("a", "boss", 1, &everything)
            .user_in("a", "lan", LAN, &[])
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        for (name, value) in [
            ("engage.link.newsletter_confirm", "https://a.example.com/ok?token={token}"),
            ("engage.newsletter_sender_name", "Shop"),
            ("engage.newsletter_purpose", "newsletter"),
        ] {
            super::comments::setting(&app, "boss", name, value).await;
        }
        let list = json!({"key": "weekly", "name": "Tin", "locale": "vi", "public": true, "consent_text": "Đồng ý."});
        ok(&app, "POST", "/engage/newsletter/lists", "boss", Some(list)).await;
        let work = async || while app.run_jobs().await.unwrap() > 0 {};
        let ask = async |email: &str| {
            let body = Some(signup(email, json!(1)));
            ok(&app, "POST", "/engage/public/newsletter/subscribe", "boss", body).await;
            work().await;
            json!({"token": token_in(&mailer.last().unwrap())})
        };
        let confirm = async |token: Value| {
            let uri = format!("{PUBLIC}/confirm");
            let answer = app.post(&uri).host("api.example.com").json(token).send().await.unwrap();
            (answer.status_code(), answer.json()["code"].clone())
        };
        assert_eq!(confirm(ask(ADA).await).await.0, StatusCode::OK);
        assert_eq!(register.says(a.id(), ADA), Some(true));
        let lan = ask("lan@example.com").await;
        ok(&app, "POST", "/engage/public/newsletter/confirm", "lan", Some(lan)).await;
        let waiting = ask("eve@example.com").await;
        turn_on(&app, "boss").await;
        let entry = published(&app, "boss", "bai", None).await;
        ready(&app, &a, "lan", LAN, "Lan").await;
        write(&app, "lan", &entry, "Chào").await;
        ok(&app, "DELETE", &format!("/content/entries/{entry}"), "boss", None).await;

        plan.lock();
        // Không nhận gì mới.
        let (status, code) = confirm(waiting).await;
        assert_eq!((status, code), (StatusCode::FORBIDDEN, json!("tenant_read_only")));
        let body = Some(signup("moi@example.com", json!(1)));
        let (status, _) =
            call(&app, "POST", "/engage/public/newsletter/subscribe", "boss", body).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Từ chối ghi hộ: có hiệu lực, và job rút đồng ý ở sổ chung chạy.
        let refusal = Some(json!({"email": ADA, "channel": "phone"}));
        ok(&app, "POST", "/engage/newsletter/refusals", "boss", refusal).await;
        work().await;
        assert_eq!(register.says(a.id(), ADA), Some(false));
        // Bài bị xoá ngay trước khi khoá: luồng bình luận vẫn được đóng và hẹn xoá. Rút đồng ý ở trang tài khoản (event của `privacy`)
        // cũng phải tới nơi.
        let outbox = Outbox::standalone("privacy", EVENTS);
        let transaction = a.db().begin_write().await.unwrap();
        let after = Answer {
            user_id: Some(Uuid::from_u128(LAN)),
            purpose_key: "newsletter".to_owned(),
            granted: false,
            channel: "web".to_owned(),
        };
        let event = Recorded { before: None, after };
        outbox.record(&transaction, &a, Actor::system(), None, &event).await.unwrap();
        transaction.commit().await.unwrap();
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let people: Vec<Subscriber> = rows(&app).await;
        let lan = people.iter().find(|row| row.email == "lan@example.com").unwrap();
        let all: Vec<Subscription> = rows(&app).await;
        let hers = all.iter().find(|row| row.subscriber_id == lan.id).unwrap();
        assert_eq!(hers.status, "unsubscribed");
        let threads: Vec<Thread> = a.db().read_latest().find::<Thread>().all().await.unwrap();
        assert!(threads.len() == 1 && threads[0].entry_deleted, "{threads:?}");
    })
    .await
    .unwrap();
}
