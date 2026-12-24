//! Xuất và xoá theo người không có tài khoản (`privacy::SubjectData`): đủ mọi bảng giữ email hay số điện thoại, đúng một khách,
//! chạy lại được, và chạy cả khi module bị tắt — qua đúng sổ mà module `privacy` của core gọi.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::privacy::Subject;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};

use super::forms::{contact, contact_fields, filled};
use super::newsletter::{ADA, API, Site, rows, with_mailer};
use super::*;
use crate::forms::{SubmissionEmailRow, SubmissionPhoneRow, SubmissionRow};
use crate::newsletter::entity::{Blocked, Consent, Delivery, Request, Subscriber, Subscription};

const PHONE: &str = "+84912345678";

fn everything() -> Vec<&'static str> {
    [&super::newsletter::ALL[..], &super::forms::ALL[..]].concat()
}

fn email(address: &str) -> Subject {
    Subject::Email(address.to_owned())
}

/// Phần `engage` trong bản xuất mà module `privacy` nhận.
async fn export(app: &TestApp, tenant: &TenantContext, subject: &Subject) -> Value {
    let all = app.modules().personal_data().subjects().export(tenant, subject).await.unwrap();
    all["engage"].clone()
}

async fn erase(app: &TestApp, tenant: &TenantContext, subject: &Subject) {
    app.modules().personal_data().subjects().erase(tenant, subject).await.unwrap();
}

/// Form liên hệ có thêm ô số điện thoại.
fn with_phone(key: &str) -> Value {
    let mut body = contact(key);
    let mut fields = contact_fields();
    let phone = json!({"key": "phone", "type": "phone", "label": {"vi": "Điện thoại"}});
    fields.as_array_mut().unwrap().push(phone);
    body["fields"] = fields;
    body
}

/// `who` (đăng nhập ở khách của mình) gửi form `f` với `address` và số `phone`.
async fn submit(app: &TestApp, who: &str, name: &str, address: &str, phone: &str) {
    let mut body = filled(name, address);
    body["answers"]["phone"] = json!(phone);
    let uri = "/api/v1/engage/public/forms/f/submissions";
    let answer = app.post(uri).token(who).json(body).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
}

#[tokio::test]
async fn xuat_va_xoa_moi_thu_ve_mot_email() {
    TestDatabase::run(async |test| {
        let (builder, mailer) = with_mailer(test);
        let app = builder.user("boss", 1, &everything()).build().await.unwrap();
        let site = Site::ready(app, mailer).await;
        let mut form = with_phone("f");
        form["notify_emails"] = json!(["ada@example.com", "more.ada@example.com"]);
        site.done("/api/v1/engage/forms", form).await;
        submit(&site.app, "boss", "Ada", " Ada@Example.com", "0912 345 678").await;
        submit(&site.app, "boss", "Bob", "bob@example.com", "0987 654 321").await;
        let weekly = site.list("weekly").await;
        for one in [ADA, "bob@example.com"] {
            site.join(one, &["weekly"]).await;
        }
        site.delivered(ADA, weekly, "link").await;
        site.done(&format!("{API}/blocked"), json!({"email": ADA, "note": "Ghi chú"})).await;
        // Thêm một dòng chờ chưa xử lý.
        site.sign_up(ADA, &["weekly"]).await;

        let tenant = site.tenant();
        // Core chuẩn hoá trước khi hỏi module.
        let data = export(&site.app, &tenant, &email(" ADA@example.com ")).await;
        assert_eq!(data["forms"]["submissions"][0]["answers"]["name"], "Ada");
        assert_eq!(data["forms"]["submissions"][0]["matched_fields"], json!(["email"]));
        assert_eq!(data["forms"]["receives_notifications_of"][0]["key"], "f");
        assert_eq!(data["newsletter"]["subscribers"][0]["email"], ADA);
        for part in ["requests", "consents", "blocked", "deliveries"] {
            assert_eq!(data["newsletter"][part].as_array().unwrap().len(), 1, "{part}: {data}");
        }
        assert!(data.get("comments").is_none() && !data.to_string().contains("bob@"), "{data}");

        for _ in 0..2 {
            erase(&site.app, &tenant, &email(ADA)).await;
        }
        let left: Vec<SubmissionRow> = rows(&site.app).await;
        assert!(left.len() == 1 && left[0].answers.contains("Bob"));
        assert_eq!(rows::<SubmissionEmailRow>(&site.app).await.len(), 1);
        assert_eq!(rows::<SubmissionPhoneRow>(&site.app).await.len(), 1);
        assert!(rows::<Request>(&site.app).await.is_empty());
        let people: Vec<Subscriber> = rows(&site.app).await;
        assert!(people.len() == 1 && people[0].email == "bob@example.com");
        assert_eq!(rows::<Subscription>(&site.app).await.len(), 1);
        let proofs: Vec<Consent> = rows(&site.app).await;
        assert!(proofs.iter().all(|row| row.email.as_deref() != Some(ADA)));
        let blocked: Vec<Blocked> = rows(&site.app).await;
        assert!(blocked[0].email.is_none() && blocked[0].note.is_none());
        let sent: Vec<Delivery> = rows(&site.app).await;
        assert!(sent[0].subscriber_id.is_none() && sent[0].token_hash.is_none());
        // Địa chỉ dài hơn chứa địa chỉ này không bị gỡ theo.
        let form = site.app.get("/api/v1/engage/forms").token("boss").send().await.unwrap().json();
        assert_eq!(form["data"][0]["notify_emails"], json!(["more.ada@example.com"]));
        // Phần luật bắt giữ chỉ còn HMAC, vẫn tra được bằng địa chỉ và không có địa chỉ nào trong đó.
        let kept = export(&site.app, &tenant, &email(ADA)).await;
        assert!(kept.get("forms").is_none() && !kept.to_string().contains(ADA), "{kept}");
        assert!(kept["newsletter"]["subscribers"].as_array().unwrap().is_empty());
        // Người chưa từng để lại gì.
        assert!(export(&site.app, &tenant, &email("la@example.com")).await.is_null());
    })
    .await
    .unwrap();
}

