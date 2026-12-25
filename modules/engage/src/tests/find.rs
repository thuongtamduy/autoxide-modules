//! Ô tìm kiếm chung và số liệu tổng quan của core hỏi module này: đúng những dòng danh sách quản trị cho người đó xem, theo nhánh, theo khách; không
//! bao giờ tìm ra bài gửi, người đăng ký, bình luận; câu đếm đi trên index.

use autoxide_kernel::access::Scope;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantId};
use autoxide_kernel::time::Timestamp;
use serde_json::json;
use uuid::Uuid;

use super::comments::{self, ok};
use super::kit::{SqlQueries as _, stale};
use super::newsletter::{ADA, API, Site, with_mailer};
use super::*;
use crate::find::search_text;
use crate::forms::FormRow;
use crate::newsletter::entity::{Campaign, List};

const FIGURES: [&str; 3] =
    ["engage.unread_submissions", "engage.pending_comments", "engage.newsletter_subscribers"];

/// (loại, tên, dòng phụ) của mọi thứ `who` tìm ra ở module này, đã sắp; mọi nguồn phải trả lời.
async fn found(app: &TestApp, who: &str, query: &str) -> Vec<(String, String, String)> {
    let data = ok(app, "GET", &format!("/kernel/find?limit=20&{query}"), who, None).await;
    assert_eq!(data["incomplete"], json!([]), "{data}");
    let mut all = Vec::new();
    for group in data["groups"].as_array().unwrap() {
        let kind = group["kind"].as_str().unwrap();
        for item in group["items"].as_array().unwrap() {
            let text = |key: &str| item[key].as_str().unwrap_or_default().to_owned();
            all.push((kind.to_owned(), text("title"), text("subtitle")));
        }
    }
    all.retain(|(kind, ..)| kind.starts_with("engage."));
    all.sort();
    all
}

async fn titles(app: &TestApp, who: &str, query: &str) -> Vec<String> {
    found(app, who, query).await.into_iter().map(|(_, title, _)| title).collect()
}

/// Ba con số của module theo thứ tự [`FIGURES`]; `None`: người này không thấy con số đó.
async fn figures(app: &TestApp, who: &str, query: &str) -> [Option<i64>; 3] {
    let shown = ok(app, "GET", &format!("/kernel/figures{query}"), who, None).await;
    let shown = shown.as_array().unwrap().clone();
    FIGURES.map(|id| {
        let figure = shown.iter().find(|figure| figure["id"] == id)?;
        assert_eq!(figure["available"], json!(true), "{figure}");
        Some(figure["count"].as_i64().unwrap())
    })
}

