//! Bản tin: xuất, xoá theo email và theo tài khoản, hạn lưu.

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_kernel::privacy::{PersonalData as _, USER_DELETED};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::Duration;
use serde_json::{Value, json};
use uuid::Uuid;

use super::newsletter::{ADA, ALL, API, PUBLIC, Site, rows, token_in, with_mailer};
use super::*;
use crate::newsletter::entity::{Blocked, Consent, Delivery, List, Request, Subscriber};
use crate::newsletter::{CLEANUP, Cleanup, Section};
use crate::people::People;

#[tokio::test]
async fn xuat_roi_xoa_theo_email() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        site.delivered(ADA, weekly, "link-1").await;
        let block = json!({"email": ADA, "note": "Khách khó tính"});
        site.done(&format!("{API}/blocked"), block).await;
        let export = format!("{API}/data/export");
        let data = site.done(&export, json!({"email": "ADA@example.com"})).await;
        assert_eq!(data["subscribers"][0]["email"], ADA);
        assert_eq!(data["subscribers"][0]["subscriptions"][0]["status"], "subscribed");
        assert_eq!(data["consents"][0]["action"], "confirmed");
        assert_eq!(data["blocked"][0]["note"], "Khách khó tính");
        assert_eq!(data["deliveries"].as_array().unwrap().len(), 1);

        // Một dòng chờ của người đó cũng phải mất.
        site.sign_up(ADA, &["weekly"]).await;
        site.mailer.clear();
        let outcome = site.done(&format!("{API}/data/erase"), json!({"email": ADA})).await;
        assert_eq!((&outcome["erased"], &outcome["notified"]), (&json!(1), &json!(true)));
        assert!(outcome["kept_until"].as_str().unwrap().starts_with("2028-12-22"));
        let notice = site.mailer.last().unwrap();
        assert_eq!(notice.to, ADA);
        assert!(notice.text.contains("91/2020/NĐ-CP") && notice.text.contains("22/12/2028"));
        site.work().await;
        assert_eq!(site.mailer.sent().len(), 1, "đăng ký đang chờ không được gửi thư nữa");

        // Không còn email ở bảng nào; nhật ký và dòng "không gửi" còn HMAC.
        assert!(rows::<Subscriber>(&site.app).await.is_empty());
        assert!(rows::<Request>(&site.app).await.is_empty());
        assert!(site.subscriptions().await.is_empty());
        let log: Vec<Consent> = rows(&site.app).await;
        assert!(log.iter().all(|row| row.email.is_none() && row.email_hash.len() == 64));
        assert_eq!(site.log().await, ["confirmed", "unsubscribed", "erased"]);
        let blocked: Vec<Blocked> = rows(&site.app).await;
        assert!(blocked[0].email.is_none() && blocked[0].note.is_none());
        let delivery = rows::<Delivery>(&site.app).await.remove(0);
        assert!(delivery.subscriber_id.is_none() && delivery.token_hash.is_none());
        // Tra lại bằng email vẫn thấy bằng chứng, và vẫn bị chặn.
        let data = site.done(&export, json!({"email": ADA})).await;
        assert_eq!(data["consents"].as_array().unwrap().len(), 3);
        assert_eq!(data["blocked"].as_array().unwrap().len(), 1);

        // Chỉ có dòng chặn tay: bỏ email và ghi chú, giữ mã, và nói đúng như vậy.
        let block = json!({"email": "bob@example.com", "note": "x"});
        site.done(&format!("{API}/blocked"), block).await;
        let bob = json!({"email": "bob@example.com"});
        let outcome = site.done(&format!("{API}/data/erase"), bob).await;
        assert_eq!((&outcome["kept_until"], &outcome["notified"]), (&Value::Null, &json!(true)));
        assert!(site.mailer.last().unwrap().text.contains("chúng tôi giữ lại một thứ"));
        assert!(rows::<Blocked>(&site.app).await.iter().all(|row| row.email.is_none()));

        // Địa chỉ không ai biết: không viết thư cho họ.
        site.mailer.clear();
        let outcome =
            site.done(&format!("{API}/data/erase"), json!({"email": "no@example.com"})).await;
        assert_eq!(
            outcome,
            json!({"erased": 0, "kept_until": null, "elsewhere": false, "notified": false})
        );
        assert!(site.mailer.sent().is_empty());
    })
    .await
    .unwrap();
}

