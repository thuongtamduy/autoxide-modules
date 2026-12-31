//! Ẩn bài vì lý do pháp lý (`restrictions.rs`), phía quản trị: kiểm dữ liệu, quyền ẩn và quyền gỡ ẩn tách nhau, việc bị
//! chặn trong lúc ẩn, nhiều lệnh ẩn, gỡ ẩn kèm đăng bản đã sửa, khách chỉ đọc, sổ và bản gốc, dọn hết hạn, tool MCP, ghi
//! đồng thời, cách ly khách. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::tenancy::OrgTree;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::mcp::McpClient;
use autoxide_testkit::{TestApp, TestDatabase, leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::org_tests::{ALL, app as org_app, call, entry as entry_at, id, made, publish};
use crate::publish_tests::payloads;
use crate::restrictions::Restriction;
use crate::restrictions_public_tests::{app, complaint, lift, resolve, restrict};
use crate::schedules_tests::at;
use crate::support_tests::{Auth, delete_account};

/// Mã lỗi của một lệnh bị từ chối.
async fn refused(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (u16, String) {
    let (status, problem) = call(app, method, uri, who, body).await;
    (status.as_u16(), problem["code"].as_str().unwrap_or_default().to_owned())
}

fn because() -> Option<Value> {
    Some(json!({"lift_reason": "Đã sửa"}))
}

fn agent(permissions: &[&str]) -> Principal {
    let names = permissions.iter().map(|name| (*name).to_owned());
    Principal::new(Uuid::from_u128(0xa9e), names).with_actor_kind(ActorKind::Agent)
}

async fn live_post(app: &TestApp, who: &str, slug: &str) -> String {
    let post = id(&entry_at(app, who, None, "post", &format!("Bài {slug}"), slug).await);
    publish(app, who, &post).await;
    post
}

#[tokio::test]
async fn kiem_du_lieu_va_tinh_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = live_post(&app, "ada", "bai").await;
        let uri = format!("/entries/{post}/restrictions");
        let long = "a".repeat(501);
        for (change, field) in [
            (json!({"basis": "  "}), "basis"),
            (json!({"basis": long}), "basis"),
            (json!({"basis": "a\u{7}b"}), "basis"),
            (json!({"basis": "a\u{202e}b"}), "basis"),
            (json!({"reason": "khac"}), "reason"),
            (json!({"channel": "fax"}), "channel"),
            (json!({"urgent": true}), "urgent"),
            (json!({"source": "authority"}), "authority"),
            (json!({"received_at": Timestamp::now() + Duration::from_hours(1)}), "received_at"),
            (json!({"received_at": Timestamp::now() - Duration::from_days(31)}), "received_at"),
        ] {
            let mut body = complaint();
            body.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            let (status, problem) = call(&app, "POST", &uri, "ada", Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{change}: {problem}");
            assert_eq!(problem["errors"][0]["field"], field, "{problem}");
        }
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0, StatusCode::OK, "chưa lệnh nào ẩn");

        let received = Timestamp::now() - Duration::from_hours(2);
        let ask = json!({
            "source": "authority", "urgent": true, "reason": "illegal", "basis": "NĐ 147/2024 Điều 24",
            "authority": "Cơ quan A", "channel": "phone", "received_at": received,
        });
        let done = made(&app, &uri, "ada", ask).await;
        let due: Timestamp = serde_json::from_value(done["restriction"]["due_at"].clone()).unwrap();
        assert_eq!(due.since(received).as_hours(), 6, "tính từ lúc nhận, không phải lúc nhập");
    })
    .await
    .unwrap();
}

