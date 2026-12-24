//! Đợt gửi bản tin: thư đủ nhãn và chân theo luật, mỗi người một thư, kiểm lại ngay trước từng thư, trần 3 thư / 24 giờ, hẹn giờ,
//! tạm dừng / huỷ, job chạy lại và chạy đồng thời. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestResponse;
use serde_json::{Value, json};
use uuid::Uuid;

use self::stub::{MailStub, RETURNED, Returned};
use super::newsletter::{ADA, ALL, API, PUBLIC, Site, rows, with_mailer};
use super::*;
use crate::newsletter::RunCampaign;
use crate::newsletter::entity::{Blocked, Campaign, Delivery};

const HOUR: Duration = Duration::from_hours(1);

impl Site {
    /// Mọi cài đặt luật bắt phải có trước khi gửi.
    pub(super) async fn sender(&self) {
        for (name, value) in [
            (
                "engage.link.newsletter_preferences",
                "https://shop.example.com/newsletter/me?token={token}",
            ),
            ("engage.newsletter_sender_phone", "1900 0000"),
            ("engage.newsletter_sender_email", "Tin@Example.com"),
            ("engage.newsletter_sender_address", "1 Đường Ví Dụ <Quận 1>"),
            ("engage.newsletter_sender_social", "https://social.example.com/vidu"),
        ] {
            self.set("boss", name, value).await;
        }
    }

    pub(super) async fn draft(&self, list: Uuid, subject: &str) -> Uuid {
        let body = json!({
            "list_id": list, "subject": subject, "body_text": "Chào bạn, tuần này có hàng mới.",
            "body_html": "<p onclick=\"x()\">Hàng <b>mới</b><script>x()</script></p>",
        });
        let made = self.done(&format!("{API}/campaigns"), body).await;
        made["id"].as_str().unwrap().parse().unwrap()
    }

    pub(super) async fn command(&self, id: Uuid, command: &str, body: Value) -> TestResponse {
        let uri = format!("{API}/campaigns/{id}/{command}");
        let request = self.app.post(&uri).token("boss").header("if-match", "*");
        let request = if body.is_null() { request } else { request.json(body) };
        request.send().await.unwrap()
    }

    pub(super) async fn ok(&self, id: Uuid, command: &str) {
        let answer = self.command(id, command, Value::Null).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{command}: {}", answer.text());
    }

    pub(super) async fn campaign(&self, id: Uuid) -> Value {
        let uri = format!("{API}/campaigns/{id}");
        self.app.get(&uri).token("boss").send().await.unwrap().json()["data"].clone()
    }

    /// (trạng thái, chờ, đã gửi, bỏ qua, hỏng).
    pub(super) async fn state(&self, id: Uuid) -> (String, i64, i64, i64, i64) {
        let campaign = self.campaign(id).await;
        let number = |name: &str| campaign["progress"][name].as_i64().unwrap();
        let status = campaign["status"].as_str().unwrap().to_owned();
        (status, number("pending"), number("sent"), number("skipped"), number("failed"))
    }

    /// Thư quảng cáo đã gửi tới `email`.
    pub(super) fn ads(&self, email: &str) -> Vec<autoxide_kernel::mail::Mail> {
        let mut mails = self.mailer.to(email);
        mails.retain(|mail| mail.subject.starts_with("[QC]"));
        mails
    }
}

pub(super) fn state(status: &str, counts: (i64, i64, i64, i64)) -> (String, i64, i64, i64, i64) {
    (status.to_owned(), counts.0, counts.1, counts.2, counts.3)
}