/// Phần dữ liệu cá nhân đúng như lúc module tắt: không có service.
fn dormant() -> People {
    People { parts: vec![Section::default().person_part()] }
}

#[tokio::test]
async fn du_lieu_theo_tai_khoan() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        site.list("weekly").await;
        site.join("bob@example.com", &["weekly"]).await;
        // Ada xác nhận lúc đang đăng nhập bằng tài khoản `boss`: địa chỉ nối vào tài khoản.
        site.sign_up(ADA, &["weekly"]).await;
        site.work().await;
        let token = token_in(&site.mailer.last().unwrap());
        let answer =
            site.post(&format!("{PUBLIC}/confirm"), Some("boss"), json!({"token": token})).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let (tenant, user) = (site.tenant(), Uuid::from_u128(1));
        let data = dormant().export(&tenant, user).await.unwrap();
        let emails: Vec<&Value> = data["newsletter"]["subscribers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|person| &person["email"])
            .collect();
        assert_eq!(emails, [&json!(ADA)]);

        let deleted = Delivered::new(tenant, "auth", USER_DELETED, json!({"before": {"id": user}}));
        for _ in 0..2 {
            dormant().handle(&deleted).await.unwrap();
        }
        let people: Vec<Subscriber> = rows(&site.app).await;
        assert_eq!(
            people.iter().map(|p| p.email.as_str()).collect::<Vec<_>>(),
            ["bob@example.com"]
        );
        let lists: Vec<List> = rows(&site.app).await;
        assert!(lists[0].created_by.is_none());
        let log: Vec<Consent> = rows(&site.app).await;
        let named = log.iter().filter(|row| row.email.is_some()).count();
        assert_eq!((log.len(), named), (4, 1));
    })
    .await
    .unwrap();
}

/// Cùng một địa chỉ ở hai website: nối vào tài khoản ở một nơi, ở nơi kia xác nhận lúc chưa đăng nhập. Xoá tài khoản là xoá địa chỉ ở cả
/// hai: không được bỏ email khỏi nhật ký mà vẫn gửi thư.
#[tokio::test]
async fn xoa_tai_khoan_xoa_ca_dang_ky_cung_dia_chi_o_website_khac() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let tenant = site.tenant();
        let north = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(site.app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), north, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let list = json!({"key": "north", "name": "Bắc", "locale": "vi", "public": true, "consent_text": "Đồng ý.", "org_id": north});
        site.done(&format!("{API}/lists"), list).await;
        site.list("weekly").await;
        site.join("bob@example.com", &["north"]).await;
        site.join(ADA, &["north"]).await;
        site.sign_up(ADA, &["weekly"]).await;
        site.work().await;
        let token = json!({"token": token_in(&site.mailer.last().unwrap())});
        site.done(&format!("{PUBLIC}/confirm"), token).await;
        assert_eq!(rows::<Subscriber>(&site.app).await.len(), 3);

        let user = Uuid::from_u128(1);
        let data = dormant().export(&tenant, user).await.unwrap();
        assert_eq!(data["newsletter"]["subscribers"].as_array().unwrap().len(), 2);
        let deleted = Delivered::new(tenant, "auth", USER_DELETED, json!({"before": {"id": user}}));
        dormant().handle(&deleted).await.unwrap();
        let left: Vec<Subscriber> = rows(&site.app).await;
        assert_eq!(left.iter().map(|p| p.email.as_str()).collect::<Vec<_>>(), ["bob@example.com"]);
        let log: Vec<Consent> = rows(&site.app).await;
        assert!(log.iter().all(|row| row.email.as_deref() != Some(ADA)));
    })
    .await
    .unwrap();
}