/// Người chỉ để lại số điện thoại: tìm được dù gõ dạng nào; bài của người khác không mất.
#[tokio::test]
async fn xuat_va_xoa_theo_so_dien_thoai() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", 1, &everything()).build().await.unwrap();
        let made = app.post("/api/v1/engage/forms").token("boss").json(with_phone("f"));
        assert!(made.send().await.unwrap().status_code().is_success());
        for (name, phone) in
            [("Một", "0912 345 678"), ("Hai", "+84 912-345-678"), ("Ba", "0987 654 321")]
        {
            submit(&app, "boss", name, "x@example.com", phone).await;
        }
        let tenant = app.default_tenant();
        let subject = Subject::Phone("0084 912 345 678".to_owned());
        let data = export(&app, &tenant, &subject).await;
        assert_eq!(data["forms"]["submissions"].as_array().unwrap().len(), 2, "{data}");
        erase(&app, &tenant, &subject).await;
        let left: Vec<SubmissionRow> = rows(&app).await;
        assert!(left.len() == 1 && left[0].answers.contains("Ba"));
        let phones: Vec<SubmissionPhoneRow> = rows(&app).await;
        assert!(phones.len() == 1 && phones[0].phone != PHONE);
        assert_eq!(rows::<SubmissionEmailRow>(&app).await.len(), 1);
        assert!(export(&app, &tenant, &subject).await.is_null());
        // Loại chủ thể module không giữ.
        let contact = Subject::Contact(uuid::Uuid::now_v7());
        assert!(export(&app, &tenant, &contact).await.is_null());
        erase(&app, &tenant, &contact).await;
    })
    .await
    .unwrap();
}

