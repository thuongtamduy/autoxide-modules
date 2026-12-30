//! Bản tin trên máy chủ nhiều khách: link trong thư mang khách, nên xác nhận, trang lựa chọn và huỷ một chạm chạy ở địa chỉ chung không
//! cần header khách; token của khách này không mở được gì của khách kia.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::tenancy::{TenantContext, link_token, split_link_token};
use serde_json::{Value, json};

use super::newsletter::{ADA, ALL, API, PUBLIC, rows, token_in};
use super::*;
use crate::newsletter::EarlierKey;
use crate::newsletter::entity::{Blocked, Subscriber, Subscription};

/// Địa chỉ chung của API: không thuộc khách nào.
const SHARED: &str = "api.example.com";

struct Two {
    app: TestApp,
    mailer: Arc<FakeMailer>,
}

impl Two {
    /// Khách `a` và `b`, mỗi khách một tên miền, một người quản trị cùng tên và một danh sách `weekly`.
    async fn new(test: &TestDatabase) -> Two {
        let mailer = Arc::new(FakeMailer::new());
        let app = with_mail(test, mailer.clone())
            .tenant("a")
            .tenant("b")
            .domain("a", "a.example.com")
            .domain("b", "b.example.com")
            .user("ops", 9, &["kernel.tenants.read", "kernel.tenants.manage"])
            .user_in("a", "a", 1, &ALL)
            .user_in("b", "b", 1, &ALL)
            .build()
            .await
            .unwrap();
        let two = Two { app, mailer };
        for who in ["a", "b"] {
            for (name, value) in [
                (
                    "engage.link.newsletter_confirm",
                    format!("https://{who}.example.com/ok?token={{token}}"),
                ),
                (
                    "engage.link.newsletter_preferences",
                    format!("https://{who}.example.com/me?token={{token}}"),
                ),
                ("engage.newsletter_sender_name", format!("Shop {who}")),
                ("engage.newsletter_sender_phone", "1900 0000".to_owned()),
                ("engage.newsletter_sender_email", "tin@example.com".to_owned()),
                ("engage.newsletter_sender_address", "1 Đường Ví Dụ".to_owned()),
            ] {
                let uri = format!("/api/v1/kernel/settings/{name}");
                let put = two.app.put(&uri).token(who).json(json!({"value": value}));
                let answer = put.send().await.unwrap();
                assert!(answer.status_code().is_success(), "{name}: {}", answer.text());
            }
            let list = json!({"key": "weekly", "name": "Tin", "locale": "vi", "public": true, "consent_text": "Đồng ý."});
            two.done(who, &format!("{API}/lists"), list).await;
        }
        two
    }

    async fn done(&self, who: &str, uri: &str, body: Value) -> Value {
        let request = self.app.post(uri).token(who).header("if-match", "*").json(body);
        let answer = request.send().await.unwrap();
        assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
        answer.json()["data"].clone()
    }

    async fn work(&self) {
        while self.app.run_jobs().await.unwrap() > 0 {}
    }

    /// Đăng ký ADA ở khách của `who`; trả token trong thư xác nhận.
    async fn ask(&self, who: &str) -> String {
        self.ask_as(who, ADA).await
    }

    async fn ask_as(&self, who: &str, email: &str) -> String {
        self.mailer.clear();
        let lists = json!([{"key": "weekly", "consent": true, "consent_version": 1}]);
        self.done(who, &format!("{PUBLIC}/subscribe"), json!({"email": email, "lists": lists}))
            .await;
        self.work().await;
        token_in(&self.mailer.last().unwrap())
    }

    /// Gọi endpoint công khai ở địa chỉ chung, không đăng nhập, không header khách.
    async fn confirm(&self, token: &str) -> StatusCode {
        let request = self.app.post(&format!("{PUBLIC}/confirm")).host(SHARED);
        let answer = request.json(json!({"token": token})).send().await.unwrap();
        answer.status_code()
    }

    async fn preferences(&self, token: &str) -> StatusCode {
        let uri = format!("{PUBLIC}/preferences?token={token}");
        self.app.get(&uri).host(SHARED).send().await.unwrap().status_code()
    }

