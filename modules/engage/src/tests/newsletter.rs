//! Bản tin: đăng ký, xác nhận hai bước, từ chối, danh sách không gửi, nhập danh sách. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::mail::Mail;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestResponse;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::newsletter::entity::{Blocked, Consent, Delivery, Request, Subscriber, Subscription};

pub(super) const API: &str = "/api/v1/engage/newsletter";
pub(super) const PUBLIC: &str = "/api/v1/engage/public/newsletter";
pub(super) const ALL: [&str; 6] = [
    "engage.newsletter.read",
    "engage.newsletter.manage",
    "engage.newsletter.send",
    "engage.newsletter.delete",
    "engage.newsletter.export",
    "kernel.settings.manage",
];
pub(super) const ADA: &str = "ada@example.com";

/// App có hộp thư giả đọc được, người quản trị `boss`, và trang xác nhận đã đặt.
pub(super) struct Site {
    pub app: TestApp,
    pub mailer: Arc<FakeMailer>,
}

pub(super) fn with_mailer(test: &TestDatabase) -> (TestAppBuilder<'_>, Arc<FakeMailer>) {
    let mailer = Arc::new(FakeMailer::new());
    let builder = with_mail(test, mailer.clone());
    (builder, mailer)
}

impl Site {
    pub(super) async fn new(test: &TestDatabase) -> Site {
        let (builder, mailer) = with_mailer(test);
        // `publish_users`: đợt gửi hẹn giờ hỏi lại quyền của người hẹn khi tới giờ.
        let builder = builder.user("boss", 1, &ALL).publish_users();
        Site::ready(builder.build().await.unwrap(), mailer).await
    }

    /// Đặt giờ và cài đặt cho một app có người quản trị `boss`.
    pub(super) async fn ready(app: TestApp, mailer: Arc<FakeMailer>) -> Site {
        let site = Site { app, mailer };
        site.app.clock().set(Timestamp::parse_rfc3339("2026-12-22T03:00:00Z").unwrap());
        site.set("boss", "kernel.public_url", "https://shop.example.com").await;
        let page = "https://shop.example.com/newsletter/confirm?token={token}";
        site.set("boss", "engage.link.newsletter_confirm", page).await;
        site.set("boss", "engage.newsletter_sender_name", "Cửa hàng Ví Dụ").await;
        site
    }

    pub(super) async fn set(&self, who: &str, name: &str, value: &str) {
        let answer = self
            .app
            .put(&format!("/api/v1/kernel/settings/{name}"))
            .token(who)
            .json(json!({"value": value}))
            .send()
            .await
            .unwrap();
        assert!(answer.status_code().is_success(), "{name}: {}", answer.text());
    }

    pub(super) fn tenant(&self) -> TenantContext {
        self.app.default_tenant()
    }

    pub(super) async fn post(&self, uri: &str, who: Option<&str>, body: Value) -> TestResponse {
        let mut request = self.app.post(uri).json(body);
        if let Some(who) = who {
            request = request.token(who);
        }
        request.send().await.unwrap()
    }

    /// Lệnh phải thành công; trả `data`.
    pub(super) async fn done(&self, uri: &str, body: Value) -> Value {
        self.done_by("boss", uri, body).await
    }

    pub(super) async fn done_by(&self, who: &str, uri: &str, body: Value) -> Value {
        let answer = self.post(uri, Some(who), body).await;
        assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
        answer.json()["data"].clone()
    }

    pub(super) async fn list(&self, key: &str) -> Uuid {
        let body = json!({
            "key": key, "name": format!("Tin {key}"), "locale": "vi", "public": true,
            "consent_text": format!("Tôi đồng ý nhận tin {key} qua email."),
        });
        let list = self.done(&format!("{API}/lists"), body).await;
        list["id"].as_str().unwrap().parse().unwrap()
    }

    pub(super) async fn sign_up(&self, email: &str, keys: &[&str]) -> TestResponse {
        let lists: Vec<Value> = keys
            .iter()
            .map(|key| json!({"key": key, "consent": true, "consent_version": 1}))
            .collect();
        self.subscribe(json!({"email": email, "lists": lists, "source": "footer"})).await
    }

