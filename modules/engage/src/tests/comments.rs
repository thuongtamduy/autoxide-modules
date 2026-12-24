//! Test phần bình luận: đồ dùng chung, và người đọc viết / sửa / xoá / đọc công khai. Duyệt, báo vi phạm, chặn ở
//! `comments_moderation.rs`; cách ly khách và nhánh ở `comments_orgs.rs`; dữ liệu cá nhân ở `comments_privacy.rs`.

use autoxide_kernel::access::PhoneVerification;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Duration;
use autoxide_testkit::http::Method;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::comments::entity::{Comment, Thread};

pub(super) const BOSS: u128 = 0xb055;
pub(super) const LAN: u128 = 0x1a4;
pub(super) const MINH: u128 = 0x314;
pub(super) const HOA: u128 = 0x40a;

/// Mọi quyền cần cho người quản lý trong test.
pub(super) const ALL: [&str; 9] = [
    "content.read",
    "content.write",
    "content.delete",
    "content.publish",
    "engage.comments.read",
    "engage.comments.moderate",
    "engage.comments.manage",
    "engage.comments.delete",
    "kernel.settings.manage",
];

/// `boss` có mọi quyền; `lan`, `minh`, `hoa` là người đọc đăng nhập, không permission nào. Bình luận đã BẬT.
pub(super) async fn app(test: &TestDatabase) -> TestApp {
    let app = builder(test)
        // `X-Forwarded-For` là địa chỉ người gọi (`report`): tự ẩn đếm theo số mạng khác nhau.
        .setting("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")
        .setting("AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT", "1")
        .user("boss", BOSS, &ALL)
        .user("lan", LAN, &[])
        .user("minh", MINH, &[])
        .user("hoa", HOA, &[])
        .build()
        .await
        .unwrap();
    turn_on(&app, "boss").await;
    app
}

pub(super) async fn turn_on(app: &TestApp, who: &str) {
    setting(app, who, "engage.comments_enabled", "true").await;
}

pub(super) async fn setting(app: &TestApp, who: &str, name: &str, value: &str) {
    let answer = app
        .put(&format!("/api/v1/kernel/settings/{name}"))
        .token(who)
        .json(json!({ "value": value }))
        .send()
        .await
        .unwrap();
    assert!(answer.status_code().is_success(), "{}", answer.json());
}