/// Bài nhận trước khi có bảng tra theo số chỉ có dòng trống: yêu cầu đầu tiên theo số điện thoại đọc MỌI số trong bài, của đúng khách đó.
#[tokio::test]
async fn bai_cu_van_tim_duoc_theo_so_dien_thoai() {
    TestDatabase::run(async |test| {
        let app = builder(test).user("boss", 1, &everything()).build().await.unwrap();
        let made = app.post("/api/v1/engage/forms").token("boss").json(with_phone("f"));
        assert!(made.send().await.unwrap().status_code().is_success());
        // Ô tên đứng trước ô số điện thoại theo bảng chữ cái và cũng đọc được thành một số.
        submit(&app, "boss", "0987 654 321", "x@example.com", "0912 345 678").await;
        submit(&app, "boss", "Ba", "x@example.com", "0911 111 111").await;
        let tenant = app.default_tenant();
        let old = async || {
            let write = tenant.db().begin_write().await.unwrap();
            write.delete::<SubmissionPhoneRow>().exec().await.unwrap();
            let all: Vec<SubmissionRow> = rows(&app).await;
            for row in all {
                let unread = SubmissionPhoneRow {
                    id: row.id,
                    tenant_id: row.tenant_id,
                    org_id: row.org_id,
                    form_id: row.form_id,
                    submission_id: row.id,
                    phone: String::new(),
                };
                write.insert(unread).exec().await.unwrap();
            }
            write.commit().await.unwrap();
        };
        old().await;
        let subject = Subject::Phone(PHONE.to_owned());
        let (one, two) =
            tokio::join!(export(&app, &tenant, &subject), export(&app, &tenant, &subject));
        assert_eq!(one, two);
        assert_eq!(one["forms"]["submissions"][0]["matched_fields"], json!(["phone"]));
        assert_eq!(rows::<SubmissionPhoneRow>(&app).await.len(), 3);
        old().await;
        erase(&app, &tenant, &subject).await;
        let left: Vec<SubmissionRow> = rows(&app).await;
        assert!(left.len() == 1 && left[0].answers.contains("Ba"));
        assert_eq!(rows::<SubmissionPhoneRow>(&app).await.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_nay_khong_cham_du_lieu_cua_khach_kia() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "boss-a", 1, &everything())
            .user_in("b", "boss-b", 2, &everything())
            .build()
            .await
            .unwrap();
        for who in ["boss-a", "boss-b"] {
            let mut form = with_phone("f");
            form["notify_emails"] = json!([ADA]);
            let made = app.post("/api/v1/engage/forms").token(who).json(form).send().await.unwrap();
            assert!(made.status_code().is_success(), "{}", made.text());
            submit(&app, who, who, ADA, PHONE).await;
            let block = app.post(&format!("{API}/blocked")).token(who).json(json!({"email": ADA}));
            assert!(block.send().await.unwrap().status_code().is_success());
        }
        let (a, b) = (app.tenant("a").await.unwrap(), app.tenant("b").await.unwrap());
        for subject in [email(ADA), Subject::Phone(PHONE.to_owned())] {
            let data = export(&app, &a, &subject).await.to_string();
            assert!(data.contains("boss-a") && !data.contains("boss-b"), "{data}");
        }
        let before = export(&app, &b, &email(ADA)).await;
        erase(&app, &a, &email(ADA)).await;
        erase(&app, &a, &Subject::Phone(PHONE.to_owned())).await;
        assert_eq!(export(&app, &b, &email(ADA)).await, before);
        assert_eq!(before["forms"]["receives_notifications_of"].as_array().unwrap().len(), 1);
        assert!(export(&app, &a, &email(ADA)).await.get("forms").is_none());
    })
    .await
    .unwrap();
}

/// Module bị tắt: nghĩa vụ xuất, xoá không tắt theo.
#[tokio::test]
async fn module_tat_van_xuat_va_xoa() {
    TestDatabase::run(async |test| {
        let (builder, mailer) = with_mailer(test);
        let on = builder.user("boss", 1, &everything()).build().await.unwrap();
        let site = Site::ready(on, mailer).await;
        site.done("/api/v1/engage/forms", with_phone("f")).await;
        submit(&site.app, "boss", "Ada", ADA, PHONE).await;
        site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        drop(site);

        let off = TestApp::builder(test)
            .module(super::base::Stub("auth"))
            .module(super::base::Stub("mail"))
            .module(content::module())
            .module_turned_off(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = off.default_tenant();
        let data = export(&off, &tenant, &email(ADA)).await;
        assert_eq!(data["forms"]["submissions"].as_array().unwrap().len(), 1, "{data}");
        assert_eq!(data["newsletter"]["subscribers"].as_array().unwrap().len(), 1);
        erase(&off, &tenant, &email(ADA)).await;
        assert!(rows::<SubmissionRow>(&off).await.is_empty());
        assert!(rows::<Subscriber>(&off).await.is_empty());
        assert!(rows::<Consent>(&off).await.iter().all(|row| row.email.is_none()));
    })
    .await
    .unwrap();
}

/// Xoá đúng lúc người đó đang được gửi thư hỏi xác nhận: không để lại địa chỉ, dù việc nào xong trước.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xoa_dong_thoi_voi_dang_ky() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.list("weekly").await;
        for round in 0..5 {
            let address = format!("n{round}@example.com");
            assert_eq!(
                site.sign_up(&address, &["weekly"]).await.status_code(),
                StatusCode::ACCEPTED
            );
            let (tenant, subject) = (site.tenant(), email(&address));
            tokio::join!(site.work(), erase(&site.app, &tenant, &subject));
            erase(&site.app, &tenant, &subject).await;
            site.work().await;
            let read = autoxide_testkit::all_tenants(site.app.database()).read();
            assert_eq!(read.find::<Request>().count().await.unwrap(), 0);
            assert_eq!(read.find::<Subscriber>().count().await.unwrap(), 0);
            assert_eq!(read.find::<Subscription>().count().await.unwrap(), 0);
        }
    })
    .await
    .unwrap();
}