/// Cùng ba con số, tính từ danh sách quản trị của module.
async fn listed(app: &TestApp, who: &str) -> [Option<i64>; 3] {
    let total = async |uri: String| {
        let (status, page) = comments::call(app, "GET", &uri, who, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {page}");
        page["pagination"]["total"].as_i64().unwrap()
    };
    let mut unread = 0;
    for form in ok(app, "GET", "/engage/forms", who, None).await.as_array().unwrap() {
        let form = form["id"].as_str().unwrap();
        unread += total(format!("/engage/forms/{form}/submissions?status=new&count=true")).await;
    }
    // Danh sách này không nhận `count`: đếm dòng của trang.
    let people = "/engage/newsletter/subscribers?status=subscribed&limit=200";
    let people = ok(app, "GET", people, who, None).await;
    [
        Some(unread),
        Some(total("/engage/comments?status=pending&count=true".to_owned()).await),
        Some(i64::try_from(people.as_array().unwrap().len()).unwrap()),
    ]
}

/// Hai website ở hai nhánh, mỗi bên một form, một danh sách, một đợt gửi. `north` / `south` có mọi quyền ở nhánh mình, `boss` ở cả khách.
struct Shops {
    site: Site,
    north: OrgId,
    south: OrgId,
}

impl Shops {
    async fn new(test: &TestDatabase) -> Shops {
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let all: Vec<&str> =
            [&super::forms::ALL[..], &super::newsletter::ALL, &comments::ALL].concat();
        let grants: Vec<(&str, Scope)> = all
            .iter()
            .filter(|name| !name.starts_with("kernel."))
            .map(|name| (*name, Scope::Subtree))
            .collect();
        let (builder, mailer) = with_mailer(test);
        let app = builder
            .user("boss", comments::BOSS, &all)
            .member("north", 2, north, &grants)
            .member("south", 3, south, &grants)
            .user("nobody", 4, &["content.read"])
            .user("lan", comments::LAN, &[])
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant().id();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant).await.unwrap();
        for unit in [north, south] {
            OrgTree::insert(&write, tenant, unit, root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let site = Site::ready(app, mailer).await;
        for (who, key, name) in [("north", "bac", "Bắc"), ("south", "nam", "Nam")] {
            let mut form = super::forms::contact(&format!("lien-he-{key}"));
            form["name"] = json!(format!("Hỏi đáp {name}"));
            ok(&site.app, "POST", "/engage/forms", who, Some(form)).await;
            let list = json!({"key": key, "name": format!("Hỏi thăm {name}"), "locale": "vi", "public": true, "consent_text": "Đồng ý."});
            let list = site.done_by(who, &format!("{API}/lists"), list).await;
            let body = json!({"list_id": list["id"], "subject": format!("Hỏi ý kiến {name}"), "body_text": "Chào."});
            site.done_by(who, &format!("{API}/campaigns"), body).await;
        }
        Shops { site, north, south }
    }
}

#[tokio::test]
async fn tim_dung_nhanh_va_theo_ten_moi() {
    TestDatabase::run(async |test| {
        let shops = Shops::new(test).await;
        let app = &shops.site.app;
        let row = |kind: &str, title: &str, more: &str| {
            (kind.to_owned(), title.to_owned(), more.to_owned())
        };
        let north = [
            row("engage.form", "Hỏi đáp Bắc", "lien-he-bac"),
            row("engage.newsletter_campaign", "Hỏi ý kiến Bắc", "Hỏi thăm Bắc"),
            row("engage.newsletter_list", "Hỏi thăm Bắc", "bac · vi"),
        ];
        // Không dấu, đầu từ, khác thứ tự.
        for query in ["q=hoi", "q=bac+HO"] {
            assert_eq!(found(app, "north", query).await, north, "{query}");
        }
        assert_eq!(titles(app, "boss", "q=hoi").await.len(), 6);
        assert_eq!(titles(app, "south", "q=hoi").await.len(), 3);
        assert_eq!(titles(app, "south", "q=bac").await, Vec::<String>::new());
        assert_eq!(titles(app, "nobody", "q=hoi").await, Vec::<String>::new());
        // Khoá của form cũng tìm được.
        assert_eq!(titles(app, "boss", "q=lien-he-nam").await, ["Hỏi đáp Nam"]);
        // Nút đang chọn chỉ thu hẹp.
        let at = |org: OrgId| format!("q=hoi&org_id={}", org.as_uuid());
        assert_eq!(found(app, "boss", &at(shops.north)).await, north);
        assert_eq!(titles(app, "north", &at(shops.south)).await, Vec::<String>::new());

        // Đổi tên thì tìm theo tên mới.
        for (uri, body) in [
            ("/engage/forms", json!({"name": "Góp ý"})),
            ("/engage/newsletter/lists", json!({"name": "Góp ý"})),
            ("/engage/newsletter/campaigns", json!({"subject": "Góp ý"})),
        ] {
            let id = comments::id(&ok(app, "GET", uri, "north", None).await[0]);
            ok(app, "PATCH", &format!("{uri}/{id}"), "north", Some(body)).await;
        }
        assert_eq!(titles(app, "north", "q=gop").await, ["Góp ý"; 3]);
        assert_eq!(titles(app, "north", "q=hoi").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn so_lieu_bang_danh_sach_va_khong_tim_ra_nguoi() {
    TestDatabase::run(async |test| {
        let shops = Shops::new(test).await;
        let (site, app) = (&shops.site, &shops.site.app);
        assert_eq!(figures(app, "boss", "").await, [Some(0); 3]);
        assert_eq!(figures(app, "nobody", "").await, [None; 3]);

        // Bắc: hai bài mới, một bài đã đọc; Nam: một bài mới.
        for key in ["lien-he-bac", "lien-he-bac", "lien-he-bac", "lien-he-nam"] {
            let mail = format!("{}@example.com", Uuid::now_v7().simple());
            let sent = super::forms::send(app, key, super::forms::filled("Thuỳ Dương", &mail)).await;
            assert_eq!(sent.status_code(), StatusCode::OK, "{}", sent.text());
        }
        let form = comments::id(&ok(app, "GET", "/engage/forms", "north", None).await[0]);
        let sent = ok(app, "GET", &format!("/engage/forms/{form}/submissions"), "north", None).await;
        let one = format!("/engage/form-submissions/{}", comments::id(&sent[0]));
        ok(app, "PATCH", &one, "north", Some(json!({"status": "read"}))).await;

        // Một người ở hai danh sách của Bắc là một người; ở Nam là một người đăng ký khác; một người chưa xác nhận.
        let more = json!({"key": "bac-2", "name": "Khuyến mãi", "locale": "vi", "public": true, "consent_text": "Đồng ý."});
        site.done_by("north", &format!("{API}/lists"), more).await;
        site.join(ADA, &["bac", "bac-2"]).await;
        site.join(ADA, &["nam"]).await;
        site.join("lan@example.com", &["bac"]).await;
        assert_eq!(site.sign_up("cho@example.com", &["bac"]).await.status_code(), StatusCode::ACCEPTED);
        site.work().await;

        // Một bình luận chờ duyệt ở Bắc.
        comments::turn_on(app, "boss").await;
        let entry = comments::published(app, "north", "bai", Some(shops.north.as_uuid())).await;
        comments::ready(app, &app.default_tenant(), "lan", comments::LAN, "Thuỳ Dương").await;
        comments::write(app, "lan", &entry, "Bình luận của Thuỳ Dương").await;

        for (who, expected) in [("boss", [3, 1, 3]), ("north", [2, 1, 2]), ("south", [1, 0, 1])] {
            assert_eq!(figures(app, who, "").await, expected.map(Some), "{who}");
            assert_eq!(listed(app, who).await, expected.map(Some), "{who}: như danh sách");
        }
        let at = |org: OrgId| format!("?org_id={}", org.as_uuid());
        assert_eq!(figures(app, "boss", &at(shops.north)).await, [Some(2), Some(1), Some(2)]);
        assert_eq!(figures(app, "north", &at(shops.south)).await, [None; 3]);

        // Người gửi form, người đăng ký, người bình luận: không ô tìm nào ra, kể cả với người có mọi quyền.
        for query in ["q=thuy+duong", "q=ada", "q=lan", "q=example.com", "q=xin+chao", "q=binh+luan"] {
            assert_eq!(titles(app, "boss", query).await, Vec::<String>::new(), "{query}");
        }
        // Khách bắt xác nhận lại đăng nhập cho quyền đọc dữ liệu cá nhân thì số của nó không hiện.
        app.users().set("north", stale(2, &super::forms::ALL, shops.north, "engage.forms.read"));
        assert_eq!(figures(app, "north", "").await, [None; 3]);
        assert_eq!(titles(app, "north", "q=hoi").await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_khac_khong_tim_ra_va_khong_dem() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .tenant("a")
            .tenant("b")
            .user_in("a", "ada", 1, &super::forms::ALL)
            .user_in("b", "bob", 2, &super::forms::ALL)
            .build()
            .await
            .unwrap();
        ok(&app, "POST", "/engage/forms", "ada", Some(super::forms::contact("lien-he"))).await;
        let sent = app.post("/api/v1/engage/public/forms/lien-he/submissions").token("ada");
        let sent = sent.json(super::forms::filled("Ada", ADA)).send().await.unwrap();
        assert_eq!(sent.status_code(), StatusCode::OK, "{}", sent.text());
        assert_eq!(titles(&app, "ada", "q=lien").await, ["Liên hệ"]);
        assert_eq!(titles(&app, "bob", "q=lien").await, Vec::<String>::new());
        assert_eq!(figures(&app, "ada", "").await, [Some(1), None, None]);
        assert_eq!(figures(&app, "bob", "").await, [Some(0), None, None]);
    })
    .await
    .unwrap();
}

/// Câu đếm đi trên index dành cho nó; và index mới vẫn đưa câu lọc người đăng ký theo trạng thái thẳng tới từng người.
#[tokio::test]
async fn cau_dem_di_theo_index() {
    TestDatabase::run(async |test| {
        let shops = Shops::new(test).await;
        let app = &shops.site.app;
        let tenant = app.default_tenant().id().as_uuid();
        if app.database().backend() == DatabaseBackend::Postgres {
            fill(app, tenant).await;
        }
        let filtered = "/api/v1/engage/newsletter/subscribers?status=subscribed";
        for (who, uri, table, index) in [
            (
                "boss",
                "/api/v1/kernel/figures",
                "engage_form_submission",
                "engage_form_submission_unread_idx",
            ),
            ("boss", "/api/v1/kernel/figures", "engage_comment", "engage_comment_status_idx"),
            (
                "boss",
                "/api/v1/kernel/figures",
                "engage_newsletter_subscription",
                "engage_newsletter_subscription_receiving_idx",
            ),
            (
                "north",
                "/api/v1/kernel/figures",
                "engage_newsletter_subscription",
                "engage_newsletter_subscription_receiving_idx",
            ),
            (
                "boss",
                filtered,
                "engage_newsletter_subscriber",
                "engage_newsletter_subscription_receiving_idx (tenant_id=? AND subscriber_id=? AND status=?",
            ),
            (
                "north",
                filtered,
                "engage_newsletter_subscriber",
                "engage_newsletter_subscription_receiving_idx (tenant_id=? AND subscriber_id=? AND status=?",
            ),
        ] {
            let (answer, statements) = app.statements(app.get(uri).token(who).send()).await;
            assert_eq!(answer.unwrap().status_code(), StatusCode::OK);
            let from = format!("FROM \"{table}\"");
            let sql = statements.iter().find(|sql| sql.contains(&from));
            let sql = sql.unwrap_or_else(|| panic!("không thấy câu đọc {table}: {statements:#?}"));
            let plan = plan(app, sql, tenant).await;
            // PostgreSQL chỉ chọn đọc thẳng trong index đăng ký khi bảng đã `VACUUM` (autovacuum lo ở máy chủ, test không chạy lệnh đó được):
            // ở đây chỉ kiểm nó không quét cả bảng.
            let vacuumed = app.database().backend() == DatabaseBackend::Sqlite;
            let fine = if vacuumed || !index.contains("receiving_idx") {
                plan.contains(index)
            } else {
                !plan.contains("Seq Scan on engage_newsletter_subscription ")
            };
            assert!(fine, "{who}: {sql}\n{plan}");
        }
    })
    .await
    .unwrap();
}

/// PostgreSQL chọn kế hoạch theo thống kê, bảng gần trống thì quét cả bảng: thêm vài nghìn dòng, việc đang chờ chỉ là phần nhỏ, rồi `ANALYZE`.
async fn fill(app: &TestApp, tenant: Uuid) {
    // Khách này có một phần hai mươi số dòng, như khi nhiều khách chung một database.
    let of = format!(
        "gen_random_uuid(), CASE WHEN n % 20 = 0 THEN '{tenant}'::uuid ELSE gen_random_uuid() END, '{tenant}'"
    );
    let from = "now(), now() FROM generate_series(1, 8000) AS n";
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    for sql in [
        format!(
            "INSERT INTO engage_form_submission (id, tenant_id, org_id, form_id, form_version, status, answers, consents, locale, \
             content_hash, kept_until, expires_at, created_at, updated_at) SELECT {of}, gen_random_uuid(), 1, \
             CASE WHEN n % 100 = 0 THEN 'new' ELSE 'read' END, repeat('x', 300), '[]', 'vi', '', now(), now(), {from}"
        ),
        format!(
            "INSERT INTO engage_comment (id, tenant_id, org_id, entry_id, author_name, body, status, created_at, updated_at) \
             SELECT {of}, gen_random_uuid(), 'x', repeat('x', 300), CASE WHEN n % 100 = 0 THEN 'pending' ELSE 'published' END, {from}"
        ),
        format!(
            "INSERT INTO engage_newsletter_subscription (id, tenant_id, org_id, list_id, subscriber_id, status, consent_text, \
             created_at, updated_at) SELECT {of}, gen_random_uuid(), gen_random_uuid(), \
             CASE WHEN n % 100 = 0 THEN 'pending' ELSE 'subscribed' END, repeat('x', 300), {from}"
        ),
        "ANALYZE engage_form_submission".to_owned(),
        "ANALYZE engage_comment".to_owned(),
        "ANALYZE engage_newsletter_subscription".to_owned(),
    ] {
        write.sql(&sql).execute().await.unwrap();
    }
    write.commit().await.unwrap();
}

/// Kế hoạch của `sql`.
async fn plan(app: &TestApp, sql: &str, tenant: Uuid) -> String {
    let every = autoxide_testkit::all_tenants(app.database());
    if app.database().backend() == DatabaseBackend::Sqlite {
        let explain = format!("EXPLAIN QUERY PLAN {sql}");
        let rows = every.read().sql(&explain).all::<(i64, i64, i64, String)>().await.unwrap();
        return rows.into_iter().map(|row| row.3).collect::<Vec<_>>().join("\n");
    }
    // Tham số thành giá trị theo cột đứng trước nó: chuỗi không nêu kiểu thì hợp với cột chữ lẫn cột UUID.
    let (mut inlined, mut rest) = (String::new(), sql);
    while let Some(at) = rest.find('$') {
        inlined.push_str(&rest[..at]);
        let column = inlined.rsplit('"').nth(1).unwrap_or_default().to_owned();
        inlined.push_str(&match column.as_str() {
            _ if inlined.trim_end().ends_with("LIMIT") => "21".to_owned(),
            // Hằng số của câu đếm: `COUNT($1)`, hay `COALESCE(COUNT(…), $1)`.
            _ if !inlined.contains(" WHERE ") => "0".to_owned(),
            "status" if sql.contains("engage_form_submission") => "'new'".to_owned(),
            "status" if sql.contains("\"engage_comment\"") => "'pending'".to_owned(),
            "status" => "'subscribed'".to_owned(),
            _ => format!("'{tenant}'"),
        });
        rest = rest[at + 1..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    inlined.push_str(rest);
    let rows = every.read().sql(&format!("EXPLAIN {inlined}")).all::<(String,)>().await;
    let rows = rows.unwrap_or_else(|error| panic!("{sql}\n{inlined}\n{error}"));
    rows.into_iter().map(|(line,)| line).collect::<Vec<_>>().join("\n")
}

/// Ba bảng như lúc `m0007`, chỉ các cột bắt buộc.
#[derive(Record, Clone, Debug)]
#[record(table = "engage_form", scope = tenant)]
struct OldForm {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    key: String,
    name: String,
    status: String,
    default_locale: String,
    version: i32,
    fields: String,
    allowed_origins: String,
    notify_emails: String,
    success_message: String,
    retention_days: i32,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_list", scope = tenant)]
struct OldList {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    key: String,
    name: String,
    description: String,
    locale: String,
    public: bool,
    consent_text: String,
    consent_version: i32,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "engage_newsletter_campaign", scope = tenant)]
struct OldCampaign {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    list_id: Uuid,
    subject: String,
    body_text: String,
    status: String,
    run: i32,
    audience_ready: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[tokio::test]
async fn dong_co_san_duoc_dien_khoa_tim() {
    let released = [
        "m0001_base",
        "m0002_forms",
        "m0003_newsletter",
        "m0004_comments",
        "m0005_core_contracts",
        "m0006_relocation",
        "m0007_shared_keys",
    ];
    let seed = async |database: &Database| {
        let (now, org) = (Timestamp::now(), Uuid::from_u128(1));
        let tenant_id = TenantKey::new(TenantId::from_uuid(org));
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        let none = || "[]".to_owned();
        write
            .insert(OldForm {
                id: Uuid::now_v7(),
                tenant_id,
                org_id: org,
                key: "lien-he".to_owned(),
                name: "Hỏi Đáp".to_owned(),
                status: "open".to_owned(),
                default_locale: "vi".to_owned(),
                version: 1,
                fields: none(),
                allowed_origins: none(),
                notify_emails: none(),
                success_message: "{}".to_owned(),
                retention_days: 30,
                created_at: now,
                updated_at: now,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(OldList {
                id: Uuid::now_v7(),
                tenant_id,
                org_id: org,
                key: "tuan".to_owned(),
                name: "Tin Tuần".to_owned(),
                description: String::new(),
                locale: "vi".to_owned(),
                public: true,
                consent_text: "Đồng ý.".to_owned(),
                consent_version: 1,
                created_at: now,
                updated_at: now,
            })
            .exec()
            .await
            .unwrap();
        // Hơn một lượt của bước dữ liệu.
        for n in 0..510 {
            let campaign = OldCampaign {
                id: Uuid::now_v7(),
                tenant_id,
                org_id: org,
                list_id: org,
                subject: format!("Ưu đãi {n}"),
                body_text: String::new(),
                status: "draft".to_owned(),
                run: 0,
                audience_ready: false,
                created_at: now,
                updated_at: now,
            };
            write.insert(campaign).exec().await.unwrap();
        }
        write.commit().await.unwrap();
    };
    let check = async |database: &Database, (): &()| {
        let read = autoxide_testkit::all_tenants(database).read();
        let forms: Vec<FormRow> = read.find().all().await.unwrap();
        assert_eq!(forms[0].search_text, " hoi dap lien he ");
        // Bước dữ liệu và code hằng ngày phải cho cùng một khoá.
        assert_eq!(forms[0].search_text, search_text(&[&forms[0].name, &forms[0].key]));
        let lists: Vec<List> = read.find().all().await.unwrap();
        assert_eq!(lists[0].search_text, search_text(&[&lists[0].name, &lists[0].key]));
        let campaigns: Vec<Campaign> = read.find().all().await.unwrap();
        assert_eq!(campaigns.len(), 510);
        assert!(campaigns.iter().all(|row| row.search_text == search_text(&[&row.subject])));
    };
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}