/// Một request (`who` rỗng: không đăng nhập), `If-Match: *` cho mọi lệnh ghi. Trả (mã, thân JSON).
pub(super) async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1{uri}")).header("if-match", "*");
    if !who.is_empty() {
        request = request.token(who);
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

/// Gọi phải thành công; trả `data` (hay cả thân khi là một trang).
pub(super) async fn ok(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> Value {
    let (status, answer) = call(app, method, uri, who, body).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer.get("data").cloned().unwrap_or(answer)
}

/// Gọi phải bị từ chối với đúng mã HTTP và mã lỗi.
pub(super) async fn refused(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
    expected: (StatusCode, &str),
) {
    let (status, answer) = call(app, method, uri, who, body).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (expected.0, Some(expected.1)),
        "{uri}: {answer}"
    );
}

pub(super) fn id(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

/// Bài đang đăng, viết bởi `who` ở nút `org`.
pub(super) async fn published(app: &TestApp, who: &str, slug: &str, org: Option<Uuid>) -> String {
    let mut body = json!({"kind": "post", "locale": "vi", "title": slug, "slug": slug});
    if let Some(org) = org {
        body["org_id"] = json!(org);
    }
    let entry = id(&ok(app, "POST", "/content/entries", who, Some(body)).await);
    ok(app, "POST", &format!("/content/entries/{entry}/publish"), who, None).await;
    entry
}

/// Tài khoản `user` có số điện thoại đã xác thực như `phone` nói; `None`: đã gỡ.
pub(super) fn set_phone(
    app: &TestApp,
    tenant: &TenantContext,
    user: u128,
    phone: Option<PhoneVerification>,
) {
    let accounts = app.api::<FakeAccountVerification>().unwrap();
    let user = Uuid::from_u128(user);
    match phone {
        Some(phone) => accounts.set_phone(tenant.id(), user, phone),
        None => accounts.remove_phone(tenant.id(), user),
    }
}

/// Chủ tài khoản đã gõ mã gửi tới số di động Việt Nam của mình.
pub(super) const PROVED: Option<PhoneVerification> = Some(PhoneVerification::by_owner(true));

/// `who` (id `user`) đã xác thực số di động và chọn tên `name`.
pub(super) async fn ready(
    app: &TestApp,
    tenant: &TenantContext,
    who: &str,
    user: u128,
    name: &str,
) {
    set_phone(app, tenant, user, PROVED);
    ok(app, "PUT", "/engage/public/comments/me", who, Some(json!({"display_name": name}))).await;
}

pub(super) async fn write(app: &TestApp, who: &str, entry: &str, body: &str) -> String {
    let uri = format!("/engage/public/entries/{entry}/comments");
    id(&ok(app, "POST", &uri, who, Some(json!({ "body": body }))).await)
}

pub(super) async fn reply(app: &TestApp, who: &str, entry: &str, to: &str, body: &str) -> String {
    let uri = format!("/engage/public/entries/{entry}/comments");
    id(&ok(app, "POST", &uri, who, Some(json!({"body": body, "reply_to_id": to}))).await)
}

/// `who` (rỗng: không đăng nhập) báo bình luận từ địa chỉ `ip`.
pub(super) async fn report(app: &TestApp, who: &str, ip: &str, comment: &str) -> StatusCode {
    let mut request = app
        .post(&format!("/api/v1/engage/public/comments/{comment}/reports"))
        .header("x-forwarded-for", ip)
        .json(json!({"reason": "abuse"}));
    if !who.is_empty() {
        request = request.token(who);
    }
    request.send().await.unwrap().status_code()
}

pub(super) async fn moderate(app: &TestApp, id: &str, verdict: &str) -> Value {
    let body = json!({"verdict": verdict, "reason": "Đã xem.", "basis": "Luật 116/2025/QH15"});
    ok(app, "POST", &format!("/engage/comments/{id}/moderate"), "boss", Some(body)).await
}

/// `who` xác thực, chọn tên, và có một bình luận đã được duyệt ở bài `entry`: từ nay khỏi chờ.
pub(super) async fn trusted(
    app: &TestApp,
    who: &str,
    user: u128,
    name: &str,
    entry: &str,
) -> String {
    ready(app, &app.default_tenant(), who, user, name).await;
    let first = write(app, who, entry, &format!("Chào, mình là {name}")).await;
    moderate(app, &first, "approve").await;
    first
}

/// Bình luận gốc đang hiện của bài, như người không đăng nhập thấy.
pub(super) async fn shown(app: &TestApp, entry: &str) -> Vec<Value> {
    let uri = format!("/engage/public/entries/{entry}/comments");
    ok(app, "GET", &uri, "", None).await.as_array().unwrap().clone()
}

pub(super) async fn counted(app: &TestApp, entry: &str) -> i64 {
    let uri = format!("/engage/public/comments/counts?entry_ids={entry}");
    ok(app, "GET", &uri, "", None).await[0]["count"].as_i64().unwrap()
}

pub(super) async fn row(app: &TestApp, id: &str) -> Option<Comment> {
    autoxide_testkit::all_tenants(app.database())
        .read()
        .find::<Comment>()
        .filter(Comment::ID.eq(id.parse().unwrap()))
        .one()
        .await
        .unwrap()
}

/// Số đếm lưu sẵn phải khớp với đếm lại từ các dòng.
pub(super) async fn assert_counts(app: &TestApp) {
    let read = autoxide_testkit::all_tenants(app.database()).read();
    let comments = read.find::<Comment>().all().await.unwrap();
    for thread in read.find::<Thread>().all().await.unwrap() {
        let live =
            comments.iter().filter(|c| c.entry_id == thread.entry_id && c.is("published")).count();
        assert_eq!(thread.comment_count, i32::try_from(live).unwrap(), "{thread:?}");
    }
    for root in comments.iter().filter(|c| c.root_id.is_none()) {
        let live =
            comments.iter().filter(|c| c.root_id == Some(root.id) && c.is("published")).count();
        assert_eq!(root.reply_count, i32::try_from(live).unwrap(), "{root:?}");
        assert_eq!(root.listed, root.is("published") || live > 0, "{root:?}");
    }
}

const NAME: &str = "/engage/public/comments/me";

#[tokio::test]
async fn chi_tai_khoan_tu_xac_thuc_so_viet_nam_moi_duoc_viet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.default_tenant();
        let entry = published(&app, "boss", "bai", None).await;
        let uri = format!("/engage/public/entries/{entry}/comments");
        let body = || Some(json!({"body": "Hay quá"}));
        let required = (StatusCode::FORBIDDEN, "engage.comments_verification_required");
        let (status, _) = call(&app, "POST", &uri, "", body()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        ok(&app, "PUT", NAME, "lan", Some(json!({"display_name": "Lan"}))).await;
        refused(&app, "POST", &uri, "lan", body(), required).await;
        // Quản trị viên đặt hộ, số nước ngoài hay số bàn: chưa đủ.
        for phone in [PhoneVerification::by_administrator(true), PhoneVerification::by_owner(false)]
        {
            set_phone(&app, &tenant, LAN, Some(phone));
            refused(&app, "POST", &uri, "lan", body(), required).await;
            assert_eq!(ok(&app, "GET", NAME, "lan", None).await["phone_verified"], false);
        }
        set_phone(&app, &tenant, LAN, PROVED);
        assert_eq!(ok(&app, "GET", NAME, "lan", None).await["phone_verified"], true);
        ok(&app, "POST", &uri, "lan", body()).await;
        // Gỡ số thì thôi ngay, không chờ event nào.
        set_phone(&app, &tenant, LAN, None);
        refused(&app, "POST", &uri, "lan", Some(json!({"body": "Nữa"})), required).await;

        // Có số mà chưa chọn tên.
        set_phone(&app, &tenant, MINH, PROVED);
        let name = (StatusCode::CONFLICT, "engage.comments_name_required");
        refused(&app, "POST", &uri, "minh", body(), name).await;
    })
    .await
    .unwrap();
}