    async fn one_click(&self, token: &str) -> StatusCode {
        let uri = format!("{PUBLIC}/unsubscribe?token={token}");
        self.app.post(&uri).host(SHARED).send().await.unwrap().status_code()
    }

    /// Người vận hành nền tảng đổi khách `slug`.
    async fn change(&self, slug: &str, body: Value) {
        let uri = format!("/api/v1/kernel/tenants/{}", self.tenant(slug).await.id());
        let patch = self.app.patch(&uri).token("ops").header("if-match", "*").json(body);
        let answer = patch.send().await.unwrap();
        assert!(answer.status_code().is_success(), "{}", answer.text());
    }

    async fn tenant(&self, slug: &str) -> TenantContext {
        self.app.tenant(slug).await.unwrap()
    }

    /// Trạng thái đăng ký của ADA ở khách `slug`.
    async fn status(&self, slug: &str) -> Option<String> {
        let tenant = self.tenant(slug).await.id().as_uuid();
        let all: Vec<Subscription> = rows(&self.app).await;
        all.into_iter().find(|row| row.tenant_id.as_uuid() == tenant).map(|row| row.status)
    }

    /// Token trong header huỷ một chạm của một đợt gửi ở khách của `who`.
    async fn campaign_token(&self, who: &str) -> String {
        self.mailer.clear();
        let lists = self.app.get(&format!("{API}/lists")).token(who).send().await.unwrap().json();
        let draft =
            json!({"list_id": lists["data"][0]["id"], "subject": "Tin", "body_text": "Tin"});
        let draft = self.done(who, &format!("{API}/campaigns"), draft).await;
        let send = format!("{API}/campaigns/{}/send", draft["id"].as_str().unwrap());
        self.done(who, &send, json!({})).await;
        self.work().await;
        let mail = self.mailer.last().unwrap();
        let (_, link) = mail.headers.iter().find(|(name, _)| name == "List-Unsubscribe").unwrap();
        // Mọi khách dùng chung địa chỉ API của máy chủ.
        let start = format!("<https://{SHARED}{PUBLIC}/unsubscribe?token=");
        link.strip_prefix(&start).unwrap().strip_suffix('>').unwrap().to_owned()
    }
}