    /// Gửi form đăng ký với token form mới, như trang web làm cho người chưa đăng nhập.
    pub(super) async fn subscribe(&self, mut body: Value) -> TestResponse {
        body["form_token"] = json!(form_token(&self.app, "engage:newsletter").await);
        self.post(&format!("{PUBLIC}/subscribe"), None, body).await
    }

    pub(super) async fn confirm(&self, token: &str) -> TestResponse {
        self.post(&format!("{PUBLIC}/confirm"), None, json!({"token": token})).await
    }

    /// Chạy hết job đang chờ.
    pub(super) async fn work(&self) {
        while self.app.run_jobs().await.unwrap() > 0 {}
    }

    /// Đăng ký rồi xác nhận: `email` đang nhận các danh sách `keys`.
    pub(super) async fn join(&self, email: &str, keys: &[&str]) {
        assert_eq!(self.sign_up(email, keys).await.status_code(), StatusCode::ACCEPTED);
        self.work().await;
        let mails = self.mailer.to(email);
        let asked = mails.iter().rev().find(|mail| mail.text.contains("token=")).unwrap();
        let answer = self.confirm(&token_in(asked)).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    }

    pub(super) async fn subscriptions(&self) -> Vec<Subscription> {
        rows(&self.app).await
    }

    pub(super) async fn status_of(&self, email: &str, list: Uuid) -> Option<String> {
        // Một địa chỉ ở hai nút là hai người đăng ký.
        let people: Vec<Subscriber> = rows(&self.app).await;
        let own = |id| people.iter().any(|person| person.id == id && person.email == email);
        self.subscriptions()
            .await
            .into_iter()
            .find(|row| own(row.subscriber_id) && row.list_id == list)
            .map(|row| row.status)
    }

    /// Hành động trong nhật ký, theo thứ tự ghi.
    pub(super) async fn log(&self) -> Vec<String> {
        let log: Vec<Consent> = rows(&self.app).await;
        log.into_iter().map(|row| row.action).collect()
    }

    /// Dòng giao thư của `email` ở `list`, mang token `token`: đợt gửi thật ở `newsletter_sending.rs`.
    pub(super) async fn delivered(&self, email: &str, list: Uuid, token: &str) {
        let people: Vec<Subscriber> = rows(&self.app).await;
        let person = people.into_iter().find(|person| person.email == email).unwrap();
        let now = Timestamp::now();
        let transaction = self.tenant().db().begin_write().await.unwrap();
        transaction
            .insert(Delivery {
                id: Uuid::now_v7(),
                tenant_id: person.tenant_id,
                org_id: person.org_id,
                campaign_id: Uuid::now_v7(),
                subscription_id: Uuid::now_v7(),
                list_id: list,
                subscriber_id: Some(person.id),
                email_hash: person.email_hash,
                status: "sent".to_owned(),
                token_hash: Some(sha256(token)),
                reason: None,
                due_at: now,
                sent_at: Some(now),
                created_at: now,
            })
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
    }

    pub(super) async fn one_click(&self, token: &str) -> TestResponse {
        self.app
            .post(&format!("{PUBLIC}/unsubscribe?token={token}"))
            .header("content-type", "application/x-www-form-urlencoded")
            .without_idempotency_key()
            .bytes("List-Unsubscribe=One-Click")
            .send()
            .await
            .unwrap()
    }
}

/// Mọi dòng của một bảng, theo ID.
pub(super) async fn rows<R>(app: &TestApp) -> Vec<R>
where
    R: autoxide_kernel::db::HasId + autoxide_kernel::db::Record,
    R::Scope: autoxide_kernel::db::AcceptedBy<autoxide_kernel::db::EveryTenant>,
{
    let mut all =
        autoxide_testkit::all_tenants(app.database()).read().find::<R>().all().await.unwrap();
    all.sort_by_key(autoxide_kernel::db::HasId::id);
    all
}

/// Token trong link của thư xác nhận.
pub(super) fn token_in(mail: &Mail) -> String {
    let (_, rest) = mail.text.split_once("token=").unwrap();
    rest.split_whitespace().next().unwrap().to_owned()
}