/// API key của chính người đó, AI agent: không được viết thay người.
#[tokio::test]
async fn khoa_api_va_agent_khong_viet_duoc() {
    use autoxide_kernel::access::{ActorKind, Principal};
    TestDatabase::run(async |test| {
        let user = Uuid::from_u128(LAN);
        let key = Principal::new(user, []).via_api_key(Uuid::from_u128(7));
        let agent = Principal::new(user, []).with_actor_kind(ActorKind::Agent);
        let support = Principal::new(user, []).with_actor_kind(ActorKind::Support);
        let app = builder(test)
            .user("boss", BOSS, &ALL)
            .user("lan", LAN, &[])
            .principal("key", key)
            .principal("agent", agent)
            .principal("support", support)
            .build()
            .await
            .unwrap();
        turn_on(&app, "boss").await;
        let entry = published(&app, "boss", "bai", None).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Lan").await;
        let uri = format!("/engage/public/entries/{entry}/comments");
        for who in ["key", "agent", "support"] {
            let expected = (StatusCode::FORBIDDEN, "engage.comments_person_required");
            refused(&app, "POST", &uri, who, Some(json!({"body": "x y"})), expected).await;
            refused(&app, "GET", NAME, who, None, expected).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn binh_luan_dau_cho_duyet_roi_hien_ngay_va_tra_loi_theo_luong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Lan").await;
        let first = write(&app, "lan", &entry, "Chào mọi người").await;
        assert!(shown(&app, &entry).await.is_empty(), "the first comment waits");
        let queue = ok(&app, "GET", "/engage/comments?status=pending", "boss", None).await;
        assert_eq!(queue[0]["id"], json!(first));
        assert_eq!(queue[0]["held_for"], "first_comment");
        // Người khác không trả lời được bình luận đang chờ, và không biết nó có.
        ready(&app, &app.default_tenant(), "minh", MINH, "Minh").await;
        let uri = format!("/engage/public/entries/{entry}/comments");
        let answer = Some(json!({"body": "Trả lời", "reply_to_id": first}));
        let missing = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        refused(&app, "POST", &uri, "minh", answer, missing).await;

        moderate(&app, &first, "approve").await;
        assert_eq!(shown(&app, &entry).await[0]["author_name"], "Lan");
        let second = write(&app, "lan", &entry, "Bình luận sau thì hiện ngay").await;
        assert_eq!(shown(&app, &entry).await[0]["id"], json!(second));

        // Trả lời một trả lời vẫn nằm dưới cùng gốc, nhớ mình trả lời ai.
        let answer = reply(&app, "minh", &entry, &first, "Chào Lan").await;
        moderate(&app, &answer, "approve").await;
        let nested = reply(&app, "lan", &entry, &answer, "Chào Minh").await;
        let uri = format!("/engage/public/comments/{first}/replies?order=asc");
        let replies = ok(&app, "GET", &uri, "", None).await;
        assert_eq!(replies.as_array().unwrap().len(), 2);
        assert_eq!(replies[1]["id"], json!(nested));
        assert_eq!(replies[1]["reply_to_id"], json!(answer));
        assert_eq!(replies[1]["reply_to_name"], "Minh");
        let roots = shown(&app, &entry).await;
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[1]["reply_count"], 2);
        assert_eq!(counted(&app, &entry).await, 4);
        // Trả lời bình luận của bài khác: không có.
        let other = published(&app, "boss", "bai-khac", None).await;
        let uri = format!("/engage/public/entries/{other}/comments");
        let wrong = Some(json!({"body": "Nhầm bài", "reply_to_id": first}));
        refused(&app, "POST", &uri, "lan", wrong, missing).await;
        assert_counts(&app).await;
    })
    .await
    .unwrap();
}