#[tokio::test]
async fn thu_du_nhan_chan_thu_va_ba_cach_tu_choi() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        // Chưa xác nhận thì không nhận.
        site.sign_up("later@example.com", &["weekly"]).await;
        site.work().await;
        site.mailer.clear();
        let id = site.draft(weekly, "[QC] [ad] Hàng mới").await;
        site.ok(id, "send").await;
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 1, 0, 0)));
        assert_eq!(site.mailer.sent().len(), 1);
        let mail = site.ads(ADA).remove(0);
        assert_eq!(mail.subject, "[QC] Hàng mới");
        assert_eq!(mail.reply_to.as_deref(), Some("tin@example.com"));

        // Thông tin người gửi liền trước phần từ chối, phần từ chối ở cuối.
        let text = &mail.text;
        let order = [
            "Chào bạn",
            "Người gửi: Cửa hàng Ví Dụ",
            "Điện thoại: 1900 0000",
            "Email: tin@example.com",
            "1 Đường Ví Dụ <Quận 1>",
            "Website: https://shop.example.com",
            "https://social.example.com/vidu",
            "quyền từ chối mọi thư quảng cáo",
            "Qua website: https://shop.example.com/newsletter/me?token=",
            "Qua email: viết cho tin@example.com",
            "Qua điện thoại: gọi 1900 0000",
        ];
        let places: Vec<usize> = order
            .iter()
            .map(|part| text.find(part).unwrap_or_else(|| panic!("{part}: {text}")))
            .collect();
        assert!(places.is_sorted(), "{text}");
        let html = mail.html.as_deref().unwrap();
        assert!(html.contains("<p>Hàng <b>mới</b></p>"), "{html}");
        // Bảng căn trái trong thân không kéo chân thư lên nằm cạnh.
        assert!(
            html.contains("<hr style=\"clear:both\">\n<p style=\"clear:both\">Người gửi"),
            "{html}"
        );
        assert!(html.contains("1 Đường Ví Dụ &lt;Quận 1&gt;") && !html.contains("script"));
        assert!(html.contains("<a href=\"https://shop.example.com/newsletter/me?token="));

        // Header huỷ một chạm dùng được thật.
        let header = |name: &str| {
            mail.headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .unwrap()
        };
        assert_eq!(header("List-Unsubscribe-Post"), "List-Unsubscribe=One-Click");
        let link = header("List-Unsubscribe");
        let start = format!("<https://api.example.com{PUBLIC}/unsubscribe?token=");
        let token = link.strip_prefix(&start).unwrap().strip_suffix('>').unwrap();
        assert!(html.contains(token) && text.contains(token));
        assert!(mail.header_problems().is_empty());
        let page =
            site.app.get(&format!("{PUBLIC}/preferences?token={token}")).send().await.unwrap();
        assert_eq!(page.status_code(), StatusCode::OK);
        site.one_click(token).await;
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("unsubscribed"));
        // Đợt đã gửi là bằng chứng: không sửa, không xoá, không gửi lại.
        assert_eq!(site.command(id, "send", Value::Null).await.status_code(), StatusCode::CONFLICT);
        let delete = site.app.delete(&format!("{API}/campaigns/{id}")).token("boss");
        let answer = delete.header("if-match", "*").send().await.unwrap();
        assert_eq!(answer.json()["code"], "engage.newsletter_campaign_status");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thieu_thong_tin_nguoi_gui_thi_khong_gui_duoc() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        site.mailer.clear();
        let id = site.draft(weekly, "Hàng mới").await;
        let ready = format!("{API}/readiness");
        let shown = site.app.get(&ready).token("boss").send().await.unwrap().json();
        assert_eq!(shown["data"]["missing"].as_array().unwrap().len(), 4, "{shown}");
        let at = json!({"at": "2026-12-23T00:00:00Z"});
        for (command, body) in
            [("send", Value::Null), ("schedule", at), ("test", json!({"email": ADA}))]
        {
            let answer = site.command(id, command, body).await;
            assert_eq!(answer.status_code(), StatusCode::CONFLICT, "{command}: {}", answer.text());
            assert_eq!(answer.json()["code"], "engage.newsletter_sender_incomplete");
        }
        assert_eq!(site.state(id).await.0, "draft");
        site.sender().await;
        let shown = site.app.get(&ready).token("boss").send().await.unwrap().json();
        assert_eq!(shown["data"], json!({"ready": true, "missing": []}));

        // Hẹn xong mới bỏ mất một mục: đến giờ cũng không gửi.
        let answer = site.command(id, "schedule", json!({"at": "2026-12-22T05:00:00Z"})).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let phone = "/api/v1/kernel/settings/engage.newsletter_sender_phone";
        assert!(
            site.app.delete(phone).token("boss").send().await.unwrap().status_code().is_success()
        );
        site.app.clock().advance(Duration::from_hours(3));
        site.work().await;
        let campaign = site.campaign(id).await;
        assert_eq!(campaign["status"], "failed");
        assert_eq!(campaign["error_code"], "engage.newsletter_sender_incomplete");
        assert!(site.mailer.sent().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_thu_chi_toi_nguoi_cua_minh() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        site.set("boss", "engage.newsletter_test_emails", "Bien.Tap@example.com, b@example.com")
            .await;
        let weekly = site.list("weekly").await;
        let id = site.draft(weekly, "Hàng mới").await;
        for (email, status) in [
            ("bien.tap@example.com", StatusCode::NO_CONTENT),
            ("tin@example.com", StatusCode::NO_CONTENT),
            (ADA, StatusCode::UNPROCESSABLE_ENTITY),
        ] {
            let answer = site.command(id, "test", json!({"email": email})).await;
            assert_eq!(answer.status_code(), status, "{email}: {}", answer.text());
        }
        assert_eq!(site.mailer.sent().len(), 2);
        // Người của mình đã từ chối thì cũng không nhận.
        site.done(&format!("{API}/blocked"), json!({"email": "b@example.com"})).await;
        let answer = site.command(id, "test", json!({"email": "b@example.com"})).await;
        assert_eq!(answer.json()["errors"][0]["code"], "blocked", "{}", answer.text());
        let uri = format!("{API}/campaigns/{id}/preview");
        let preview = site.app.get(&uri).token("boss").send().await.unwrap().json();
        assert_eq!(preview["data"]["subject"], "[QC] Hàng mới");
        assert_eq!(preview["data"]["html"], json!(site.mailer.sent()[0].html));
        assert!(rows::<Delivery>(&site.app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Trần 3 thư quảng cáo / địa chỉ / 24 giờ TRƯỢT, mọi danh sách cộng lại; thư quá trần hoãn chứ không mất, và trước khi gửi vẫn kiểm
/// lại người đó còn muốn nhận không.
#[tokio::test]
async fn toi_da_ba_thu_trong_24_gio_va_kiem_lai_truoc_tung_thu() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        let (weekly, sales) = (site.list("weekly").await, site.list("sales").await);
        for email in [ADA, "bob@example.com", "eve@example.com"] {
            site.join(email, &["weekly", "sales"]).await;
        }
        for round in 0..3 {
            let id = site.draft(if round == 1 { sales } else { weekly }, "Tin").await;
            site.ok(id, "send").await;
            site.work().await;
            assert_eq!(site.state(id).await, state("done", (0, 3, 0, 0)));
            site.app.clock().advance(HOUR);
        }
        let last = site.draft(sales, "Thư thứ tư").await;
        site.ok(last, "send").await;
        site.work().await;
        assert_eq!(site.state(last).await, state("sending", (3, 0, 0, 0)));
        // 21 giờ sau, tức chưa đủ 24 giờ từ thư đầu (03:00): vẫn chưa gửi.
        site.app.clock().advance(Duration::from_mins(20 * 60 + 59));
        site.work().await;
        assert_eq!(site.ads(ADA).len(), 3);
        // Trong lúc hoãn: Bob từ chối danh sách, Eve vào danh sách không gửi.
        let refusal = json!({"email": "bob@example.com", "channel": "phone", "list_ids": [sales]});
        site.done(&format!("{API}/refusals"), refusal).await;
        site.done(&format!("{API}/blocked"), json!({"email": "eve@example.com"})).await;
        site.app.clock().advance(Duration::from_mins(1));
        site.work().await;
        assert_eq!(site.state(last).await, state("done", (0, 1, 2, 0)));
        assert_eq!(site.ads(ADA).len(), 4);
        assert_eq!(site.ads(ADA)[3].subject, "[QC] Thư thứ tư");
        assert_eq!((site.ads("bob@example.com").len(), site.ads("eve@example.com").len()), (3, 3));
        let mut reasons: Vec<String> =
            rows::<Delivery>(&site.app).await.into_iter().filter_map(|row| row.reason).collect();
        reasons.sort();
        assert_eq!(reasons, ["blocked", "unsubscribed"]);
    })
    .await
    .unwrap();
}

