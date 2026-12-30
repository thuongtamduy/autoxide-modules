//! Bản tin khi một người có đăng ký ở nhiều nút tổ chức: từ chối, đăng ký lại, xuất, xoá; và các việc đua nhau.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::{call, refused};
use super::kit::stale;
use super::newsletter::{ADA, ALL, API, Site, rows, with_mailer};
use super::*;
use crate::newsletter::entity::{Blocked, Consent, Subscriber};

/// Hai website: `bac` ở nút Bắc, `nam` ở nút Nam. `boss` có mọi quyền cả khách, `north` / `south` chỉ ở nút của mình.
struct Units {
    site: Site,
    bac: Uuid,
    nam: Uuid,
}

impl Units {
    async fn new(test: &TestDatabase) -> Units {
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let grants: Vec<(&str, Scope)> =
            ALL[..5].iter().map(|name| (*name, Scope::Subtree)).collect();
        let (builder, mailer) = with_mailer(test);
        let app = builder
            .user("boss", 1, &ALL)
            .member("north", 2, north, &grants)
            .member("south", 3, south, &grants)
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant).await.unwrap();
        OrgTree::insert(&write, tenant, north, root, 8).await.unwrap();
        OrgTree::insert(&write, tenant, south, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let site = Site::ready(app, mailer).await;
        let (mut ids, units) = (Vec::new(), [("north", "bac"), ("south", "nam")]);
        for (who, key) in units {
            let body = json!({"key": key, "name": key, "locale": "vi", "public": true, "consent_text": "Đồng ý."});
            let list = site.done_by(who, &format!("{API}/lists"), body).await;
            ids.push(list["id"].as_str().unwrap().parse().unwrap());
        }
        Units { site, bac: ids[0], nam: ids[1] }
    }

    async fn status(&self) -> [Option<String>; 2] {
        [self.site.status_of(ADA, self.bac).await, self.site.status_of(ADA, self.nam).await]
    }
}

fn is(status: [&str; 2]) -> [Option<String>; 2] {
    status.map(|status| Some(status.to_owned()))
}

/// Nút khoá báo đúng `org_frozen` cả khi quyền đọc đòi xác nhận lại đăng nhập.
#[tokio::test]
async fn nut_khoa_bao_org_frozen_ca_khi_quyen_doc_doi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let units = Units::new(test).await;
        let app = &units.site.app;
        let uri = format!("/engage/newsletter/lists/{}", units.bac);
        let (_, list) = call(app, "GET", &uri, "north", None).await;
        let north = OrgId::from_uuid(list["data"]["org_id"].as_str().unwrap().parse().unwrap());
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, app.default_tenant().id(), north, false).await.unwrap();
        write.commit().await.unwrap();
        app.users().set("north", stale(2, &ALL[..5], north, "engage.newsletter.read"));
        let asked = (StatusCode::UNAUTHORIZED, "step_up_required");
        refused(app, "GET", &uri, "north", None, asked).await;
        let frozen = (StatusCode::FORBIDDEN, "org_frozen");
        refused(app, "PATCH", &uri, "north", Some(json!({"name": "x"})), frozen).await;
    })
    .await
    .unwrap();
}