/// Trong lúc ẩn không đường nào đưa nội dung trở lại hay xoá dấu vết; sửa nháp thì được.
#[tokio::test]
async fn dang_an_thi_khong_dang_xoa_dich_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = live_post(&app, "ada", "bai").await;
        let publish_later = json!({"action": "publish", "run_at": at(60)});
        let later = format!("/entries/{post}/schedules");
        let waiting = id(&made(&app, &later, "ada", publish_later).await);
        let down = json!({"action": "unpublish", "run_at": at(120)});
        let down = id(&made(&app, &later, "ada", down).await);
        let restriction = restrict(&app, "ada", &post).await;

        let entry = call(&app, "GET", &format!("/entries/{post}"), "ada", None).await.1;
        assert_eq!(
            (&entry["data"]["restricted"], &entry["data"]["status"]),
            (&json!(true), &json!("published"))
        );
        let list = call(&app, "GET", "/entries", "ada", None).await.1;
        assert_eq!(list["data"][0]["restricted"], true);

        let hidden = (409, "content.entry_restricted".to_owned());
        let english = json!({"locale": "en", "title": "A", "slug": "a"});
        for (method, uri, body) in [
            ("POST", format!("/entries/{post}/publish"), None),
            ("DELETE", format!("/entries/{post}"), None),
            ("POST", later.clone(), Some(json!({"action": "publish", "run_at": at(60)}))),
            ("POST", format!("/entries/{post}/translations"), Some(english)),
        ] {
            assert_eq!(refused(&app, method, &uri, "ada", body).await, hidden, "{method} {uri}");
        }
        // Lịch đăng bị huỷ ngay (đằng nào cũng hỏng), lịch gỡ thì giữ.
        let one = async |schedule: &str| {
            let uri = format!("{later}/{schedule}");
            call(&app, "GET", &uri, "ada", None).await.1["data"]["status"].clone()
        };
        assert_eq!((one(&waiting).await, one(&down).await), (json!("canceled"), json!("pending")));

        let change = json!({"title": "Đã sửa"});
        let (status, _) =
            call(&app, "PATCH", &format!("/entries/{post}"), "ada", Some(change)).await;
        assert_eq!(status, StatusCode::OK, "sửa nháp để khắc phục thì được");
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 451);
        lift(&app, "ada", &restriction).await;
        publish(&app, "ada", &post).await;
        let gone = refused(&app, "DELETE", &format!("/entries/{post}"), "ada", None).await;
        assert_eq!(gone.0, 204, "gỡ ẩn xong thì xoá được");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hai_lenh_an_go_het_moi_hien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = live_post(&app, "ada", "bai").await;
        let first = restrict(&app, "ada", &post).await;
        let second = restrict(&app, "ada", &post).await;
        let half = lift(&app, "ada", &first).await;
        assert_eq!(half["entry_restricted"], true);
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 451);
        let again =
            refused(&app, "POST", &format!("/restrictions/{first}/lift"), "ada", because()).await;
        assert_eq!(again, (409, "content.restriction_lifted".to_owned()));
        let active = format!("/restrictions?entry_id={post}&active=true");
        let active = call(&app, "GET", &active, "ada", None).await.1;
        assert_eq!(active["data"].as_array().unwrap().len(), 1);
        assert_eq!(active["data"][0]["id"], json!(second));
        lift(&app, "ada", &second).await;
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Gỡ ẩn kèm đăng bản đã sửa: một bước, bản vi phạm không hiện lại; luật đăng từ chối thì vẫn ẩn, không gỡ dở.
#[tokio::test]
async fn go_an_kem_dang_ban_da_sua() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = live_post(&app, "ada", "bai").await;
        let first = restrict(&app, "ada", &post).await;
        let second = restrict(&app, "ada", &post).await;
        let change = json!({"title": "Đã sửa"});
        call(&app, "PATCH", &format!("/entries/{post}"), "ada", Some(change)).await;

        let uri = format!("/restrictions/{first}/lift-and-publish");
        let other = refused(&app, "POST", &uri, "ada", because()).await;
        assert_eq!(other, (409, "content.entry_restricted".to_owned()));
        let kept = call(&app, "GET", &format!("/restrictions/{first}"), "ada", None).await.1;
        assert_eq!(kept["data"]["restriction"]["lifted_at"], Value::Null, "không gỡ dở");

        lift(&app, "ada", &second).await;
        let done = made(&app, &uri, "ada", json!({"lift_reason": "Đã bỏ đoạn sai"})).await;
        assert_eq!(done["entry_restricted"], false);
        let (status, found) = resolve(&app, "/bai-viet/bai").await;
        assert_eq!((status, &found["data"]["entry"]["title"]), (StatusCode::OK, &json!("Đã sửa")));
        let entry = call(&app, "GET", &format!("/entries/{post}"), "ada", None).await.1;
        assert_eq!(
            entry["data"]["version"], done["entry_version"],
            "phiên bản trả về dùng tiếp được"
        );
        // Bản gốc vẫn là chữ người đọc thấy lúc ẩn, không theo bản sửa.
        let kept = call(&app, "GET", &format!("/restrictions/{first}"), "ada", None).await.1;
        assert_eq!(kept["data"]["content"]["title"], "Bài bai", "{kept}");
        assert_eq!(kept["data"]["content"]["body"]["type"], "doc");
    })
    .await
    .unwrap();
}