/// Nội dung độc hại: ra khỏi server chỉ là chữ đã thoát; câu trả lời công khai không có id tài khoản hay trạng thái duyệt.
#[tokio::test]
async fn html_cua_nguoi_viet_khong_bao_gio_thanh_the() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        let raw = "<script>alert('x')</script>\n<img src=x onerror=alert(1)> https://example.com/?a=1&b=\"onclick=\"";
        write(&app, "lan", &entry, raw).await;
        let item = shown(&app, &entry).await[0].clone();
        assert_eq!(item["body"], json!(raw));
        assert_eq!(
            item["body_html"],
            "&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;<br>\n&lt;img src=x onerror=alert(1)&gt; \
             <a href=\"https://example.com/?a=1&amp;b=\" rel=\"nofollow ugc noopener\">https://example.com/?a=1&amp;b=</a>\
             &quot;onclick=&quot;"
        );
        let text = item.to_string();
        assert!(!text.contains(&Uuid::from_u128(LAN).to_string()), "{text}");
        for hidden in ["author_id", "status", "held_for", "org_id", "open_reports"] {
            assert!(item.get(hidden).is_none(), "{hidden}");
        }
        // Chữ vô hình, đảo chiều, rỗng, quá dài; tên giả.
        let uri = format!("/engage/public/entries/{entry}/comments");
        for bad in ["a\u{202E}b", "a\u{200B}b", "  ", &"a".repeat(3001)] {
            let (status, _) = call(&app, "POST", &uri, "lan", Some(json!({ "body": bad }))).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
        }
        for bad in ["\u{0430}dmin", "", "a\u{202E}b", "---"] {
            let (status, _) = call(&app, "PUT", NAME, "lan", Some(json!({"display_name": bad}))).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn link_tu_nghi_ngo_va_ten_moi_thi_cho_duyet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        setting(&app, "boss", "engage.comments_held_words", "cá độ, casino").await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        for (body, why) in [
            ("https://a.example https://b.example www.c.example", "links"),
            ("Vào CÁ  ĐỘ nào", "words"),
        ] {
            let held = write(&app, "lan", &entry, body).await;
            let row = row(&app, &held).await.unwrap();
            assert_eq!((row.status.as_str(), row.held_for.as_deref()), ("pending", Some(why)));
        }
        // Đổi tên: tên mới phải qua duyệt, bình luận cũ giữ tên cũ.
        ok(&app, "PUT", NAME, "lan", Some(json!({"display_name": "Quản trị viên"}))).await;
        let renamed = write(&app, "lan", &entry, "Tin tôi đi").await;
        assert_eq!(row(&app, &renamed).await.unwrap().held_for.as_deref(), Some("first_comment"));
        assert!(shown(&app, &entry).await.iter().all(|item| item["author_name"] == "Lan"));
        // Người gửi chỉ biết là đang xem xét.
        let mine = ok(&app, "GET", "/engage/public/comments/mine", "lan", None).await;
        assert_eq!(mine[0]["state"], "in_review");
        assert!(mine[0].get("held_for").is_none());
        // Ô bẫy có chữ: trả lời y như thường, lưu là spam, người gửi vẫn chỉ thấy "đang xem xét".
        let uri = format!("/engage/public/entries/{entry}/comments");
        let trap = Some(json!({"body": "Mua ngay", "website": "http://x.example"}));
        let trapped = id(&ok(&app, "POST", &uri, "lan", trap).await);
        assert_eq!(row(&app, &trapped).await.unwrap().status, "spam");
        let mine = ok(&app, "GET", "/engage/public/comments/mine", "lan", None).await;
        assert_eq!(mine[0]["state"], "in_review");
        assert_counts(&app).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn sua_trong_15_phut_qua_lai_cac_buoc_xet() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        ready(&app, &app.default_tenant(), "minh", MINH, "Minh").await;
        let mine = write(&app, "lan", &entry, "Bản đầu").await;
        let uri = format!("/engage/public/comments/{mine}");
        let text = |body: &str| Some(json!({ "body": body }));

        // Thiếu `If-Match`: 428; bản cũ: 412.
        let bare = app.patch(&format!("/api/v1{uri}")).token("lan").json(json!({"body": "x y"}));
        assert_eq!(bare.send().await.unwrap().status_code(), StatusCode::PRECONDITION_REQUIRED);
        let seen = ok(&app, "GET", "/engage/public/comments/mine", "lan", None).await[0].clone();
        app.clock().advance(Duration::from_mins(1));
        let after = ok(&app, "PATCH", &uri, "lan", text("Bản hai")).await;
        assert_eq!((&after["state"], &after["body"]), (&json!("published"), &json!("Bản hai")));
        let stale = app
            .patch(&format!("/api/v1{uri}"))
            .token("lan")
            .header("if-match", &format!("\"{}\"", seen["version"].as_str().unwrap()))
            .json(json!({"body": "Bản ba"}));
        assert_eq!(stale.send().await.unwrap().status_code(), StatusCode::PRECONDITION_FAILED);

        // Người khác: như không có, với cả sửa lẫn xoá.
        let missing = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        refused(&app, "PATCH", &uri, "minh", text("Của Minh"), missing).await;
        refused(&app, "DELETE", &uri, "minh", None, missing).await;
        // Sửa thành quảng cáo thì về hàng chờ, không còn hiện.
        let spam = "https://a.example https://b.example https://c.example";
        assert_eq!(ok(&app, "PATCH", &uri, "lan", text(spam)).await["state"], "in_review");
        assert_eq!(shown(&app, &entry).await.len(), 1);
        assert_counts(&app).await;
        // Bài dính bẫy spam sửa được y như bài chờ duyệt (không lộ bộ lọc), và vẫn là spam.
        let trap = Some(json!({"body": "Mua ngay", "website": "x"}));
        let post = format!("/engage/public/entries/{entry}/comments");
        let trapped = id(&ok(&app, "POST", &post, "lan", trap).await);
        let own = format!("/engage/public/comments/{trapped}");
        assert_eq!(ok(&app, "PATCH", &own, "lan", text("Mua mau")).await["state"], "in_review");
        assert_eq!(row(&app, &trapped).await.unwrap().status, "spam");
        // Quá 15 phút.
        app.clock().advance(Duration::from_mins(15));
        let late = (StatusCode::CONFLICT, "engage.comment_not_editable");
        refused(&app, "PATCH", &uri, "lan", text("Muộn rồi"), late).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xoa_binh_luan_cua_minh_giu_cho_khi_con_tra_loi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let root = trusted(&app, "lan", LAN, "Lan", &entry).await;
        ready(&app, &app.default_tenant(), "minh", MINH, "Minh").await;
        let answer = reply(&app, "minh", &entry, &root, "Trả lời Lan").await;
        moderate(&app, &answer, "approve").await;
        // Tắt bình luận vẫn xoá được của mình.
        setting(&app, "boss", "engage.comments_enabled", "false").await;
        ok(&app, "DELETE", &format!("/engage/public/comments/{root}"), "lan", None).await;
        let roots = shown(&app, &entry).await;
        assert_eq!(roots[0]["state"], "deleted");
        for gone in ["author_name", "body", "body_html"] {
            assert_eq!(roots[0][gone], Value::Null, "{gone}");
        }
        let kept = row(&app, &root).await.unwrap();
        assert_eq!((kept.body.as_str(), kept.author_name.as_str(), kept.author_id), ("", "", None));
        assert_eq!(counted(&app, &entry).await, 1);
        assert_counts(&app).await;
        // Trả lời cuối cùng cũng xoá: luồng trống.
        ok(&app, "DELETE", &format!("/engage/public/comments/{answer}"), "minh", None).await;
        assert!(shown(&app, &entry).await.is_empty());
        assert_counts(&app).await;
        // Xoá lần nữa: không còn.
        let missing = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        refused(&app, "DELETE", &format!("/engage/public/comments/{root}"), "lan", None, missing)
            .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tat_binh_luan_dong_bai_va_bai_khong_dang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let comment = trusted(&app, "lan", LAN, "Lan", &entry).await;
        let uri = format!("/engage/public/entries/{entry}/comments");
        let body = |text: &str| Some(json!({ "body": text }));

        setting(&app, "boss", "engage.comments_enabled", "false").await;
        let off = (StatusCode::CONFLICT, "engage.comments_off");
        refused(&app, "POST", &uri, "lan", body("Mới"), off).await;
        let own = format!("/engage/public/comments/{comment}");
        refused(&app, "PATCH", &own, "lan", body("Sửa"), off).await;
        assert_eq!(shown(&app, &entry).await.len(), 1, "what is there stays readable");
        turn_on(&app, "boss").await;

        // Đóng: cả bài chưa có bình luận nào cũng đóng được.
        let quiet = published(&app, "boss", "bai-kin", None).await;
        for id in [&entry, &quiet] {
            let thread = format!("/engage/comment-threads/{id}");
            let changed = ok(&app, "PUT", &thread, "boss", Some(json!({"closed": true}))).await;
            assert_eq!(changed["closed"], true);
        }
        let closed = (StatusCode::CONFLICT, "engage.comments_closed");
        refused(&app, "POST", &uri, "lan", body("Mới"), closed).await;
        let counts = format!("/engage/public/comments/counts?entry_ids={entry},{quiet}");
        let counts = ok(&app, "GET", &counts, "", None).await;
        assert!(counts.as_array().unwrap().iter().all(|count| count["open"] == false));
        let thread = format!("/engage/comment-threads/{entry}");
        ok(&app, "PUT", &thread, "boss", Some(json!({"closed": false}))).await;

        // Bài gỡ xuống: đọc, viết, đếm, trả lời đều như không có; đăng lại thì hiện lại.
        ok(&app, "POST", &format!("/content/entries/{entry}/unpublish"), "boss", None).await;
        let missing = (StatusCode::NOT_FOUND, "engage.comment_entry_not_found");
        refused(&app, "GET", &uri, "", None, missing).await;
        refused(&app, "POST", &uri, "lan", body("Mới"), missing).await;
        let hidden = (StatusCode::NOT_FOUND, "engage.comment_not_found");
        let replies = format!("/engage/public/comments/{comment}/replies");
        refused(&app, "GET", &replies, "", None, hidden).await;
        let counts = format!("/engage/public/comments/counts?entry_ids={entry}");
        assert_eq!(ok(&app, "GET", &counts, "", None).await, json!([]));
        ok(&app, "POST", &format!("/content/entries/{entry}/publish"), "boss", None).await;
        assert_eq!(shown(&app, &entry).await.len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_trung_va_qua_tran_moi_gio() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        app.clock().set(app.clock().now());
        let entry = published(&app, "boss", "bai", None).await;
        ready(&app, &app.default_tenant(), "lan", LAN, "Lan").await;
        write(&app, "lan", &entry, "Cùng một câu").await;
        let uri = format!("/engage/public/entries/{entry}/comments");
        let again = Some(json!({"body": "Cùng một câu "}));
        let duplicate = (StatusCode::CONFLICT, "engage.comment_duplicate");
        refused(&app, "POST", &uri, "lan", again.clone(), duplicate).await;
        for n in 0..18 {
            write(&app, "lan", &entry, &format!("Câu số {n}")).await;
        }
        let full = (StatusCode::TOO_MANY_REQUESTS, "engage.too_many_submissions");
        refused(&app, "POST", &uri, "lan", Some(json!({"body": "Quá trần"})), full).await;
        // Một ngày sau thì cùng câu đó gửi lại được.
        app.clock().advance(Duration::from_hours(25));
        ok(&app, "POST", &uri, "lan", again).await;
    })
    .await
    .unwrap();
}