#[tokio::test]
async fn dang_ky_phai_xac_nhan_moi_nhan_thu() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        let answer = site.sign_up(" Ada@Example.com ", &["weekly"]).await;
        assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{}", answer.text());
        assert_eq!(answer.json()["data"], json!({"accepted": true}));
        // Trước khi job chạy thì chưa có gì về người đó ngoài dòng chờ.
        assert!(rows::<Subscriber>(&site.app).await.is_empty());
        site.work().await;
        assert!(rows::<Request>(&site.app).await.is_empty(), "dòng chờ phải được xoá");
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("pending"));

        let mails = site.mailer.sent();
        assert_eq!(mails.len(), 1);
        let mail = &mails[0];
        assert_eq!(
            (mail.to.as_str(), mail.subject.as_str()),
            (ADA, "Xác nhận đăng ký nhận bản tin")
        );
        assert!(mail.text.contains("Cửa hàng Ví Dụ") && mail.text.contains("- Tin weekly"));
        assert!(mail.text.contains("10:00 29/12/2026 (GMT+7)"), "{}", mail.text);
        // Database chỉ giữ băm của token.
        let token = token_in(mail);
        let row = &site.subscriptions().await[0];
        assert_eq!(row.confirm_hash.as_deref(), Some(sha256(&token).as_str()));

        // Chưa bấm thì chưa có đồng ý nào được ghi.
        assert!(site.log().await.is_empty());
        let answer = site.confirm(&token).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        assert_eq!(answer.json()["data"]["lists"][0]["key"], "weekly");
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("subscribed"));
        // Bấm lại: cùng câu trả lời, không ghi thêm.
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);
        let log: Vec<Consent> = rows(&site.app).await;
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].action, "confirmed");
        assert_eq!(log[0].consent_text.as_deref(), Some("Tôi đồng ý nhận tin weekly qua email."));
        assert_eq!((log[0].consent_version, log[0].source.as_deref()), (Some(1), Some("footer")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cau_tra_loi_khong_cho_biet_ai_dang_dang_ky() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        site.done(&format!("{API}/blocked"), json!({"email": "bob@example.com"})).await;
        site.mailer.clear();
        let mut answers = Vec::new();
        for email in [ADA, "bob@example.com", "new@example.com"] {
            let answer = site.sign_up(email, &["weekly"]).await;
            answers.push((answer.status_code(), answer.text()));
        }
        assert!(answers.windows(2).all(|pair| pair[0] == pair[1]), "{answers:?}");
        // Bẫy có chữ: trả lời như thật, không ghi gì.
        let choice = json!([{"key": "weekly", "consent": true, "consent_version": 1}]);
        let body = json!({"email": "robot@example.com", "lists": choice, "website": "http://x"});
        let trapped = site.subscribe(body).await;
        assert_eq!((trapped.status_code(), trapped.text()), answers[0].clone());
        site.work().await;
        // Người đang nhận và người bị chặn không được gửi gì.
        let to: Vec<String> = site.mailer.sent().into_iter().map(|mail| mail.to).collect();
        assert_eq!(to, ["new@example.com"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn phai_dong_y_tung_danh_sach_voi_dung_cau_chu() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let id = site.list("weekly").await;
        let hidden =
            json!({"key": "staff", "name": "Nội bộ", "locale": "vi", "consent_text": "Đồng ý."});
        site.done(&format!("{API}/lists"), hidden).await;
        let send = async |lists: Value| {
            let body = json!({"email": ADA, "lists": lists});
            site.subscribe(body).await
        };
        let refused = |answer: &TestResponse, field: &str, code: &str| {
            assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.text());
            let errors = answer.json()["errors"].clone();
            assert_eq!((&errors[0]["field"], &errors[0]["code"]), (&json!(field), &json!(code)));
        };
        let answer = send(json!([{"key": "weekly", "consent": false, "consent_version": 1}])).await;
        refused(&answer, "lists[0].consent", "required");
        // Không có giá trị mặc định cho ô đồng ý.
        let answer = send(json!([{"key": "weekly", "consent_version": 1}])).await;
        assert!(answer.status_code().is_client_error(), "{}", answer.text());
        // Danh sách không công khai thì như không có.
        let answer = send(json!([{"key": "staff", "consent": true, "consent_version": 1}])).await;
        refused(&answer, "lists[0].key", "unknown");

        // Đổi câu đồng ý: phiên bản cũ không dùng được nữa.
        let answer = site
            .app
            .patch(&format!("{API}/lists/{id}"))
            .token("boss")
            .header("if-match", "*")
            .json(json!({"consent_text": "Câu mới."}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["data"]["consent_version"], 2, "{}", answer.text());
        let answer = send(json!([{"key": "weekly", "consent": true, "consent_version": 1}])).await;
        refused(&answer, "lists[0].consent_version", "outdated");
        let shown = site.app.get(&format!("{PUBLIC}/lists?locale=vi")).send().await.unwrap();
        let shown = shown.json()["data"].clone();
        assert_eq!(shown.as_array().unwrap().len(), 1);
        assert_eq!(
            (&shown[0]["key"], &shown[0]["consent_text"]),
            (&json!("weekly"), &json!("Câu mới."))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_het_han_va_link_sai() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.sign_up(ADA, &["weekly"]).await;
        site.work().await;
        let token = token_in(&site.mailer.last().unwrap());
        for wrong in ["", "x", &"a".repeat(5000), &format!("{token}0")] {
            let answer = site.confirm(wrong).await;
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{wrong}");
            assert_eq!(answer.json()["code"], "engage.newsletter_link_invalid");
        }
        site.app.clock().advance(Duration::from_hours(168));
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("pending"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn toi_da_ba_thu_xac_nhan_mot_hop_thu_mot_ngay() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.list("weekly").await;
        // Cùng một hộp thư dưới nhiều cách viết.
        for email in [ADA, "ada+1@example.com", "ada+2@example.com", "ada+3@example.com", ADA] {
            assert_eq!(site.sign_up(email, &["weekly"]).await.status_code(), StatusCode::ACCEPTED);
        }
        site.work().await;
        assert_eq!(site.mailer.sent().len(), 3);
        assert!(rows::<Request>(&site.app).await.is_empty());
        // Dòng chờ đã tính vào trần từ lượt trước (máy chủ chết giữa chừng): chạy lại không bị coi là lần thứ tư.
        site.sign_up("ada+4@example.com", &["weekly"]).await;
        let transaction = site.tenant().db().begin_write().await.unwrap();
        transaction.update::<Request>().set(Request::COUNTED, true).exec().await.unwrap();
        transaction.commit().await.unwrap();
        site.work().await;
        assert_eq!(site.mailer.sent().len(), 4);
        // Quá 10 lần từ một địa chỉ mạng trong một giờ: nói thẳng, vì điều đó không nói gì về email.
        for _ in 0..4 {
            site.sign_up("x@example.com", &["weekly"]).await;
        }
        let answer = site.sign_up("y@example.com", &["weekly"]).await;
        assert_eq!(answer.status_code(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(answer.json()["code"], "engage.too_many_submissions");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn job_dang_ky_chay_lai_gui_dung_mot_thu_va_link_van_dung() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.sign_up(ADA, &["weekly"]).await;
        let request = rows::<Request>(&site.app).await.remove(0);
        site.work().await;
        // Máy chủ chết sau khi xếp thư mà chưa xoá dòng chờ: job chạy lại từ đầu.
        let transaction = site.tenant().db().begin_write().await.unwrap();
        transaction.insert(request.clone()).exec().await.unwrap();
        let queue = autoxide_kernel::job::JobQueue::new("engage");
        let job = crate::newsletter::ProcessSignup { request_id: request.id };
        queue.enqueue(&transaction, &site.tenant(), &job, Default::default()).await.unwrap();
        transaction.commit().await.unwrap();
        site.work().await;
        assert_eq!(site.mailer.sent().len(), 1);
        let token = token_in(&site.mailer.last().unwrap());
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("subscribed"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn huy_mot_cham_co_hieu_luc_ngay_va_bao_dung_mot_thu() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (weekly, sales) = (site.list("weekly").await, site.list("sales").await);
        site.join(ADA, &["weekly", "sales"]).await;
        site.delivered(ADA, weekly, "link-1").await;
        site.mailer.clear();
        // `GET` không đổi gì: máy quét link của hộp thư mở mọi link.
        let opened = site.app.get(&format!("{PUBLIC}/unsubscribe?token=link-1")).send().await;
        assert_eq!(opened.unwrap().status_code(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("subscribed"));

        for token in ["link-1", "link-1"] {
            assert_eq!(site.one_click(token).await.status_code(), StatusCode::NO_CONTENT);
        }
        // Không tìm ra gì thì nói thẳng, để hộp thư gọi lại thay vì tưởng đã xong.
        for token in ["khong-co", ""] {
            let answer = site.one_click(token).await;
            assert_eq!(answer.json()["code"], "engage.newsletter_link_invalid", "{token}");
        }
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("unsubscribed"));
        assert_eq!(site.status_of(ADA, sales).await.as_deref(), Some("subscribed"));
        site.work().await;
        let mails = site.mailer.to(ADA);
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].subject, "Chúng tôi đã nhận yêu cầu ngừng gửi bản tin");
        assert!(mails[0].text.contains("- Tin weekly") && !mails[0].text.contains("sales"));
        assert!(mails[0].text.contains("10:00 22/12/2026 (GMT+7)"), "{}", mails[0].text);
        let log = site.log().await;
        assert_eq!(log, ["confirmed", "confirmed", "unsubscribed", "refusal_acknowledged"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_xac_nhan_cu_khong_dang_ky_lai_nguoi_da_huy() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        let old = token_in(&site.mailer.last().unwrap());
        site.delivered(ADA, weekly, "link-1").await;
        site.one_click("link-1").await;
        assert_eq!(site.confirm(&old).await.status_code(), StatusCode::NOT_FOUND);
        // Người khác gửi lại email của họ: trạng thái vẫn là đã từ chối tới khi chính họ bấm link mới.
        site.sign_up(ADA, &["weekly"]).await;
        site.work().await;
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("unsubscribed"));
        let mails = site.mailer.to(ADA);
        let again = mails.iter().rev().find(|mail| mail.text.contains("token=")).unwrap();
        assert_eq!(site.confirm(&token_in(again)).await.status_code(), StatusCode::OK);
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("subscribed"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trang_lua_chon() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (weekly, sales) = (site.list("weekly").await, site.list("sales").await);
        site.join(ADA, &["weekly"]).await;
        site.delivered(ADA, weekly, "link-1").await;
        site.mailer.clear();
        let uri = format!("{PUBLIC}/preferences?token=link-1");
        let put = async |body: Value| site.app.put(&uri).json(body).send().await.unwrap();

        let page = site.app.get(&uri).send().await.unwrap();
        assert_eq!(page.status_code(), StatusCode::OK, "{}", page.text());
        assert!(!page.text().contains(ADA), "thư có thể bị chuyển tiếp: {}", page.text());
        assert_eq!(page.header("cache-control"), "no-store");
        let count = page.json()["data"]["lists"].as_array().unwrap().len();
        assert_eq!(count, 2);
        let wrong = site.app.get(&format!("{PUBLIC}/preferences?token=x")).send().await.unwrap();
        assert_eq!(wrong.status_code(), StatusCode::NOT_FOUND);

        // Thêm danh sách vẫn phải xác nhận qua thư.
        let more = json!({"subscribe": [{"key": "sales", "consent": true, "consent_version": 1}]});
        assert_eq!(put(more).await.status_code(), StatusCode::OK);
        site.work().await;
        assert_eq!(site.status_of(ADA, sales).await.as_deref(), Some("pending"));
        let token = token_in(&site.mailer.last().unwrap());
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);

        // Bỏ và thêm trong một lần gửi, việc thêm bị từ chối: việc bỏ vẫn có hiệu lực.
        let both = json!({"unsubscribe": ["sales"], "subscribe": [{"key": "weekly", "consent": true, "consent_version": 9}]});
        assert_eq!(put(both).await.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(site.status_of(ADA, sales).await.as_deref(), Some("unsubscribed"));
        site.join(ADA, &["sales"]).await;
        site.work().await;

        // Từ chối tất cả: rời mọi danh sách, vào danh sách không gửi, một thư báo.
        site.mailer.clear();
        let answer = put(json!({"unsubscribe_all": true})).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        for list in [weekly, sales] {
            assert_eq!(site.status_of(ADA, list).await.as_deref(), Some("unsubscribed"));
        }
        let blocked: Vec<Blocked> = rows(&site.app).await;
        assert_eq!((blocked.len(), blocked[0].reason.as_str()), (1, "refused_all"));
        site.work().await;
        assert_eq!(site.mailer.to(ADA).len(), 1);
        assert!(site.mailer.last().unwrap().subject.contains("mọi bản tin"));

        // Chính họ đăng ký lại (hôm sau, còn suất thư xác nhận) và xác nhận: lời từ chối tất cả được gỡ.
        site.app.clock().advance(Duration::from_days(1));
        site.join(ADA, &["weekly"]).await;
        assert!(rows::<Blocked>(&site.app).await.is_empty());
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("subscribed"));
        assert_eq!(site.status_of(ADA, sales).await.as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ghi_ho_loi_tu_choi_qua_dien_thoai() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        site.mailer.clear();
        let refusals = format!("{API}/refusals");
        let body = json!({"email": ADA, "channel": "phone", "received_at": "2026-12-22T01:30:00Z", "note": "Gọi số 1900"});
        let outcome = site.done(&refusals, body.clone()).await;
        assert_eq!(outcome, json!({"unsubscribed": 1, "blocked": true}));
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("unsubscribed"));
        // Ghi lại lần nữa: không có gì mới, không gửi thêm thư.
        assert_eq!(site.done(&refusals, body).await, json!({"unsubscribed": 0, "blocked": false}));
        // Người chưa đăng ký ở đâu cũng từ chối được, và cũng được báo.
        let stranger = json!({"email": "eve@example.com", "channel": "email"});
        assert_eq!(site.done(&refusals, stranger).await, json!({"unsubscribed": 0, "blocked": true}));
        site.work().await;
        assert_eq!(site.mailer.to(ADA).len(), 1);
        assert!(site.mailer.to(ADA)[0].text.contains("08:30 22/12/2026 (GMT+7)"));
        assert_eq!(site.mailer.to("eve@example.com").len(), 1);
        let log: Vec<Consent> = rows(&site.app).await;
        let phone: Vec<_> = log.iter().filter(|row| row.channel == "phone" && row.action == "unsubscribed").collect();
        assert!(phone.iter().all(|row| row.source.as_deref() == Some("Gọi số 1900")));

        let wrong = json!({"email": "x", "channel": "fax", "received_at": "2027-01-01T00:00:00Z"});
        let answer = site.post(&refusals, Some("boss"), wrong).await;
        assert_eq!(answer.json()["errors"].as_array().unwrap().len(), 3, "{}", answer.text());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_danh_sach_can_nguon_dong_y_va_ton_trong_loi_tu_choi() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        for email in [ADA, "gone@example.com", "kept@example.com"] {
            site.join(email, &["weekly"]).await;
        }
        site.delivered("gone@example.com", weekly, "link-1").await;
        site.one_click("link-1").await;
        site.done(&format!("{API}/blocked"), json!({"email": "bad@example.com"})).await;
        // Người đã yêu cầu xoá dữ liệu: chỉ còn HMAC, vẫn không bị nhập lại.
        site.done(&format!("{API}/data/erase"), json!({"email": ADA})).await;

        let import = format!("{API}/lists/{weekly}/import");
        let people = |emails: &[&str]| -> Vec<Value> {
            emails.iter().map(|email| json!({"email": email})).collect()
        };
        let no_proof = json!({"consent_source": " ", "consent_text": "", "consented_at": "2026-12-01T00:00:00Z", "subscribers": people(&["n1@example.com"])});
        let answer = site.post(&import, Some("boss"), no_proof).await;
        assert_eq!(answer.json()["errors"].as_array().unwrap().len(), 2, "{}", answer.text());
        // Lỗi của bằng chứng và của từng người báo trong một lần.
        let both = json!({"consent_source": "Phiếu", "consent_text": "", "consented_at": "2026-12-01T00:00:00Z", "subscribers": people(&["sai"])});
        let answer = site.post(&import, Some("boss"), both).await.json();
        let fields: Vec<_> = answer["errors"].as_array().unwrap().iter().map(|one| one["field"].clone()).collect();
        assert_eq!(fields, ["consent_text", "subscribers[0].email"], "{answer}");

        let emails = [
            "N1@example.com", "n1@example.com", "n2@example.com", ADA, "gone@example.com",
            "bad@example.com", "kept@example.com",
        ];
        let body = json!({"consent_source": "Phiếu giấy ở quầy", "consent_text": "Đồng ý nhận tin.", "consented_at": "2026-12-01T00:00:00Z", "subscribers": people(&emails)});
        let outcome = site.done(&import, body.clone()).await;
        assert_eq!(outcome, json!({"added": 2, "already_subscribed": 1, "refused": 3}));
        let again = site.done(&import, body).await;
        assert_eq!(again, json!({"added": 0, "already_subscribed": 3, "refused": 3}));
        let log: Vec<Consent> = rows(&site.app).await;
        let imported: Vec<_> = log.iter().filter(|row| row.action == "imported").collect();
        assert_eq!(imported.len(), 2);
        assert_eq!(imported[0].source.as_deref(), Some("Phiếu giấy ở quầy"));
        assert_eq!(imported[0].consent_text.as_deref(), Some("Đồng ý nhận tin."));
        assert_eq!(imported[0].actor_id, Some(Uuid::from_u128(1)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_ban_tin_chi_chan_dang_ky_moi() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        site.sign_up("bob@example.com", &["weekly"]).await;
        site.work().await;
        let token = token_in(site.mailer.to("bob@example.com").last().unwrap());
        site.delivered(ADA, weekly, "link-1").await;
        site.set("boss", "engage.newsletter_enabled", "false").await;
        let answer = site.sign_up("eve@example.com", &["weekly"]).await;
        assert_eq!(answer.status_code(), StatusCode::CONFLICT);
        assert_eq!(answer.json()["code"], "engage.newsletter_disabled");
        assert_eq!(site.confirm(&token).await.status_code(), StatusCode::OK);
        site.one_click("link-1").await;
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}

/// Hai thứ ghi đồng thời: cùng một người đăng ký nhiều lần một lúc chỉ thành một dòng; xác nhận và huỷ đua nhau thì trạng thái và
/// nhật ký vẫn khớp.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dang_ky_xac_nhan_va_huy_dong_thoi() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        let first = async || site.sign_up(ADA, &["weekly"]).await.status_code();
        let answers = tokio::join!(first(), first(), first());
        assert_eq!(answers, (StatusCode::ACCEPTED, StatusCode::ACCEPTED, StatusCode::ACCEPTED));
        let work = async || while site.app.run_jobs().await.unwrap() > 0 {};
        tokio::join!(work(), work(), work());
        assert_eq!(rows::<Subscriber>(&site.app).await.len(), 1);
        assert_eq!(site.subscriptions().await.len(), 1);

        // Chỉ link của lần hỏi cuối còn dùng được.
        let hash = site.subscriptions().await[0].confirm_hash.clone();
        let tokens: Vec<String> = site.mailer.to(ADA).iter().map(token_in).collect();
        let token = tokens.iter().find(|token| Some(sha256(token)) == hash).unwrap();
        let press = async || site.confirm(token).await.status_code();
        assert_eq!(
            tokio::join!(press(), press(), press()),
            (StatusCode::OK, StatusCode::OK, StatusCode::OK)
        );
        assert_eq!(site.log().await, ["confirmed"]);

        site.delivered(ADA, weekly, "link-1").await;
        site.mailer.clear();
        let leave = async || site.one_click("link-1").await.status_code();
        tokio::join!(leave(), press(), leave(), leave());
        assert_eq!(site.status_of(ADA, weekly).await.as_deref(), Some("unsubscribed"));
        let refusals = site.log().await.iter().filter(|action| *action == "unsubscribed").count();
        assert_eq!(refusals, 1);
        site.work().await;
        assert_eq!(site.mailer.to(ADA).len(), 1);
    })
    .await
    .unwrap();
}