/// Quyền ẩn, quyền gỡ ẩn và quyền biên tập tách nhau; sổ chỉ người có quyền ẩn đọc được.
#[tokio::test]
async fn quyen_tach_nhau() {
    TestDatabase::run(async |test| {
        let editor: Vec<&str> =
            ALL.iter().copied().filter(|name| !name.contains("restrictions")).collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .user("editor", 2, &editor)
            .user("clerk", 3, &["content.read", "content.restrictions.manage"])
            .user("blind", 4, &["content.restrictions.manage", "content.restrictions.lift"])
            .user("lead", 5, &["content.read", "content.restrictions.lift"])
            .module(crate::module());
        let app = app.build().await.unwrap();
        let post = live_post(&app, "ada", "bai").await;
        let hide = format!("/entries/{post}/restrictions");
        let denied = (403, "permission_denied".to_owned());
        assert_eq!(refused(&app, "POST", &hide, "editor", Some(complaint())).await, denied);
        assert_eq!(refused(&app, "GET", "/restrictions", "editor", None).await, denied);
        assert_eq!(refused(&app, "POST", &hide, "lead", Some(complaint())).await, denied);
        // Không đọc được bài thì không ẩn được, và không dò được id nào có thật.
        let nowhere = format!("/entries/{}/restrictions", Uuid::now_v7());
        for uri in [&hide, &nowhere] {
            assert_eq!(refused(&app, "POST", uri, "blind", Some(complaint())).await, denied);
        }
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0, StatusCode::OK);

        let restriction = restrict(&app, "clerk", &post).await;
        let up = format!("/restrictions/{restriction}/lift");
        for who in ["clerk", "editor"] {
            assert_eq!(refused(&app, "POST", &up, who, because()).await, denied, "{who}");
        }
        let both = format!("/restrictions/{restriction}/lift-and-publish");
        assert_eq!(
            refused(&app, "POST", &both, "lead", because()).await,
            denied,
            "cần cả quyền đăng"
        );
        let erase = format!("/restrictions/{restriction}/erase-content");
        let why = Some(json!({"erase_reason": "x"}));
        assert_eq!(refused(&app, "POST", &erase, "clerk", why).await, denied);
        // Người chỉ gỡ được ẩn cũng tìm thấy lệnh cần gỡ; sổ mang nguyên văn bài nên phải đọc được bài.
        let one = format!("/restrictions/{restriction}");
        for who in ["clerk", "lead"] {
            assert_eq!(refused(&app, "GET", &one, who, None).await.0, 200, "{who}");
            assert_eq!(refused(&app, "GET", "/restrictions", who, None).await.0, 200, "{who}");
        }
        let nowhere = format!("/restrictions/{}", Uuid::now_v7());
        for uri in [one.as_str(), &nowhere, "/restrictions"] {
            assert_eq!(refused(&app, "GET", uri, "blind", None).await, denied, "{uri}");
        }
        lift(&app, "lead", &restriction).await;
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhanh_khac_khong_thay_khong_cham_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = org_app(test).await;
        let post = id(&entry_at(&app, "north", Some(tree.a), "post", "Bài A", "bai-a").await);
        publish(&app, "north", &post).await;
        let hide = format!("/entries/{post}/restrictions");
        assert_eq!(refused(&app, "POST", &hide, "south", Some(complaint())).await.0, 404);
        let restriction = restrict(&app, "north", &post).await;
        let one = format!("/restrictions/{restriction}");
        for (method, uri, body) in [
            ("GET", one.clone(), None),
            ("POST", format!("{one}/lift"), because()),
            ("POST", format!("{one}/lift-and-publish"), because()),
            ("POST", format!("{one}/erase-content"), Some(json!({"erase_reason": "x"}))),
        ] {
            let answer = refused(&app, method, &uri, "south", body).await;
            assert_eq!(answer, (404, "content.restriction_not_found".to_owned()), "{method} {uri}");
        }
        let list = call(&app, "GET", "/restrictions", "south", None).await.1;
        assert_eq!(list["data"], json!([]));
        // Đang ẩn thì không chuyển sang website khác; gỡ ẩn rồi chuyển thì sổ đi theo.
        let transfer = format!("/entries/{post}/transfer");
        let to = Some(json!({"org_id": tree.b.as_uuid()}));
        let blocked = refused(&app, "POST", &transfer, "boss", to.clone()).await;
        assert_eq!(blocked, (409, "content.entry_restricted".to_owned()));
        lift(&app, "north", &restriction).await;
        assert_eq!(call(&app, "POST", &transfer, "boss", to).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", &one, "south", None).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", &one, "north", None).await.0, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Luật đặt hạn giờ nên ẩn được cả khi khách chỉ đọc hay nút của website đang khoá.
#[tokio::test]
async fn khach_chi_doc_va_nut_dang_khoa_van_an_duoc() {
    TestDatabase::run(async |test| {
        let ops = ["kernel.tenants.read", "kernel.tenants.manage"];
        let builder = TestApp::builder(test).user("ops", 1, &ops).tenant("acme");
        let app = builder.user_in("acme", "ada", 2, &ALL).module(crate::module());
        let app = app.build().await.unwrap();
        let post = live_post(&app, "ada", "bai").await;
        let tenant = app.tenant("acme").await.unwrap();
        let uri = format!("/api/v1/kernel/tenants/{}", tenant.id());
        let answer = app.patch(&uri).token("ops").json(json!({"read_only": true})).send();
        let answer = answer.await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

        let restriction = restrict(&app, "ada", &post).await;
        let frozen = (403, "tenant_read_only".to_owned());
        let both = format!("/restrictions/{restriction}/lift-and-publish");
        assert_eq!(refused(&app, "POST", &both, "ada", because()).await, frozen);
        let lifted = lift(&app, "ada", &restriction).await;
        assert_eq!(lifted["entry_restricted"], false, "ẩn nhầm thì sửa lại được");
    })
    .await
    .unwrap();
    TestDatabase::run(async |test| {
        let (app, tree) = org_app(test).await;
        let post = id(&entry_at(&app, "north", Some(tree.a), "post", "Bài A", "bai-a").await);
        publish(&app, "north", &post).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let tenant = app.default_tenant().id();
        OrgTree::set_writable(&write, tenant, tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let down =
            refused(&app, "POST", &format!("/entries/{post}/unpublish"), "north", None).await;
        assert_eq!(down.1, "org_frozen", "gỡ thường thì không được");
        restrict(&app, "north", &post).await;
        assert_eq!(resolve(&app, "/bai-viet/bai-a").await.0.as_u16(), 451);
    })
    .await
    .unwrap();
}

/// Sổ sống lâu hơn mục, xoá được bản gốc khi có người đòi, và job dọn chỉ xoá lệnh đã gỡ quá 24 tháng.
#[tokio::test]
async fn so_ban_goc_va_don_het_han() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = live_post(&app, "ada", "bai").await;
        let old = restrict(&app, "ada", &post).await;
        lift(&app, "ada", &old).await;
        let fresh = restrict(&app, "ada", &post).await;
        lift(&app, "ada", &fresh).await;
        let (status, _) = call(&app, "DELETE", &format!("/entries/{post}"), "ada", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let other = live_post(&app, "ada", "khac").await;
        let active = restrict(&app, "ada", &other).await;

        let one = format!("/restrictions/{fresh}");
        let kept = call(&app, "GET", &one, "ada", None).await.1;
        assert_eq!(kept["data"]["content"]["title"], "Bài bai", "mục đã xoá, sổ còn: {kept}");
        let why = || Some(json!({"erase_reason": "Yêu cầu số 7"}));
        let erase = |id: &str| format!("/restrictions/{id}/erase-content");
        let blank = Some(json!({"erase_reason": " "}));
        assert_eq!(refused(&app, "POST", &erase(&fresh), "ada", blank).await.0, 422);
        let early = refused(&app, "POST", &erase(&active), "ada", why()).await;
        assert_eq!(early, (409, "content.restriction_active".to_owned()), "chứng cứ còn cần");
        for _ in 0..2 {
            assert_eq!(refused(&app, "POST", &erase(&fresh), "ada", why()).await.0, 200);
        }
        let kept = call(&app, "GET", &one, "ada", None).await.1;
        assert_eq!(kept["data"]["content"], Value::Null);
        assert_eq!(kept["data"]["restriction"]["erase_reason"], "Yêu cầu số 7");
        assert_eq!(kept["data"]["restriction"]["content_erased_by"], json!(Uuid::from_u128(0xada)));
        assert!(!kept.to_string().contains("Bài bai"), "{kept}");
        assert_eq!(payloads(&app, "content.restriction_content_erased").await.len(), 1);

        let tenant = app.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        let long_ago = Timestamp::now() - Duration::from_days(800);
        for restriction in [&old, &active] {
            // Lệnh chưa gỡ dù cũ tới đâu cũng ở lại.
            let mut update =
                transaction.update::<Restriction>().set(Restriction::CREATED_AT, long_ago);
            if restriction == &old {
                update = update.set(Restriction::LIFTED_AT, Some(long_ago));
            }
            let id = Uuid::parse_str(restriction).unwrap();
            update.filter(Restriction::ID.eq(id)).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();
        let kind = crate::restrictions_clean::CLEAN;
        let job = JobContext::for_database(app.database().clone(), kind, Value::Null, 1);
        crate::restrictions_clean::Clean { text_months: 12 }
            .run(&job.declared_by(&crate::module().manifest()))
            .await
            .unwrap();
        let left = call(&app, "GET", "/restrictions?order=asc", "ada", None).await.1;
        let left: Vec<String> = left["data"].as_array().unwrap().iter().map(id).collect();
        assert_eq!(left, [fresh, active]);
    })
    .await
    .unwrap();
}

/// Tài khoản của người ẩn bị xoá: sổ vẫn giữ ID người xử lý (luật bắt lưu tới hết hạn); bản xuất của họ có việc này nhưng
/// không có căn cứ hay nội dung bài.
#[tokio::test]
async fn so_giu_nguoi_xu_ly_khi_tai_khoan_bi_xoa() {
    TestDatabase::run(async |test| {
        let builder = TestApp::builder(test).user("ada", 0xada, &ALL).module(Auth);
        let app = builder.module(crate::module()).build().await.unwrap();
        let post = live_post(&app, "ada", "bai").await;
        let restriction = restrict(&app, "ada", &post).await;
        let people = crate::people::People::offline();
        let ada = Uuid::from_u128(0xada);
        let export = PersonalData::export(&people, &app.default_tenant(), ada).await.unwrap();
        assert_eq!(export["restrictions"][0]["id"], json!(restriction));
        assert!(!export["restrictions"].to_string().contains("Dân sự"), "{export}");
        delete_account(&app, 0xada).await;
        let kept = call(&app, "GET", &format!("/restrictions/{restriction}"), "ada", None).await.1;
        assert_eq!(kept["data"]["restriction"]["restricted_by"], json!(ada));
        let entry = call(&app, "GET", &format!("/entries/{post}"), "ada", None).await.1;
        assert_eq!(entry["data"]["created_by"], Value::Null, "dấu khác thì bỏ như trước");
    })
    .await
    .unwrap();
}

/// Event không mang căn cứ, số văn bản, ghi chú (đi tới webhook và nhật ký).
#[tokio::test]
async fn event_khong_mang_chi_tiet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = live_post(&app, "ada", "bai").await;
        let ask = json!({
            "source": "authority", "reason": "illegal", "basis": "KIN-can-cu", "authority": "KIN-co-quan",
            "reference": "KIN-so", "note": "KIN-ghi-chu",
        });
        let done = made(&app, &format!("/entries/{post}/restrictions"), "ada", ask).await;
        let up = format!("/restrictions/{}/lift", id(&done["restriction"]));
        // Cơ quan yêu cầu gỡ thì hiện lại phải có căn cứ.
        assert_eq!(refused(&app, "POST", &up, "ada", because()).await.0, 422);
        let why = json!({"lift_reason": "KIN-ly-do", "lift_basis": "KIN-xac-nhan"});
        let lifted = made(&app, &up, "ada", why).await;
        assert_eq!(lifted["restriction"]["lift_basis"], "KIN-xac-nhan");
        for (name, hidden) in
            [("content.entry_restricted", true), ("content.entry_restriction_lifted", false)]
        {
            let sent = payloads(&app, name).await;
            assert_eq!(sent.len(), 1, "{name}");
            assert_eq!(sent[0]["entry_restricted"], hidden);
            assert_eq!(sent[0]["published_path"], "/bai");
            assert!(!sent[0].to_string().contains("KIN-"), "{}", sent[0]);
        }
    })
    .await
    .unwrap();
}