/// Nhiều người gửi, trả lời và xoá cùng lúc dưới một bài: một luồng duy nhất, số đếm khớp, không kẹt khoá.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gui_dong_thoi_so_dem_van_dung() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        let people = [("lan", LAN), ("minh", MINH), ("hoa", HOA)];
        for (who, user) in people {
            ready(&app, &app.default_tenant(), who, user, who).await;
        }
        // Ba bình luận đầu tiên của bài tới cùng lúc: cùng tạo dòng luồng.
        let uri = format!("/api/v1/engage/public/entries/{entry}/comments");
        let send = |who: &'static str, body: Value| app.post(&uri).token(who).json(body).send();
        let (a, b, c) = tokio::join!(
            send("lan", json!({"body": "Lan đây"})),
            send("minh", json!({"body": "Minh đây"})),
            send("hoa", json!({"body": "Hoa đây"})),
        );
        let first: Vec<String> =
            [a, b, c].into_iter().map(|answer| id(&answer.unwrap().json()["data"])).collect();
        for comment in &first {
            moderate(&app, comment, "approve").await;
        }
        assert_counts(&app).await;
        // Cùng một câu bấm gửi hai lần cùng lúc: đúng một lần được nhận.
        let twice = json!({"body": "Bấm hai lần"});
        let (a, b) = tokio::join!(send("lan", twice.clone()), send("lan", twice));
        let mut codes = [a.unwrap().status_code(), b.unwrap().status_code()];
        codes.sort_by_key(|code| code.as_u16());
        assert_eq!(codes, [StatusCode::ACCEPTED, StatusCode::CONFLICT]);
        // Trả lời, xoá gốc và duyệt đan nhau.
        let answer = |body: &str| json!({"body": body, "reply_to_id": first[0]});
        let own = format!("/api/v1/engage/public/comments/{}", first[0]);
        let decide = format!("/api/v1/engage/comments/{}/moderate", first[1]);
        let results = tokio::join!(
            send("minh", answer("Một")),
            send("hoa", answer("Hai")),
            app.delete(&own).token("lan").send(),
            send("minh", answer("Ba")),
            app.post(&decide)
                .token("boss")
                .header("if-match", "*")
                .json(json!({"verdict": "reject"}))
                .send(),
            send("hoa", json!({"body": "Gốc mới"})),
        );
        for code in [results.0, results.1, results.3].map(|answer| answer.unwrap().status_code()) {
            // Trả lời tới sau khi gốc bị xoá: 404; tới trước: nhận.
            assert!([StatusCode::ACCEPTED, StatusCode::NOT_FOUND].contains(&code), "{code}");
        }
        assert_eq!(results.2.unwrap().status_code(), StatusCode::NO_CONTENT);
        assert_eq!(results.4.unwrap().status_code(), StatusCode::OK);
        assert_eq!(results.5.unwrap().status_code(), StatusCode::ACCEPTED);
        assert_counts(&app).await;
        let threads = autoxide_testkit::all_tenants(app.database())
            .read()
            .find::<Thread>()
            .count()
            .await
            .unwrap();
        assert_eq!(threads, 1);
    })
    .await
    .unwrap();
}