/// Sáu đợt chạy cùng lúc trên bốn worker: mỗi địa chỉ vẫn chỉ nhận ba thư trong 24 giờ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhieu_dot_dong_thoi_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        let emails = [ADA, "bob@example.com", "eve@example.com"];
        for email in emails {
            site.join(email, &["weekly"]).await;
        }
        for _ in 0..6 {
            let id = site.draft(weekly, "Tin").await;
            site.ok(id, "send").await;
        }
        let work = async || while site.app.run_jobs().await.unwrap() > 0 {};
        tokio::join!(work(), work(), work(), work());
        for email in emails {
            assert_eq!(site.ads(email).len(), 3, "{email}");
        }
        site.app.clock().advance(Duration::from_hours(24));
        tokio::join!(work(), work(), work(), work());
        for email in emails {
            assert_eq!(site.ads(email).len(), 6, "{email}");
        }
        let campaigns: Vec<Campaign> = rows(&site.app).await;
        assert!(campaigns.iter().all(|campaign| campaign.status == "done"));
    })
    .await
    .unwrap();
}

/// Cùng một lượt chạy nhiều lần cùng lúc, và chạy lại sau khi đã gửi: mỗi người đúng một thư.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn job_chay_lai_khong_gui_trung() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        let people: Vec<Value> = (0..30).map(|n| json!({"email": format!("n{n}@example.com")})).collect();
        let import = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z", "subscribers": people});
        site.done(&format!("{API}/lists/{weekly}/import"), import).await;
        let id = site.draft(weekly, "Tin").await;
        site.ok(id, "send").await;
        let again = async || {
            let run = rows::<Campaign>(&site.app).await[0].run;
            let transaction = site.tenant().db().begin_write().await.unwrap();
            let queue = autoxide_kernel::job::JobQueue::new("engage");
            for _ in 0..3 {
                let job = RunCampaign { campaign_id: id, run };
                queue.enqueue(&transaction, &site.tenant(), &job, Default::default()).await.unwrap();
            }
            transaction.commit().await.unwrap();
        };
        again().await;
        let work = async || while site.app.run_jobs().await.unwrap() > 0 {};
        tokio::join!(work(), work(), work(), work());
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 30, 0, 0)));
        assert_eq!(site.mailer.sent().len(), 30);

        // Thư đã gửi không bao giờ được trao lại, kể cả khi đợt bị kẹt ở `sending` (máy chủ chết trước lúc ghi "xong").
        let transaction = site.tenant().db().begin_write().await.unwrap();
        transaction.update::<Campaign>().set(Campaign::STATUS, "sending".to_owned()).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let calls = site.mailer.calls();
        again().await;
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 30, 0, 0)));
        assert_eq!(site.mailer.calls(), calls);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tam_dung_tiep_tuc_huy_va_sua_dot_da_hen() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        let id = site.draft(weekly, "Tin một").await;
        site.ok(id, "send").await;
        site.ok(id, "pause").await;
        site.work().await;
        assert!(site.ads(ADA).is_empty(), "job của lượt đã dừng không gửi gì");
        // Danh sách đang có đợt dở dang thì không xoá được.
        let delete = site.app.delete(&format!("{API}/lists/{weekly}")).token("boss");
        let answer = delete.header("if-match", "*").send().await.unwrap();
        assert_eq!(answer.json()["code"], "engage.newsletter_list_in_use");
        site.ok(id, "resume").await;
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 1, 0, 0)));

        // Hẹn rồi sửa: về nháp, job cũ tới giờ không làm gì.
        let id = site.draft(weekly, "Tin hai").await;
        let at = json!({"at": "2026-12-22T05:00:00Z"});
        assert_eq!(site.command(id, "schedule", at.clone()).await.status_code(), StatusCode::OK);
        let patch = site.app.patch(&format!("{API}/campaigns/{id}")).token("boss");
        let patched = patch
            .header("if-match", "*")
            .json(json!({"subject": "Tin hai sửa"}))
            .send()
            .await
            .unwrap();
        assert_eq!(patched.json()["data"]["status"], "draft", "{}", patched.text());
        site.app.clock().advance(Duration::from_hours(3));
        site.work().await;
        assert_eq!(site.ads(ADA).len(), 1);
        // Phiên bản cũ không gửi được: người gửi phải đọc bản mới.
        let send = site.app.post(&format!("{API}/campaigns/{id}/send")).token("boss");
        let stale = send.header("if-match", "\"1\"").send().await.unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);
        let far = site.command(id, "schedule", json!({"at": "2029-01-01T00:00:00Z"})).await;
        assert_eq!(far.status_code(), StatusCode::UNPROCESSABLE_ENTITY);

        // Hẹn đúng giờ thì gửi; huỷ thì thôi hẳn.
        let at = json!({"at": "2026-12-22T08:00:00Z"});
        assert_eq!(site.command(id, "schedule", at.clone()).await.status_code(), StatusCode::OK);
        let canceled = site.draft(weekly, "Tin ba").await;
        assert_eq!(site.command(canceled, "schedule", at).await.status_code(), StatusCode::OK);
        site.ok(canceled, "cancel").await;
        site.app.clock().advance(HOUR);
        site.work().await;
        assert_eq!(site.ads(ADA).len(), 1, "chưa tới giờ");
        site.app.clock().advance(HOUR);
        site.work().await;
        assert_eq!(site.ads(ADA)[1].subject, "[QC] Tin hai sửa");
        assert_eq!(site.state(canceled).await.0, "canceled");
        assert_eq!(site.ads(ADA).len(), 2);
    })
    .await
    .unwrap();
}