/// Tool MCP đi cùng service: ẩn được ngay; đưa nội dung trở lại thì agent phải chờ người duyệt.
#[tokio::test]
async fn tool_mcp() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ada", 0xada, &ALL).principal("bot", agent(&ALL));
        let app = app.module(crate::module()).build().await.unwrap();
        let post = live_post(&app, "ada", "bai").await;
        let client = app.mcp("bot").await.unwrap();
        let mut hide = complaint();
        hide["entry_id"] = json!(post);
        hide["version"] = json!("*");
        let hidden = client.call_tool(tool("content.restrict_entry", hide)).await.unwrap();
        assert_ne!(hidden.is_error, Some(true), "{hidden:?}");
        let hidden = hidden.structured_content.unwrap();
        let hidden = id(&hidden["data"]["restriction"]);
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 451);
        let list = tool("content.list_restrictions", json!({"active": true}));
        let list = client.call_tool(list).await.unwrap().structured_content.unwrap();
        assert_eq!(list["data"][0]["restricted_by_kind"], "agent", "{list}");
        // Tool tự xin duyệt, cho agent lẫn phiên của người: chưa duyệt thì không gì đổi, và phải nêu đúng phiên bản.
        let entry = call(&app, "GET", &format!("/entries/{post}"), "ada", None).await.1;
        let version = &entry["data"]["version"];
        let person = app.mcp("ada").await.unwrap();
        let code = |answer: &Value| answer["code"].as_str().unwrap_or_default().to_owned();
        let asked = async |client: &McpClient, name: &str, args: Value| {
            let answer = client.call_tool(tool(name, args)).await.unwrap();
            assert_eq!(answer.is_error, Some(true), "{name}: {answer:?}");
            answer.structured_content.unwrap()
        };
        let up = |version: &Value| json!({"id": hidden, "version": version, "lift_reason": "x"});
        let erase = json!({"id": hidden, "erase_reason": "x"});
        for client in [&client, &person] {
            for name in ["content.lift_restriction", "content.lift_restriction_and_publish"] {
                let answer = asked(client, name, up(&json!("*"))).await;
                assert_eq!(code(&answer), "kernel.approval_version_required", "{name}: {answer}");
                let answer = asked(client, name, up(version)).await;
                assert_eq!(code(&answer), "kernel.approval_pending", "{name}: {answer}");
            }
            let answer = asked(client, "content.erase_restriction_content", erase.clone()).await;
            assert_eq!(code(&answer), "kernel.approval_pending", "{answer}");
        }
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 451);

        // Không ai duyệt được qua MCP; người duyệt ở REST thì lệnh của agent chạy đúng một lần.
        let waiting = asked(&client, "content.lift_restriction", up(version)).await;
        let approval = &waiting["approval"];
        let decide = json!({"id": approval["id"], "decision": "approve"});
        let refused = person.call_tool(tool("kernel.decide_approval", decide)).await;
        assert!(format!("{refused:?}").contains("kernel.approval_outside_mcp"), "{refused:?}");
        let uri = format!("{}/approve", approval["url"].as_str().unwrap());
        let given = app.post(&uri).token("ada").send().await.unwrap();
        assert!(given.status_code().is_success(), "{}", given.text());
        let done = client.call_tool(tool("content.lift_restriction", up(version))).await.unwrap();
        assert_ne!(done.is_error, Some(true), "{done:?}");
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 200);
        let again = asked(&client, "content.lift_restriction", up(version)).await;
        assert_eq!(code(&again), "kernel.approval_pending", "{again}");
        assert_eq!(again["approval"]["previous"]["status"], "used", "{again}");
    })
    .await
    .unwrap();
}