pub(super) async fn clean(app: &TestApp) {
    let job = JobContext::for_database(app.database().clone(), CLEANUP, Value::Null, 1)
        .declared_by(&crate::module().manifest());
    Cleanup.run(&job).await.unwrap();
}

#[tokio::test]
async fn don_theo_han_luu() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.join("kept@example.com", &["weekly"]).await;
        site.join("gone@example.com", &["weekly"]).await;
        site.delivered("gone@example.com", weekly, "link-1").await;
        site.one_click("link-1").await;
        site.work().await;
        site.sign_up("never@example.com", &["weekly"]).await;
        site.work().await;
        // Dòng chờ không ai xử lý.
        site.sign_up("stuck@example.com", &["weekly"]).await;

        let day = Duration::from_days(1);
        site.app.clock().advance(day);
        clean(&site.app).await;
        assert_eq!(rows::<Subscriber>(&site.app).await.len(), 3, "chưa hết hạn thì không xoá");
        assert_eq!(rows::<Request>(&site.app).await.len(), 1);

        site.app.clock().advance(Duration::from_days(30));
        clean(&site.app).await;
        assert!(rows::<Request>(&site.app).await.is_empty());
        let emails = async || -> Vec<String> {
            rows::<Subscriber>(&site.app).await.into_iter().map(|person| person.email).collect()
        };
        assert_eq!(emails().await, ["kept@example.com", "gone@example.com"]);
        assert_eq!(site.log().await.len(), 4);

        // Hơn 24 tháng: lời từ chối và bằng chứng của nó hết hạn; bằng chứng của người đang nhận thì giữ.
        site.app.clock().advance(Duration::from_days(732));
        clean(&site.app).await;
        clean(&site.app).await;
        assert_eq!(emails().await, ["kept@example.com"]);
        assert_eq!(site.log().await, ["confirmed"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_danh_sach_giu_nhat_ky() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        // Đồng ý đã hơn 24 tháng, vẫn đang nhận.
        site.app.clock().advance(Duration::from_days(900));
        clean(&site.app).await;
        let uri = format!("{API}/lists/{weekly}");
        let missing = site.app.delete(&uri).token("boss").send().await.unwrap();
        assert_eq!(missing.status_code().as_u16(), 428);
        let stale = site.app.delete(&uri).token("boss").header("if-match", "\"1\"").send().await;
        assert_eq!(stale.unwrap().status_code(), StatusCode::PRECONDITION_FAILED);
        let done =
            site.app.delete(&uri).token("boss").header("if-match", "*").send().await.unwrap();
        assert_eq!(done.status_code(), StatusCode::NO_CONTENT, "{}", done.text());
        assert!(site.subscriptions().await.is_empty());
        assert_eq!(site.log().await, ["confirmed", "list_deleted"]);
        site.app.clock().advance(Duration::from_days(2));
        clean(&site.app).await;
        // Họ nhận thư tới tận lúc danh sách bị xoá: bằng chứng cũ vẫn phải còn đủ hạn từ lúc đó.
        assert_eq!(site.log().await, ["confirmed", "list_deleted"]);
        assert!(rows::<Subscriber>(&site.app).await.is_empty(), "không còn danh sách nào thì xoá");
    })
    .await
    .unwrap();
}