/// Người hẹn mất quyền gửi trước giờ hẹn: không gửi thay họ. Người chỉ soạn được thì không gửi được.
#[tokio::test]
async fn hen_gio_kiem_lai_quyen_nguoi_hen() {
    TestDatabase::run(async |test| {
        let (builder, mailer) = with_mailer(test);
        let app = builder
            .user("boss", 1, &ALL)
            .user("writer", 2, &["engage.newsletter.read", "engage.newsletter.manage"])
            .user("sender", 3, &["engage.newsletter.read", "engage.newsletter.send"])
            .publish_users()
            .build()
            .await
            .unwrap();
        let site = Site::ready(app, mailer).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        let id = site.draft(weekly, "Tin").await;
        let schedule = async |who: &str| {
            let request = site.app.post(&format!("{API}/campaigns/{id}/schedule")).token(who);
            let request =
                request.header("if-match", "*").json(json!({"at": "2026-12-22T05:00:00Z"}));
            request.send().await.unwrap().status_code()
        };
        assert_eq!(schedule("writer").await, StatusCode::FORBIDDEN);
        assert_eq!(schedule("sender").await, StatusCode::OK);
        let reader = ["engage.newsletter.read".to_owned()];
        site.app.users().set("sender", Principal::new(Uuid::from_u128(3), reader));
        site.app.clock().advance(Duration::from_hours(3));
        site.work().await;
        let campaign = site.campaign(id).await;
        assert_eq!(
            (&campaign["status"], &campaign["error_code"]),
            (&json!("failed"), &json!("permission_revoked"))
        );
        assert!(site.ads(ADA).is_empty());
        assert!(rows::<Campaign>(&site.app).await[0].requested_by.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn thu_bi_tra_lai_thi_chan_dia_chi_hong() {
    TestDatabase::run(async |test| {
        let mailer = Arc::new(FakeMailer::new());
        let app = provided(test, mailer.clone())
            .module(MailStub)
            .module(content::module())
            .module(crate::module())
            .user("boss", 1, &ALL)
            .build()
            .await
            .unwrap();
        let site = Site::ready(app, mailer).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        for email in [ADA, "bob@example.com"] {
            site.join(email, &["weekly"]).await;
        }
        let id = site.draft(weekly, "Tin").await;
        site.ok(id, "send").await;
        site.work().await;
        let key = |email: &str| site.ads(email)[0].dedupe_key.clone();
        let outbox = Outbox::standalone("mail", [RETURNED]);
        let transaction = site.tenant().db().begin_write().await.unwrap();
        for (dedupe_key, hard) in [
            (key(ADA), true),
            (key("bob@example.com"), false),
            // Thư của module khác, hay của người đã xoá dữ liệu: bỏ qua.
            (None, true),
            (Some("orders:receipt:1".to_owned()), true),
            (Some(format!("engage.newsletter_delivery:{}", Uuid::now_v7())), true),
        ] {
            let event = Returned {
                message_id: Uuid::now_v7(),
                user_id: None,
                dedupe_key,
                code: "550".to_owned(),
                enhanced: hard.then(|| "5.1.1".to_owned()),
                hard,
                copy: "to".to_owned(),
            };
            let by = autoxide_kernel::event::Actor::system();
            outbox.record(&transaction, &site.tenant(), by, None, &event).await.unwrap();
        }
        transaction.commit().await.unwrap();
        while site.app.deliver_events().await.unwrap() > 0 {}
        assert_eq!(site.state(id).await, state("done", (0, 0, 0, 2)));
        let blocked: Vec<Blocked> = rows(&site.app).await;
        assert_eq!(blocked.len(), 1);
        assert_eq!(
            (blocked[0].email.as_deref(), blocked[0].reason.as_str()),
            (Some(ADA), "hard_bounce")
        );

        let id = site.draft(weekly, "Tin sau").await;
        site.ok(id, "send").await;
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 1, 1, 0)));
        assert_eq!((site.ads(ADA).len(), site.ads("bob@example.com").len()), (1, 2));
    })
    .await
    .unwrap();
}

/// Địa chỉ của khách không nhận được thư của máy chủ thư: từng thư hỏng, đợt vẫn xong. Khách bỏ thông tin người gửi giữa đợt: đợt dừng.
/// Nhiều hơn một lượt lập người nhận và một lượt gửi.
#[tokio::test]
async fn dot_lon_loi_thu_va_mat_thong_tin_giua_dot() {
    TestDatabase::run(async |test| {
        // Bỏ nhịp trao: test này đo việc chia lượt.
        let (builder, mailer) = with_mailer(test);
        let builder = builder
            .setting("APP_ENGAGE_NEWSLETTER_PER_MINUTE", "0")
            .setting("APP_ENGAGE_NEWSLETTER_PER_HOUR", "0")
            .user("boss", 1, &ALL)
            .publish_users();
        let site = Site::ready(builder.build().await.unwrap(), mailer).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        let people: Vec<Value> =
            (0..501).map(|n| json!({"email": format!("n{n}@example.com")})).collect();
        for people in people.chunks(100) {
            let import = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z", "subscribers": people});
            site.done(&format!("{API}/lists/{weekly}/import"), import).await;
        }
        let id = site.draft(weekly, "Tin").await;
        site.ok(id, "send").await;
        // Chạy tới hết lượt gửi đầu tiên: đủ người nhận, một phần đã gửi.
        while site.mailer.sent().is_empty() && site.app.run_jobs().await.unwrap() > 0 {}
        let (status, pending, sent, ..) = site.state(id).await;
        assert_eq!((status.as_str(), pending + sent), ("sending", 501));
        assert!(pending > 0 && sent > 0, "{pending} {sent}");
        let phone = "/api/v1/kernel/settings/engage.newsletter_sender_phone";
        site.app.delete(phone).token("boss").send().await.unwrap();
        site.work().await;
        let campaign = site.campaign(id).await;
        assert_eq!(campaign["status"], "paused");
        assert_eq!(campaign["error_code"], "engage.newsletter_sender_incomplete");
        assert_eq!(site.mailer.sent().len() as i64, sent);
        site.set("boss", "engage.newsletter_sender_phone", "1900 0000").await;
        site.ok(id, "resume").await;
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 501, 0, 0)));
        assert_eq!(site.mailer.sent().len(), 501);

        site.mailer.reject_reply_to(true);
        let id = site.draft(weekly, "Tin hỏng").await;
        site.ok(id, "send").await;
        site.work().await;
        assert_eq!(site.state(id).await, state("done", (0, 0, 0, 501)));
    })
    .await
    .unwrap();
}