/// Ẩn đúng lúc bài đang được đăng lại, và hai người gỡ cùng lúc: kết quả luôn là một trong hai thứ tự, không bao giờ lộ bài.
#[tokio::test]
async fn ghi_dong_thoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = live_post(&app, "ada", "bai").await;
        for _ in 0..5 {
            let again = format!("/entries/{post}/publish");
            let (_, restriction) =
                tokio::join!(call(&app, "POST", &again, "ada", None), restrict(&app, "ada", &post));
            assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 451);
            let up = format!("/restrictions/{restriction}/lift");
            let (one, two) = tokio::join!(
                call(&app, "POST", &up, "ada", because()),
                call(&app, "POST", &up, "ada", because())
            );
            let mut both = [one.0.as_u16(), two.0.as_u16()];
            both.sort_unstable();
            assert_eq!(both, [200, 409], "{} {}", one.1, two.1);
            assert_eq!(resolve(&app, "/bai-viet/bai").await.0, StatusCode::OK);
        }
        let stale = app.post(&format!("/api/v1/content/entries/{post}/restrictions")).token("ada");
        let stale = stale.header("if-match", "\"1\"").json(complaint()).send().await.unwrap();
        assert_eq!(stale.status_code(), StatusCode::PRECONDITION_FAILED);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cach_ly_khach() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("acme")
            .user_in("acme", "ada", 1, &ALL)
            .tenant("globex")
            .user_in("globex", "eve", 2, &ALL)
            .module(crate::module());
        let app = app.build().await.unwrap();
        let title = "Dấu riêng của acme";
        let post = id(&entry_at(&app, "ada", None, "post", title, "bai").await);
        publish(&app, "ada", &post).await;
        let restriction = restrict(&app, "ada", &post).await;
        let leaks = leak_check(&app, "eve", title, &[("id", restriction.clone())]).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        let up = format!("/restrictions/{restriction}/lift");
        let up = refused(&app, "POST", &up, "eve", because()).await;
        assert_eq!(up, (404, "content.restriction_not_found".to_owned()));
    })
    .await
    .unwrap();
}

