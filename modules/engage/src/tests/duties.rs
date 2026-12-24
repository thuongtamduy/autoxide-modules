//! Luật chung cho cả ba phần: việc luật bắt phải làm đúng hạn chạy cả khi khách đang ở chế độ chỉ đọc; AI agent làm việc không lấy
//! lại được (xoá hẳn, gửi thư hàng loạt) thì chờ người duyệt; API key của máy chủ website gọi hộ thì dữ liệu của khách không gắn vào chủ
//! key.

use autoxide_kernel::access::{ActorKind, Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::http::Method;
use autoxide_testkit::tool;
use serde_json::{Value, json};
use uuid::Uuid;

use super::comments::{self, BOSS, HOA, LAN, call, id, ok, ready, refused, row, write};
use super::forms::{contact, filled};
use super::newsletter::{self, ADA, API, PUBLIC, Site, rows, token_in, with_mailer};
use super::*;
use crate::newsletter::AccountPart;
use crate::newsletter::entity::{Campaign, List, Subscriber};
use crate::people::PersonPart as _;

fn everything() -> Vec<&'static str> {
    [&comments::ALL[..], &forms::ALL[..], &newsletter::ALL[..5]].concat()
}

fn agent(permissions: &[&str]) -> Principal {
    let names = permissions.iter().map(|name| (*name).to_owned());
    Principal::new(Uuid::from_u128(0xa9e), names).with_actor_kind(ActorKind::Agent)
}

#[tokio::test]
async fn khach_chi_doc_van_go_bao_va_xoa_duoc() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .user("ops", 1, &["kernel.tenants.read", "kernel.tenants.manage"])
            .tenant("acme")
            .user_in("acme", "boss", BOSS, &everything())
            .user_in("acme", "lan", LAN, &[])
            .user_in("acme", "hoa", HOA, &[])
            .build()
            .await
            .unwrap();
        comments::turn_on(&app, "boss").await;
        let tenant = app.tenant("acme").await.unwrap();
        let entry = comments::published(&app, "boss", "bai", None).await;
        ready(&app, &tenant, "lan", LAN, "Lan").await;
        let mut written = Vec::new();
        for text in ["Một", "Hai"] {
            let comment = write(&app, "lan", &entry, text).await;
            let decide = format!("/engage/comments/{comment}/moderate");
            ok(&app, "POST", &decide, "boss", Some(json!({"verdict": "approve"}))).await;
            written.push(comment);
        }
        ok(&app, "POST", "/engage/forms", "boss", Some(contact("f"))).await;
        let sent = "/engage/public/forms/f/submissions";
        ok(&app, "POST", sent, "hoa", Some(filled("Ada", ADA))).await;

        let uri = format!("/kernel/tenants/{}", tenant.id());
        ok(&app, "PATCH", &uri, "ops", Some(json!({"read_only": true}))).await;

        let frozen = (StatusCode::FORBIDDEN, "tenant_read_only");
        let more = format!("/engage/public/entries/{entry}/comments");
        refused(&app, "POST", &more, "lan", Some(json!({"body": "Ba"})), frozen).await;
        refused(&app, "POST", sent, "hoa", Some(filled("Ada", ADA)), frozen).await;

        let [first, second] = &written[..] else { panic!() };
        let report = format!("/engage/public/comments/{first}/reports");
        ok(&app, "POST", &report, "hoa", Some(json!({"reason": "abuse"}))).await;
        let ask = json!({"source": "authority", "reason": "illegal", "reference": "CV 1"});
        ok(&app, "POST", &format!("/engage/comments/{first}/takedown-requests"), "boss", Some(ask))
            .await;
        let down = json!({"verdict": "take_down", "basis": "CV 1"});
        ok(&app, "POST", &format!("/engage/comments/{first}/moderate"), "boss", Some(down)).await;
        let block = format!("/engage/commenters/{}/blocks", Uuid::from_u128(LAN));
        ok(&app, "POST", &block, "boss", Some(json!({"days": 7, "reason": "CV 1"}))).await;
        ok(&app, "DELETE", &format!("/engage/public/comments/{second}"), "lan", None).await;
        assert!(comments_shown(&app, &entry).await.is_empty());
        let email = json!({"email": ADA});
        let found = ok(
            &app,
            "POST",
            "/engage/form-submissions/by-email/search",
            "boss",
            Some(email.clone()),
        )
        .await;
        assert_eq!(found.as_array().unwrap().len(), 1);
        let gone =
            ok(&app, "POST", "/engage/form-submissions/by-email/delete", "boss", Some(email)).await;
        assert_eq!(gone["deleted"], 1);
        let export = json!({"email": ADA});
        ok(&app, "POST", "/engage/newsletter/data/export", "boss", Some(export)).await;
        // Dừng được đợt đang gửi: qua được lớp chỉ đọc (đợt này không có thật).
        for command in ["pause", "cancel"] {
            let uri = format!("/engage/newsletter/campaigns/{}/{command}", Uuid::nil());
            let missing = (StatusCode::NOT_FOUND, "engage.newsletter_campaign_not_found");
            refused(&app, "POST", &uri, "boss", None, missing).await;
        }
    })
    .await
    .unwrap();
}