/// Huỷ đợt giữa chừng: thư chưa gửi được ghi là bỏ qua. Xoá danh sách báo cả nháp bị xoá theo.
#[tokio::test]
async fn huy_dot_va_xoa_danh_sach_khong_de_lai_gi() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        let id = site.draft(weekly, "Tin").await;
        site.ok(id, "send").await;
        site.work().await;
        let transaction = site.tenant().db().begin_write().await.unwrap();
        let (pending, sending) = ("pending".to_owned(), "sending".to_owned());
        transaction.update::<Delivery>().set(Delivery::STATUS, pending).exec().await.unwrap();
        transaction.update::<Campaign>().set(Campaign::STATUS, sending).exec().await.unwrap();
        transaction.commit().await.unwrap();
        site.ok(id, "cancel").await;
        assert_eq!(site.state(id).await, state("canceled", (0, 0, 1, 0)));

        let draft = site.draft(weekly, "Nháp").await;
        let delete = site.app.delete(&format!("{API}/lists/{weekly}")).token("boss");
        let answer = delete.header("if-match", "*").send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
        let gone = site.app.get(&format!("{API}/campaigns/{draft}")).token("boss");
        assert_eq!(gone.send().await.unwrap().status_code(), StatusCode::NOT_FOUND);
        assert_eq!(rows::<Campaign>(&site.app).await.len(), 1, "đợt đã gửi là bằng chứng");
    })
    .await
    .unwrap();
}