/// Danh sách theo phạm vi (chỉ đọc đúng nút): thấy lệnh ẩn của nút mình, không thấy của nút dưới.
#[tokio::test]
async fn danh_sach_theo_do_sau_quyen() {
    TestDatabase::run(async |test| {
        let own = [("content.read", Scope::Unit), ("content.restrictions.manage", Scope::Unit)];
        let node = autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::now_v7());
        let below = autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::now_v7());
        let far = autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::now_v7());
        let app = TestApp::builder(test).member("clerk", 1, node, &own).user("boss", 2, &ALL);
        let app = app.module(crate::module()).build().await.unwrap();
        crate::org_tests::plant(&app, node, far, below).await;
        for (org, slug) in [(node, "tren"), (below, "duoi")] {
            let post = id(&entry_at(&app, "boss", Some(org), "post", slug, slug).await);
            restrict(&app, "boss", &post).await;
        }
        let list = call(&app, "GET", "/restrictions", "clerk", None).await.1;
        let titles: Vec<&str> = list["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["title"].as_str())
            .collect();
        assert_eq!(titles, ["tren"]);
    })
    .await
    .unwrap();
}

/// Agent hiện lại nội dung hay xoá chứng cứ qua REST thì chờ người duyệt; gỡ ẩn thì phải nêu đúng phiên bản mục (`If-Match`), vì lần duyệt
/// chỉ dùng được cho bản đó.
#[tokio::test]
async fn agent_go_an_qua_rest_phai_cho_duyet() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ada", 0xada, &ALL).principal("bot", agent(&ALL));
        let app = app.module(crate::module()).build().await.unwrap();
        let post = live_post(&app, "ada", "bai").await;
        let restriction = restrict(&app, "bot", &post).await;
        let entry = call(&app, "GET", &format!("/entries/{post}"), "ada", None).await.1;
        let version = format!("\"{}\"", entry["data"]["version"].as_str().unwrap());
        let one = format!("/restrictions/{restriction}");
        for (action, body) in [
            ("lift", because()),
            ("lift-and-publish", because()),
            ("erase-content", Some(json!({"erase_reason": "x"}))),
        ] {
            let send = async |version: &str| {
                let uri = format!("/api/v1/content{one}/{action}");
                let request = app.post(&uri).token("bot").header("if-match", version);
                request.json(body.clone().unwrap()).send().await.unwrap()
            };
            // Xoá bản gốc thì không có phiên bản để gắn: nó không đổi từ lúc ẩn.
            if action.starts_with("lift") {
                let any = send("*").await;
                assert_eq!(any.status_code().as_u16(), 428, "{action}: {}", any.text());
            }
            let answer = send(&version).await;
            assert_eq!(answer.status_code(), StatusCode::ACCEPTED, "{action}: {}", answer.text());
        }
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 451);
        let kept = call(&app, "GET", &one, "ada", None).await.1;
        assert_eq!(kept["data"]["content"]["title"], "Bài bai");
        assert_eq!(refused(&app, "POST", &format!("{one}/lift"), "ada", because()).await.0, 200);
    })
    .await
    .unwrap();
}