/// Khoá gốc của máy chủ đổi: người đã từ chối trước đó vẫn bị nhận ra.
#[tokio::test]
async fn doi_khoa_may_chu_van_nhan_ra_nguoi_tu_choi() {
    TestDatabase::run(async |test| {
        let old = "k".repeat(48);
        let new = "n".repeat(48);
        let (builder, _) = with_mailer(test);
        let app = builder
            .setting("AUTOXIDE_SECRET_KEY", &old)
            .user("boss", 1, &ALL)
            .build()
            .await
            .unwrap();
        let blocked = async |app: &TestApp| {
            let request = app.post(&format!("{API}/data/export")).token("boss");
            let answer = request.json(json!({"email": ADA})).send().await.unwrap();
            answer.json()["data"]["blocked"].as_array().unwrap().len()
        };
        let answer = app
            .post(&format!("{API}/blocked"))
            .token("boss")
            .json(json!({"email": ADA}))
            .send()
            .await;
        assert!(answer.unwrap().status_code().is_success());
        let transaction = app.default_tenant().db().begin_write().await.unwrap();
        transaction.update::<Blocked>().set(Blocked::EMAIL, None).exec().await.unwrap();
        transaction.commit().await.unwrap();
        assert_eq!(blocked(&app).await, 1);
        drop(app);

        let (builder, _) = with_mailer(test);
        let app = builder
            .setting("AUTOXIDE_SECRET_KEY", &new)
            .setting("AUTOXIDE_SECRET_KEY_PREVIOUS", &old)
            .user("boss", 1, &ALL)
            .build()
            .await
            .unwrap();
        assert_eq!(blocked(&app).await, 1);
    })
    .await
    .unwrap();
}

/// Mọi tài khoản còn dấu ở bản tin được nêu cho lượt quét mỗi đêm của `privacy`: người nhận đã nối địa chỉ, người lập danh sách, lập đợt gửi, chặn địa chỉ; và người HẸN đợt gửi, dù ID của họ chỉ nằm trong ảnh
/// chụp quyền. Địa chỉ chưa nối tài khoản thì không nêu ai.
#[tokio::test]
async fn neu_moi_nguoi_con_dau() {
    use crate::newsletter::entity::Campaign;
    TestDatabase::run(async |test| {
        let (builder, mailer) = with_mailer(test);
        let app = builder
            .user("boss", 1, &ALL)
            .user("sender", 3, &["engage.newsletter.read", "engage.newsletter.send"])
            .user("reader", 4, &[])
            .publish_users()
            .build()
            .await
            .unwrap();
        let site = Site::ready(app, mailer).await;
        site.sender().await;
        let weekly = site.list("weekly").await;
        site.join("bob@example.com", &["weekly"]).await;
        site.sign_up(ADA, &["weekly"]).await;
        site.work().await;
        let token = token_in(&site.mailer.last().unwrap());
        let answer =
            site.post(&format!("{PUBLIC}/confirm"), Some("reader"), json!({"token": token})).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let blocked = json!({"email": "chan@example.com"});
        let answer = site.post(&format!("{API}/blocked"), Some("boss"), blocked).await;
        assert!(answer.status_code().is_success(), "{}", answer.text());
        let id = site.draft(weekly, "Tin").await;
        let request = site.app.post(&format!("{API}/campaigns/{id}/schedule")).token("sender");
        let request = request.header("if-match", "*").json(json!({"at": "2026-12-22T05:00:00Z"}));
        assert_eq!(request.send().await.unwrap().status_code(), StatusCode::OK);

        let people = dormant();
        let tenant = site.tenant();
        let listed = async || modules_common::people_check::listed(&people, &tenant).await.unwrap();
        assert_eq!(listed().await, [1, 3, 4].map(Uuid::from_u128));
        modules_common::people_check::deleted(&people, &tenant, Uuid::from_u128(3)).await.unwrap();
        assert_eq!(listed().await, [1, 4].map(Uuid::from_u128));
        modules_common::person_marks!(people, tenant, [
            List[ID] CREATED_BY,
            Campaign[ID] CREATED_BY,
            Blocked[ID] CREATED_BY,
            Subscriber[ID] USER_ID,
        ]);
    })
    .await
    .unwrap();
}