/// Link huỷ của người còn nhận không hết hạn; dòng giao thư cũ của người đã thôi nhận thì dọn.
#[tokio::test]
async fn link_huy_khong_het_han() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        for email in [ADA, "bob@example.com"] {
            site.join(email, &["weekly"]).await;
        }
        let id = site.draft(weekly, "Tin").await;
        site.ok(id, "send").await;
        site.work().await;
        let token = |email: &str| {
            let text = site.ads(email)[0].text.clone();
            text.split_once("token=").unwrap().1.split_whitespace().next().unwrap().to_owned()
        };
        site.one_click(&token("bob@example.com")).await;
        site.app.clock().set(Timestamp::parse_rfc3339("2030-01-01T00:00:00Z").unwrap());
        super::newsletter_privacy::clean(&site.app).await;
        assert_eq!(rows::<Delivery>(&site.app).await.len(), 1);
        site.one_click(&token(ADA)).await;
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}

// Khối `mod … {}` ngay trong file: luật dịch của core chỉ bỏ qua mã test viết ở dạng này.
#[cfg(test)]
mod stub {
    use autoxide_kernel::error::Error;
    use autoxide_kernel::event::{Event, EventInfo};
    use autoxide_kernel::http::Schema;
    use autoxide_kernel::migration::{HelperTable, Plan, drop_helper_tables, helper_tables};
    use autoxide_kernel::module::{Manifest, Module, StartContext};
    use serde::Serialize;
    use uuid::Uuid;