/// `If-Match` của việc gỡ ẩn là phiên bản của MỤC: thiếu 428, cũ 412. Ẩn thì nêu các bản dịch còn hiện.
#[tokio::test]
async fn phien_ban_va_ban_dich_con_hien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let post = live_post(&app, "ada", "bai").await;
        let english = json!({"locale": "en", "title": "Post", "slug": "post"});
        let english = made(&app, &format!("/entries/{post}/translations"), "ada", english).await;
        publish(&app, "ada", &id(&english)).await;
        let done = made(&app, &format!("/entries/{post}/restrictions"), "ada", complaint()).await;
        let left = json!([{"entry_id": english["id"], "locale": "en"}]);
        assert_eq!(done["visible_translations"], left);
        let uri = format!("/api/v1/content/restrictions/{}/lift", id(&done["restriction"]));
        for (version, expected) in [(None, 428), (Some("\"1\""), 412)] {
            let mut request = app.post(&uri).token("ada");
            if let Some(version) = version {
                request = request.header("if-match", version);
            }
            let answer = request.json(because().unwrap()).send().await.unwrap();
            assert_eq!(answer.status_code().as_u16(), expected, "{}", answer.text());
        }
    })
    .await
    .unwrap();
}

/// Ẩn đua với xoá và với chuyển nút: hoặc việc kia thắng trước, hoặc bị từ chối vì đang ẩn — không bao giờ mất mục đang ẩn,
/// không lỗi máy chủ.
#[tokio::test]
async fn an_dua_voi_xoa_va_chuyen_nut() {
    TestDatabase::run(async |test| {
        let (app, tree) = org_app(test).await;
        for n in 0..4 {
            let slug = format!("bai-{n}");
            let post = id(&entry_at(&app, "boss", Some(tree.a), "post", &slug, &slug).await);
            publish(&app, "boss", &post).await;
            let entry = format!("/entries/{post}");
            let hide = format!("{entry}/restrictions");
            let transfer = format!("{entry}/transfer");
            let to = Some(json!({"org_id": tree.b.as_uuid()}));
            let hiding = refused(&app, "POST", &hide, "boss", Some(complaint()));
            let (hidden, other) = if n % 2 == 0 {
                tokio::join!(hiding, refused(&app, "DELETE", &entry, "boss", None))
            } else {
                tokio::join!(hiding, refused(&app, "POST", &transfer, "boss", to))
            };
            assert!(hidden.0 < 500 && other.0 < 500, "{hidden:?} {other:?}");
            if hidden.0 == 200 {
                assert_eq!(resolve(&app, &format!("/bai-viet/{slug}")).await.0.as_u16(), 451);
                assert_eq!(call(&app, "GET", &entry, "boss", None).await.0, StatusCode::OK);
            }
        }
    })
    .await
    .unwrap();
}