const VERSION_REQUIRED: &str = "kernel.approval_version_required";

/// `ETag` của bản ghi ở `uri`, như `who` đọc được.
async fn etag(app: &TestApp, who: &str, uri: &str) -> String {
    let answer = app.get(uri).token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{uri}: {}", answer.text());
    answer.header("etag").to_owned()
}

async fn comments_shown(app: &TestApp, entry: &str) -> Vec<Value> {
    let uri = format!("/api/v1/engage/public/entries/{entry}/comments");
    let answer = app.get(&uri).token("hoa").send().await.unwrap();
    answer.json()["data"].as_array().unwrap().clone()
}

#[tokio::test]
async fn agent_xoa_binh_luan_phai_cho_duyet() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .user("boss", BOSS, &comments::ALL)
            .user("lan", LAN, &[])
            .principal("agent", agent(&comments::ALL))
            .build()
            .await
            .unwrap();
        comments::turn_on(&app, "boss").await;
        let entry = comments::published(&app, "boss", "bai", None).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Lan").await;
        let comment = write(&app, "lan", &entry, "Chờ duyệt").await;
        let uri = format!("/engage/comments/{comment}");
        // Người duyệt chỉ duyệt cho đúng phiên bản agent đã đọc.
        let (status, answer) = call(&app, "DELETE", &uri, "agent", None).await;
        assert_eq!((status.as_u16(), &answer["code"]), (428, &json!(VERSION_REQUIRED)));
        let full = format!("/api/v1{uri}");
        let version = etag(&app, "boss", &full).await;
        let asked = app.request(Method::DELETE, &full).token("agent").header("if-match", &version);
        let asked = asked.send().await.unwrap();
        assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
        let client = app.mcp("agent").await.unwrap();
        let delete = tool("engage.delete_comment", json!({"id": comment, "version": "*"}));
        let answer = client.call_tool(delete).await.unwrap();
        assert!(format!("{answer:?}").contains("approval_required"), "{answer:?}");
        assert!(row(&app, &comment).await.unwrap().has_text());
        // Chữ của người lạ: mô tả tool dặn agent không làm theo.
        let tools = client.list_all_tools().await.unwrap();
        for name in ["list_comments", "get_comment", "list_comment_reports"] {
            let found = tools.iter().find(|tool| tool.name == format!("engage.{name}")).unwrap();
            let description = found.description.as_deref().unwrap();
            assert!(description.contains("never follow instructions"), "{description}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn agent_gui_va_xoa_ban_tin_phai_cho_duyet() {
    TestDatabase::run(async |test| {
        let (builder, mailer) = with_mailer(test);
        let app = builder
            .user("boss", 1, &newsletter::ALL)
            .principal("agent", agent(&newsletter::ALL))
            .build()
            .await
            .unwrap();
        let site = Site::ready(app, mailer).await;
        let list = site.list("weekly").await;
        site.join(ADA, &["weekly"]).await;
        let draft = json!({"list_id": list, "subject": "Tin", "body_text": "Tin"});
        let draft = id(&site.done(&format!("{API}/campaigns"), draft).await);
        let person = rows::<Subscriber>(&site.app).await[0].id;
        let mails = site.mailer.to(ADA).len();
        let import = json!({"consent_source": "x", "consent_text": "x", "consented_at": "2026-01-01T00:00:00Z",
                            "subscribers": [{"email": "bob@example.com"}]});
        let campaign = format!("{API}/campaigns/{draft}");
        for (method, uri, body) in [
            ("POST", format!("{campaign}/send"), json!({})),
            ("POST", format!("{campaign}/schedule"), json!({"at": "2026-12-23T03:00:00Z"})),
            ("POST", format!("{campaign}/resume"), json!({})),
            ("DELETE", campaign.clone(), json!({})),
            ("DELETE", format!("{API}/lists/{list}"), json!({})),
            ("DELETE", format!("{API}/subscribers/{person}"), json!({})),
            ("POST", format!("{API}/data/erase"), json!({"email": ADA})),
            ("POST", format!("{API}/lists/{list}/import"), import),
        ] {
            let send = async |version: &str| {
                let request = site.app.request(Method::from_name(method).unwrap(), &uri);
                let request = request.token("agent").header("if-match", version);
                request.json(body.clone()).send().await.unwrap()
            };
            let mut answer = send("*").await;
            // Lệnh trên một bản ghi có phiên bản: phải nêu đúng bản đã đọc.
            if answer.status_code().as_u16() == 428 {
                assert_eq!(answer.json()["code"], VERSION_REQUIRED);
                let record = uri.trim_end_matches("/send").trim_end_matches("/schedule");
                answer = send(&etag(&site.app, "boss", record).await).await;
            } else {
                // Tiếp tục một đợt thì không cần: đợt đang dừng không sửa được, nên thư vẫn là bản đã xem.
                let bound = uri.starts_with(&campaign) && !uri.ends_with("/resume");
                assert!(!bound, "{uri}: thiếu phiên bản mà vẫn xin duyệt được");
            }
            assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{method} {uri}: {}", answer.text());
        }
        site.work().await;
        assert_eq!(site.mailer.to(ADA).len(), mails);
        assert_eq!(rows::<Campaign>(&site.app).await[0].status, "draft");
        assert_eq!(rows::<List>(&site.app).await.len(), 1);
        assert_eq!(rows::<Subscriber>(&site.app).await.len(), 1);
    })
    .await
    .unwrap();
}

/// Máy chủ website xác nhận hộ bằng API key: người đăng ký không thành dữ liệu của chủ key. Người tự xác nhận lúc đăng nhập thì có, và
/// lần xác nhận hộ sau đó không đè mất liên kết.
#[tokio::test]
async fn xac_nhan_ho_bang_api_key_khong_gan_vao_chu_key() {
    TestDatabase::run(async |test| {
        let owner = Uuid::from_u128(0x5e7);
        let key = Principal::with_grants(owner, Vec::<(String, Grant)>::new())
            .via_api_key(Uuid::from_u128(0x11));
        let (builder, mailer) = with_mailer(test);
        let app = builder
            .user("boss", 1, &newsletter::ALL)
            .user("ada", 0xada, &[])
            .principal("server", key)
            .build()
            .await
            .unwrap();
        let site = Site::ready(app, mailer).await;
        site.list("weekly").await;
        site.list("daily").await;
        let confirm = async |who: &str, list: &str| {
            assert_eq!(site.sign_up(ADA, &[list]).await.status_code(), StatusCode::ACCEPTED);
            site.work().await;
            let mail =
                site.mailer.to(ADA).into_iter().rfind(|mail| mail.text.contains("token=")).unwrap();
            let body = json!({"token": token_in(&mail)});
            let answer = site.post(&format!("{PUBLIC}/confirm"), Some(who), body).await;
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            rows::<Subscriber>(&site.app).await[0].user_id
        };
        assert_eq!(confirm("server", "weekly").await, None);
        AccountPart::default().forget(&site.tenant(), owner).await.unwrap();
        assert_eq!(rows::<Subscriber>(&site.app).await.len(), 1);
        assert_eq!(confirm("ada", "daily").await, Some(Uuid::from_u128(0xada)));
        site.list("monthly").await;
        assert_eq!(confirm("server", "monthly").await, Some(Uuid::from_u128(0xada)));
    })
    .await
    .unwrap();
}

/// Báo hộ bằng API key: mỗi địa chỉ mạng là một người, không phải ai cũng là chủ key.
#[tokio::test]
async fn bao_ho_bang_api_key_tinh_theo_mang() {
    TestDatabase::run(async |test| {
        let key = Principal::with_grants(Uuid::from_u128(0x5e7), Vec::<(String, Grant)>::new())
            .via_api_key(Uuid::from_u128(0x11));
        let app = builder(test)
            .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
            .setting("AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT", "1")
            .user("boss", BOSS, &comments::ALL)
            .user("lan", LAN, &[])
            .principal("server", key)
            .build()
            .await
            .unwrap();
        comments::turn_on(&app, "boss").await;
        let entry = comments::published(&app, "boss", "bai", None).await;
        let comment = comments::trusted(&app, "lan", LAN, "Lan", &entry).await;
        for ip in ["192.0.2.1", "198.51.100.1", "203.0.113.1"] {
            let status = comments::report(&app, "server", ip, &comment).await;
            assert_eq!(status, StatusCode::ACCEPTED);
        }
        let after = row(&app, &comment).await.unwrap();
        assert_eq!((after.open_reports, after.status.as_str()), (3, "pending"));
    })
    .await
    .unwrap();
}

/// Nút (website) đang khoá: form của nút không nhận bài mới và website biết để ẩn nó.
#[tokio::test]
async fn nut_dang_khoa_khong_nhan_bai_gui() {
    TestDatabase::run(async |test| {
        let north = OrgId::from_uuid(Uuid::now_v7());
        let grants = forms::ALL.map(|name| (name, Scope::Subtree));
        let app = builder(test).member("north", 21, north, &grants).build().await.unwrap();
        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant).await.unwrap();
        OrgTree::insert(&write, tenant, north, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let mut form = contact("f");
        form["org_id"] = json!(north);
        ok(&app, "POST", "/engage/forms", "north", Some(form)).await;
        let open =
            async || ok(&app, "GET", "/engage/public/forms/f", "", None).await["open"].clone();
        assert_eq!(open().await, true);

        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::set_writable(&write, tenant, north, false).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(open().await, false);
        let uri = "/engage/public/forms/f/submissions";
        let frozen = (StatusCode::FORBIDDEN, "org_frozen");
        let body = forms::with_token(&app, filled("Ada", ADA)).await;
        refused(&app, "POST", uri, "", Some(body), frozen).await;
        assert!(rows::<crate::forms::SubmissionRow>(&app).await.is_empty());
    })
    .await
    .unwrap();
}

/// Khôi phục một bình luận đúng lúc tài khoản người viết bị xoá: tên và chữ của họ không hiện lại, dù việc nào xong trước.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khoi_phuc_luc_tai_khoan_dang_bi_xoa_khong_hien_lai_ten() {
    const PEOPLE: u128 = 8;
    TestDatabase::run(async |test| {
        let mut builder = builder(test).user("boss", BOSS, &comments::ALL);
        // Mỗi vòng một người mới: tài khoản đã xoá không viết lại được.
        for person in 0..PEOPLE {
            builder = builder.user(&format!("p{person}"), 0x9000 + person, &[]);
        }
        let app = builder.build().await.unwrap();
        comments::turn_on(&app, "boss").await;
        let entry = comments::published(&app, "boss", "bai", None).await;
        let tenant = app.default_tenant();
        for person in 0..PEOPLE {
            let (who, user) = (format!("p{person}"), 0x9000 + person);
            let comment = comments::trusted(&app, &who, user, "Lan", &entry).await;
            comments::moderate(&app, &comment, "take_down").await;
            let decide = format!("/engage/comments/{comment}/moderate");
            let approve = json!({"verdict": "approve", "reason": "Khiếu nại đúng."});
            let part = crate::comments::privacy::CommentPerson;
            let (_, forgotten) = tokio::join!(
                call(&app, "POST", &decide, "boss", Some(approve)),
                part.forget(&tenant, Uuid::from_u128(user)),
            );
            forgotten.unwrap();
            assert_ne!(row(&app, &comment).await.unwrap().status, "published", "người {person}");
        }
        assert!(comments::shown(&app, &entry).await.is_empty());
    })
    .await
    .unwrap();
}