/// Đọc công khai cache được và gửi lại `ETag` thì 304; phân trang keyset không lặp, không sót.
#[tokio::test]
async fn doc_cong_khai_cache_va_phan_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let entry = published(&app, "boss", "bai", None).await;
        trusted(&app, "lan", LAN, "Lan", &entry).await;
        for n in 0..4 {
            write(&app, "lan", &entry, &format!("Câu số {n}")).await;
        }
        let uri = format!("/api/v1/engage/public/entries/{entry}/comments");
        let first = app.get(&uri).send().await.unwrap();
        assert!(
            first.header("cache-control").contains("public"),
            "{:?}",
            first.header("cache-control")
        );
        let etag = first.header("etag").to_owned();
        let again = app.get(&uri).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::NOT_MODIFIED);

        let mut seen = Vec::new();
        let mut next = format!("{uri}?limit=2&order=asc");
        loop {
            let page = app.get(&next).send().await.unwrap().json();
            seen.extend(page["data"].as_array().unwrap().iter().map(|item| item["body"].clone()));
            let Some(cursor) = page["pagination"]["next_cursor"].as_str() else { break };
            next = format!("{uri}?limit=2&order=asc&cursor={cursor}");
        }
        assert_eq!(seen.len(), 5);
        assert_eq!(seen[4], "Câu số 3");
        // Bình luận của mình thì không bao giờ vào cache chung.
        let mine =
            app.get("/api/v1/engage/public/comments/mine").token("lan").send().await.unwrap();
        assert_eq!(mine.header("cache-control"), "no-store");
        // Số câu SQL không phụ thuộc số bình luận.
        let (_, few) = app.statements(app.get(&format!("{uri}?limit=1")).send()).await;
        let (_, many) = app.statements(app.get(&format!("{uri}?limit=5")).send()).await;
        assert_eq!(few.len(), many.len());
    })
    .await
    .unwrap();
}