/// Lần duyệt chỉ dùng được cho đúng phiên bản đã xin: bản nháp đổi sau khi duyệt thì 412, xin và duyệt lại thì mới hiện.
#[tokio::test]
async fn lan_duyet_gan_voi_phien_ban() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).user("ada", 0xada, &ALL).principal("bot", agent(&ALL));
        let app = app.module(crate::module()).build().await.unwrap();
        let post = live_post(&app, "ada", "bai").await;
        let restriction = restrict(&app, "ada", &post).await;
        let entry = format!("/entries/{post}");
        let uri = format!("/api/v1/content/restrictions/{restriction}/lift");
        // Xin, được duyệt; trả phiên bản và id lần duyệt để gửi lại.
        let approved = async || {
            let read = call(&app, "GET", &entry, "ada", None).await.1;
            let version = format!("\"{}\"", read["data"]["version"].as_str().unwrap());
            let asked = app.post(&uri).token("bot").header("if-match", &version);
            let asked = asked.json(because().unwrap()).send().await.unwrap();
            assert_eq!(asked.status_code(), StatusCode::ACCEPTED, "{}", asked.text());
            let approval = asked.json()["data"]["id"].as_str().unwrap().to_owned();
            let decide = format!("/api/v1/kernel/approvals/{approval}/approve");
            let decided = app.post(&decide).token("ada").send().await.unwrap();
            assert_eq!(decided.status_code(), StatusCode::OK, "{}", decided.text());
            (version, approval)
        };
        let again = async |(version, approval): (String, String)| {
            let request = app.post(&uri).token("bot").header("if-match", &version);
            let request = request.header("autoxide-approval", &approval);
            let answer = request.json(because().unwrap()).send().await.unwrap();
            (answer.status_code().as_u16(), answer.text())
        };
        let first = approved().await;
        let change = Some(json!({"title": "Đổi sau khi duyệt"}));
        assert_eq!(call(&app, "PATCH", &entry, "ada", change).await.0, StatusCode::OK);
        let late = again(first).await;
        assert_eq!(late.0, 412, "{}", late.1);
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0.as_u16(), 451);
        let done = again(approved().await).await;
        assert_eq!(done.0, 200, "{}", done.1);
        assert_eq!(resolve(&app, "/bai-viet/bai").await.0, StatusCode::OK);
    })
    .await
    .unwrap();
}