/// Người ghi hộ chỉ có quyền ở một nhánh: lời từ chối tất cả vẫn có hiệu lực ở mọi nhánh, và đăng ký lại một danh sách không làm
/// sống lại danh sách kia.
#[tokio::test]
async fn tu_choi_tat_ca_o_mot_nhanh_co_hieu_luc_moi_nhanh() {
    TestDatabase::run(async |test| {
        let units = Units::new(test).await;
        let site = &units.site;
        site.join(ADA, &["bac"]).await;
        site.join(ADA, &["nam"]).await;
        assert_eq!(units.status().await, is(["subscribed", "subscribed"]));
        site.mailer.clear();
        let refusal = json!({"email": ADA, "channel": "phone"});
        let outcome = site.done_by("north", &format!("{API}/refusals"), refusal).await;
        // Chỉ đếm danh sách ở nhánh của người ghi: không cho biết họ còn đăng ký ở đâu.
        assert_eq!(outcome, json!({"unsubscribed": 1, "blocked": true}));
        assert_eq!(units.status().await, is(["unsubscribed", "unsubscribed"]));
        site.work().await;
        assert_eq!(site.mailer.to(ADA).len(), 1);

        site.join(ADA, &["bac"]).await;
        assert_eq!(units.status().await, is(["subscribed", "unsubscribed"]));
        assert!(rows::<Blocked>(&site.app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Lời từ chối mọi bản tin là với cả khách: người quản trị một nhánh gỡ dòng ở nhánh mình thì vẫn không nhập lại người đó được. Dòng ở gốc họ không gỡ được,
/// và không giữ email.
#[tokio::test]
async fn go_dong_o_nhanh_khong_go_loi_tu_choi() {
    TestDatabase::run(async |test| {
        let units = Units::new(test).await;
        let site = &units.site;
        site.join(ADA, &["bac"]).await;
        let refusal = json!({"email": ADA, "channel": "phone"});
        site.done_by("north", &format!("{API}/refusals"), refusal).await;
        let all: Vec<Blocked> = rows(&site.app).await;
        let root = site.tenant().id().as_uuid();
        let (top, own): (Vec<_>, Vec<_>) = all.iter().partition(|row| row.org_id == root);
        assert_eq!((top.len(), own.len()), (1, 1), "{all:?}");
        assert!(top[0].email.is_none() && top[0].note.is_none(), "{top:?}");
        let gone = (StatusCode::NOT_FOUND, "engage.newsletter_blocked_not_found");
        let uri = |row: &Blocked| format!("/engage/newsletter/blocked/{}", row.id);
        refused(&site.app, "DELETE", &uri(top[0]), "north", None, gone).await;
        let (status, _) = call(&site.app, "DELETE", &uri(own[0]), "north", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let import = json!({"consent_source": "Phiếu", "consent_text": "Đồng ý.",
            "consented_at": "2026-12-01T00:00:00Z", "subscribers": [{"email": ADA}]});
        let uri = format!("{API}/lists/{}/import", units.bac);
        assert_eq!(site.done_by("north", &uri, import).await["refused"], 1);
        assert_eq!(units.status().await[0].as_deref(), Some("unsubscribed"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_va_xoa_chi_cham_nhanh_cua_minh_va_khong_noi_sai() {
    TestDatabase::run(async |test| {
        let units = Units::new(test).await;
        let site = &units.site;
        let (export, erase) = (format!("{API}/data/export"), format!("{API}/data/erase"));
        let email = json!({"email": ADA});
        // Một form là của một website.
        let mixed = site.sign_up(ADA, &["bac", "nam"]).await;
        assert_eq!(mixed.json()["errors"][0]["code"], "other_site", "{}", mixed.text());
        for key in ["bac", "nam"] {
            assert_eq!(site.sign_up(ADA, &[key]).await.status_code(), StatusCode::ACCEPTED);
        }
        let data = site.done_by("north", &export, email.clone()).await;
        assert_eq!(data["requests"].as_array().unwrap().len(), 1);
        // Mỗi website hỏi bằng thư của mình.
        site.work().await;
        assert_eq!(site.mailer.to(ADA).len(), 2);
        for mail in site.mailer.to(ADA) {
            let answer = site.confirm(&super::newsletter::token_in(&mail)).await;
            assert_eq!(answer.status_code(), StatusCode::OK);
        }
        site.mailer.clear();

        let outcome = site.done_by("north", &erase, email.clone()).await;
        assert_eq!((&outcome["erased"], &outcome["elsewhere"]), (&json!(1), &json!(true)));
        // Nhánh Nam còn giữ địa chỉ và còn gửi: chưa được viết thư nói đã xoá.
        assert_eq!(outcome["notified"], false);
        assert!(site.mailer.sent().is_empty());
        assert_eq!(units.status().await[1].as_deref(), Some("subscribed"));

        let outcome = site.done_by("boss", &erase, email.clone()).await;
        assert_eq!((&outcome["erased"], &outcome["elsewhere"]), (&json!(1), &json!(false)));
        assert_eq!(outcome["notified"], true);
        assert!(
            site.mailer.last().unwrap().private_recipient,
            "hàng đợi thư không được giữ địa chỉ"
        );
        // Lần nữa: không còn gì để xoá thì không viết thêm thư, hạn giữ không lùi thêm.
        site.app.clock().advance(autoxide_kernel::time::Duration::from_days(3));
        let again = site.done_by("boss", &erase, email).await;
        assert_eq!((&again["erased"], &again["notified"]), (&json!(0), &json!(false)));
        assert_eq!(again["kept_until"], outcome["kept_until"]);
        assert_eq!(site.mailer.sent().len(), 1);
    })
    .await
    .unwrap();
}

/// Đăng ký ở hai website và từ chối tất cả cùng lúc: không kẹt nhau, và trạng thái cuối khớp với nhật ký.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dang_ky_hai_noi_va_tu_choi_dong_thoi() {
    TestDatabase::run(async |test| {
        let units = Units::new(test).await;
        let site = &units.site;
        for round in 0..6 {
            let email = format!("ada{round}@example.com");
            site.join(&email, &["bac"]).await;
            site.app.clock().advance(autoxide_kernel::time::Duration::from_hours(1));
            assert_eq!(site.sign_up(&email, &["nam"]).await.status_code(), StatusCode::ACCEPTED);
            let work = async || while site.app.run_jobs().await.unwrap() > 0 {};
            let refuse = async || {
                let body = json!({"email": email, "channel": "phone"});
                site.post(&format!("{API}/refusals"), Some("boss"), body).await.status_code()
            };
            let (_, first, second, _) = tokio::join!(work(), refuse(), refuse(), work());
            assert_eq!((first, second), (StatusCode::OK, StatusCode::OK));
            site.work().await;
            assert_eq!(site.status_of(&email, units.bac).await.as_deref(), Some("unsubscribed"));
            assert_ne!(site.status_of(&email, units.nam).await.as_deref(), Some("subscribed"));
        }
    })
    .await
    .unwrap();
}

/// Nhập danh sách đua với yêu cầu xoá dữ liệu của chính người đang được nhập: sau khi xoá xong, người đó không được sống lại.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nhap_va_xoa_dong_thoi() {
    TestDatabase::run(async |test| {
        let units = Units::new(test).await;
        let site = &units.site;
        for round in 0..6 {
            let email = format!("ada{round}@example.com");
            site.join(&email, &["bac"]).await;
            site.app.clock().advance(autoxide_kernel::time::Duration::from_hours(1));
            let people: Vec<Value> = (0..20)
                .map(|n| json!({"email": format!("n{n}@example.com")}))
                .chain([json!({"email": email})])
                .collect();
            let body = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z", "subscribers": people});
            let import = async || {
                let uri = format!("{API}/lists/{}/import", units.bac);
                site.post(&uri, Some("boss"), body.clone()).await.status_code()
            };
            let erase = async || {
                let body = json!({"email": email});
                site.post(&format!("{API}/data/erase"), Some("boss"), body).await.status_code()
            };
            let answers = tokio::join!(import(), erase(), import());
            assert_eq!(answers, (StatusCode::OK, StatusCode::OK, StatusCode::OK));
            let left: Vec<Subscriber> = rows(&site.app).await;
            assert!(left.iter().all(|person| person.email != email), "vòng {round}");
        }
    })
    .await
    .unwrap();
}

/// Địa chỉ đã bị chặn vì lý do khác vẫn từ chối được: có nhật ký, có thư báo, và gỡ lý do kia không gỡ lời từ chối.
#[tokio::test]
async fn tu_choi_khi_da_bi_chan_tay() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let weekly = site.list("weekly").await;
        let manual = site.done(&format!("{API}/blocked"), json!({"email": ADA})).await;
        let refusal = json!({"email": ADA, "channel": "phone", "note": "Chị Ví Dụ gọi từ số lạ"});
        let outcome = site.done(&format!("{API}/refusals"), refusal).await;
        assert_eq!(outcome, json!({"unsubscribed": 0, "blocked": true}));
        site.work().await;
        assert_eq!(site.mailer.to(ADA).len(), 1);
        assert_eq!(site.log().await, ["unsubscribed", "refusal_acknowledged"]);
        let uri = format!("{API}/blocked/{}", manual["id"].as_str().unwrap());
        let gone = site.app.delete(&uri).token("boss").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NO_CONTENT);
        let body = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z", "subscribers": [{"email": ADA}]});
        let outcome = site.done(&format!("{API}/lists/{weekly}/import"), body).await;
        assert_eq!(outcome["refused"], 1);
        // Xoá dữ liệu bỏ cả ghi chú tự do trong nhật ký.
        site.done(&format!("{API}/data/erase"), json!({"email": ADA})).await;
        let log: Vec<Consent> = rows(&site.app).await;
        assert!(!log.is_empty() && log.iter().all(|row| row.source.is_none()));
    })
    .await
    .unwrap();
}