    /// Module giả mang tên `mail`: chỉ để phát event thư bị trả lại như module `mail` của core.
    pub(super) struct MailStub;

    /// A mail that came back: exactly the fields of the core's `mail` module (`modules/mail/src/sender.rs`,
    /// `DeliveryFailed`), which never carries the address.
    #[derive(Serialize, Schema)]
    pub(super) struct Returned {
        pub message_id: Uuid,
        pub user_id: Option<Uuid>,
        pub dedupe_key: Option<String>,
        pub code: String,
        pub enhanced: Option<String>,
        pub hard: bool,
        pub copy: String,
    }

    impl Event for Returned {
        const NAME: &'static str = "mail.delivery_failed";
    }

    pub(super) const RETURNED: EventInfo = EventInfo::of::<Returned>("A mail came back.");

    struct MailTables;

    impl autoxide_kernel::migration::Migration for MailTables {
        fn name(&self) -> &'static str {
            "m0001_events"
        }

        fn up(&self, plan: &mut Plan) {
            helper_tables(plan, "mail", &[HelperTable::Events]);
        }

        fn down(&self, plan: &mut Plan) {
            drop_helper_tables(plan, "mail", &[HelperTable::Events]);
        }
    }

    impl Module for MailStub {
        fn manifest(&self) -> Manifest {
            Manifest::new("mail", "Stand-in for the mail module.")
                .migrations(|| vec![Box::new(MailTables)])
                .events([RETURNED])
        }

        fn start(&mut self, _context: &mut StartContext<'_>) -> Result<(), Error> {
            Ok(())
        }
    }
}