#[tokio::test]
async fn link_trong_thu_chay_o_dia_chi_chung() {
    TestDatabase::run(async |test| {
        let two = Two::new(test).await;
        let token = two.ask("a").await;
        assert_eq!(two.confirm(&token).await, StatusCode::OK);
        assert_eq!(two.status("a").await.as_deref(), Some("subscribed"));
        assert_eq!(two.status("b").await, None);
        let token = two.campaign_token("a").await;
        assert_eq!(two.preferences(&token).await, StatusCode::OK);
        assert_eq!(two.one_click(&token).await, StatusCode::NO_CONTENT);
        assert_eq!(two.status("a").await.as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}

/// Phần thô của khách này ghép với ID khách kia, ID khách lạ, token hỏng: mọi thứ trả lời như một token sai và không đổi gì.
#[tokio::test]
async fn token_khach_nay_khong_mo_duoc_khach_kia() {
    TestDatabase::run(async |test| {
        let two = Two::new(test).await;
        let (asked_a, asked_b) = (two.ask("a").await, two.ask("b").await);
        let (a, b) = (two.tenant("a").await, two.tenant("b").await);
        let (_, raw_a) = split_link_token(&asked_a).unwrap();
        let unknown = format!("t{}.{raw_a}", uuid::Uuid::now_v7().simple());
        for wrong in [
            link_token(&b, raw_a),
            raw_a.to_owned(),
            unknown,
            format!("t{}.", a.id().as_uuid().simple()),
            format!("{asked_a}.x"),
            "t.x".to_owned(),
        ] {
            assert_eq!(two.confirm(&wrong).await, StatusCode::NOT_FOUND, "{wrong}");
            assert_eq!(two.preferences(&wrong).await, StatusCode::NOT_FOUND, "{wrong}");
        }
        assert_eq!(two.status("a").await.as_deref(), Some("pending"));
        assert_eq!(two.status("b").await.as_deref(), Some("pending"));
        for token in [&asked_a, &asked_b] {
            assert_eq!(two.confirm(token).await, StatusCode::OK);
        }
        let (link_a, link_b) = (two.campaign_token("a").await, two.campaign_token("b").await);
        let (_, raw_a) = split_link_token(&link_a).unwrap();
        let (_, raw_b) = split_link_token(&link_b).unwrap();
        assert_eq!(two.one_click(&link_token(&b, raw_a)).await, StatusCode::NOT_FOUND);
        assert_eq!(two.one_click(&link_token(&a, raw_b)).await, StatusCode::NOT_FOUND);
        assert_eq!(two.status("a").await.as_deref(), Some("subscribed"));
        assert_eq!(two.status("b").await.as_deref(), Some("subscribed"));
        // Huỷ ở khách này không đụng cùng địa chỉ ở khách kia.
        assert_eq!(two.one_click(&link_a).await, StatusCode::NO_CONTENT);
        assert_eq!(two.status("a").await.as_deref(), Some("unsubscribed"));
        assert_eq!(two.status("b").await.as_deref(), Some("subscribed"));
    })
    .await
    .unwrap();
}

/// Đang đăng nhập ở khách `b` mà mở link của khách `a`: xác nhận được, nhưng ID tài khoản của `b` không vào dữ liệu của `a`.
#[tokio::test]
async fn tai_khoan_khach_khac_khong_duoc_noi_vao() {
    TestDatabase::run(async |test| {
        let two = Two::new(test).await;
        let token = two.ask("a").await;
        two.done("b", &format!("{PUBLIC}/confirm"), json!({"token": token})).await;
        let people: Vec<Subscriber> = rows(&two.app).await;
        assert!(people.len() == 1 && people[0].user_id.is_none(), "{people:?}");
        two.done("a", &format!("{PUBLIC}/confirm"), json!({"token": token})).await;
        assert!(rows::<Subscriber>(&two.app).await[0].user_id.is_some());
    })
    .await
    .unwrap();
}

/// Khách đang ngừng: mọi link trả lời y như token sai, là một lỗi nên hộp thư không tưởng đã huỷ xong; gọi lại khi khách chạy lại thì có hiệu lực.
#[tokio::test]
async fn khach_dang_ngung_thi_loi_tu_choi_khong_mat() {
    TestDatabase::run(async |test| {
        let two = Two::new(test).await;
        assert_eq!(two.confirm(&two.ask("a").await).await, StatusCode::OK);
        let token = two.campaign_token("a").await;
        two.change("a", json!({"status": "suspended"})).await;
        for (method, path) in
            [("GET", "preferences"), ("PUT", "preferences"), ("POST", "unsubscribe")]
        {
            let answer = async |token: &str| {
                let uri = format!("{PUBLIC}/{path}?token={token}");
                let request = match method {
                    "GET" => two.app.get(&uri),
                    "PUT" => two.app.put(&uri).json(json!({"unsubscribe_all": true})),
                    _ => two.app.post(&uri),
                };
                let answer = request.host(SHARED).send().await.unwrap();
                (
                    answer.status_code(),
                    answer.json()["code"].clone(),
                    answer.json()["detail"].clone(),
                )
            };
            let asleep = answer(&token).await;
            assert_eq!(asleep.0, StatusCode::NOT_FOUND, "{method} {path}");
            assert_eq!(asleep, answer("sai").await, "{method} {path}");
        }
        assert_eq!(two.confirm(&token).await, StatusCode::NOT_FOUND);
        two.change("a", json!({"status": "active"})).await;
        assert_eq!(two.status("a").await.as_deref(), Some("subscribed"));
        assert_eq!(two.one_click(&token).await, StatusCode::NO_CONTENT);
        assert_eq!(two.status("a").await.as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}

/// Dòng không gửi mang từ khách `a` sang `b` ở bản trước, chỉ còn HMAC bằng khoá của `a`: `b` vẫn nhận ra người đó khi nhập danh sách, và chính họ xác nhận
/// lại thì được gỡ. Khách không có khoá đó thì không nhận ra ai.
#[tokio::test]
async fn loi_tu_choi_bam_bang_khoa_khach_khac_van_co_hieu_luc() {
    TestDatabase::run(async |test| {
        let two = Two::new(test).await;
        let refusal = json!({"email": ADA, "channel": "phone"});
        two.done("a", &format!("{API}/refusals"), refusal).await;
        let (a, b) = (two.tenant("a").await, two.tenant("b").await);
        let theirs = rows::<Blocked>(&two.app).await.remove(0);
        let carried = Blocked {
            tenant_id: TenantKey::new(b.id()),
            org_id: b.id().as_uuid(),
            email: None,
            note: None,
            ..theirs
        };
        let write = b.db().begin_write().await.unwrap();
        write.insert(carried).exec().await.unwrap();
        write.commit().await.unwrap();
        let lists = two.app.get(&format!("{API}/lists")).token("b").send().await.unwrap().json();
        let uri = format!("{API}/lists/{}/import", lists["data"][0]["id"].as_str().unwrap());
        let body = json!({"consent_source": "Phiếu", "consent_text": "Đồng ý.",
            "consented_at": "2026-01-01T00:00:00Z", "subscribers": [{"email": ADA}]});
        let write = b.db().begin_write().await.unwrap();
        for home in [&a, &b] {
            let key =
                EarlierKey { tenant_id: TenantKey::new(b.id()), home_id: home.id().as_uuid() };
            write.insert(key).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        assert_eq!(two.done("b", &uri, body.clone()).await["refused"], 1);
        let token = two.ask("b").await;
        assert_eq!(two.confirm(&token).await, StatusCode::OK);
        assert_eq!(two.status("b").await.as_deref(), Some("subscribed"));
        assert_eq!(rows::<Blocked>(&two.app).await.len(), 1, "dòng của `a` còn nguyên");
        assert_eq!(two.done("b", &uri, body).await["already_subscribed"], 1);
    })
    .await
    .unwrap();
}

/// Khách chỉ đọc: từ chối vẫn chạy qua link và qua MCP; đồng ý mới (xác nhận, thêm danh sách ở trang lựa chọn) thì không.
#[tokio::test]
async fn khach_chi_doc_van_tu_choi_duoc_qua_link() {
    TestDatabase::run(async |test| {
        let two = Two::new(test).await;
        let token = two.ask("a").await;
        assert_eq!(two.confirm(&token).await, StatusCode::OK);
        let asked = token;
        let token = two.campaign_token("a").await;
        let waiting = two.ask_as("a", "eve@example.com").await;
        two.change("a", json!({"read_only": true})).await;
        assert_eq!(two.confirm(&waiting).await, StatusCode::FORBIDDEN);
        assert_eq!(two.confirm(&asked).await, StatusCode::OK, "bấm lại link cũ không ghi gì");

        let put = async |body: Value| {
            let uri = format!("{PUBLIC}/preferences?token={token}");
            two.app.put(&uri).host(SHARED).json(body).send().await.unwrap()
        };
        let add = json!([{"key": "weekly", "consent": true, "consent_version": 1}]);
        let answer = put(json!({"unsubscribe": ["weekly"], "subscribe": add})).await;
        assert_eq!(answer.json()["code"], "tenant_read_only", "{}", answer.text());
        assert_eq!(two.status("a").await.as_deref(), Some("unsubscribed"), "bỏ thì vẫn có hiệu lực");
        assert_eq!(put(json!({"unsubscribe_all": true})).await.status_code(), StatusCode::OK);

        let client = two.app.mcp("a").await.unwrap();
        let refusal = json!({"email": "bob@example.com", "channel": "phone"});
        let answer = client.call_tool(autoxide_testkit::tool("engage.record_newsletter_refusal", refusal)).await;
        let answer = format!("{answer:?}");
        assert!(answer.contains("blocked") && !answer.contains("tenant_read_only"), "{answer}");
        let list = json!({"key": "moi", "name": "Mới", "locale": "vi", "consent_text": "x", "public": true});
        let answer = client.call_tool(autoxide_testkit::tool("engage.create_newsletter_list", list)).await;
        assert!(format!("{answer:?}").contains("tenant_read_only"), "{answer:?}");
    })
    .await
    .unwrap();
}