/// Thư đã xếp ở `mail` mà chưa ra: ngay trước khi ra, `mail` hỏi lại từng thư. Người đã huỷ, đã từ chối thì thôi (đợt bị huỷ: `newsletter_pace.rs`).
#[tokio::test]
async fn thu_da_xep_duoc_hoi_lai_truoc_khi_ra() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        let people = ["mot@example.com", "hai@example.com", "ba@example.com"];
        for email in people {
            site.join(email, &["weekly"]).await;
        }
        site.mailer.clear();
        let campaign = site.draft(weekly, "Tin tuần").await;
        site.ok(campaign, "send").await;
        site.work().await;
        let wanted = async || {
            let mails = site.mailer.wanted(&site.app, &site.tenant()).await.unwrap();
            // Chỉ thư quảng cáo: thư báo "đã huỷ" thì không phải hỏi lại.
            let ads = mails.into_iter().filter(|mail| mail.recheck_module().unwrap().is_some());
            let mut to: Vec<String> = ads.map(|mail| mail.to).collect();
            to.sort();
            to
        };
        assert_eq!(wanted().await, ["ba@example.com", "hai@example.com", "mot@example.com"]);
        // Huỷ bằng link trong thư; từ chối qua điện thoại do nhân viên ghi hộ.
        let mail = site.mailer.to(people[0]).pop().unwrap();
        site.one_click(&super::newsletter::token_in(&mail)).await;
        assert_eq!(wanted().await, ["ba@example.com", "hai@example.com"]);
        let refusal = json!({"email": people[1], "channel": "phone"});
        site.done(&format!("{API}/refusals"), refusal).await;
        assert_eq!(wanted().await, ["ba@example.com"]);
    })
    .await
    .unwrap();
}
