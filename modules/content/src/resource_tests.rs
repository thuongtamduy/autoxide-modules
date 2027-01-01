//! Các loại bản ghi `content` khai với core (`resource.rs`), qua REST thật của module `files`: ai xem được bản ghi thì thấy tên nó ở
//! `GET /files/{id}/usages` và file của nó ở `GET /files?attached_to=…`; người khác nhận câu trả lời y như bản ghi không có. Chạy
//! trên SQLite và PostgreSQL.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_files::api::{Attachments, RecordKey};
use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::banners_tests::{PNG, upload};
use crate::org_tests::{ALL, call, id, made, publish};
use crate::restrictions_public_tests::restrict;
use crate::support_tests::{deliver, stale};

const ADA: u128 = 0xada;
const CAT: u128 = 0xca7;
const READ: &str = "content.read";
const PEN_NAME: &str = "Bút danh";

struct Setup {
    app: TestApp,
    tenant: TenantContext,
    north: OrgId,
    south: OrgId,
}

/// Người giữ `content` ở nút `org`, kèm quyền quản lý mọi file của khách.
fn member(user: u128, org: OrgId, content: &[(&str, Scope)]) -> Principal {
    let files = ("files.manage".to_owned(), Grant::new(org, Scope::Tenant));
    let content = content.iter().map(|(name, scope)| ((*name).to_owned(), Grant::new(org, *scope)));
    Principal::with_grants(Uuid::from_u128(user), content.chain([files]))
}

/// Khách a: `ada` mọi quyền; `reader` chỉ đọc; `clerk` không quyền nào của `content`; `writer` viết, quản lý mà không đọc;
/// `elsewhere` đọc ở nhánh khác; `key_north`, `key_south`: API key của người đọc cả khách, gắn một đơn vị. Khách c: `cat` mọi quyền.
/// Ngoài `ada` và `cat`, ai cũng quản lý được mọi file, nên thứ giấu đi chỉ có thể là do bản ghi.
async fn setup(test: &TestDatabase) -> Setup {
    let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
    let mut full = ALL.to_vec();
    full.extend(["files.upload", "files.manage", "files.share", "files.share_permanent"]);
    let writes: Vec<&str> = ALL.into_iter().filter(|name| *name != READ).collect();
    let writes: Vec<&str> = writes.into_iter().chain(["files.manage"]).collect();
    let key = |unit| {
        member(ADA, north, &[(READ, Scope::Tenant)]).via_api_key(Uuid::now_v7()).with_fence(unit)
    };
    let app = TestApp::builder(test)
        .tenant("a")
        .tenant("c")
        .user_in("a", "ada", ADA, &full)
        .user_in("a", "reader", 2, &["files.manage", READ])
        .user_in("a", "clerk", 3, &["files.manage"])
        .user_in("a", "writer", 4, &writes)
        .principal_in("a", "elsewhere", member(5, south, &[(READ, Scope::Subtree)]))
        .principal_in("a", "key_north", key(north))
        .principal_in("a", "key_south", key(south))
        .user_in("c", "cat", CAT, &full)
        .module(autoxide_files::module())
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tenant = app.tenant("a").await.unwrap();
    let write = tenant.db().begin_write().await.unwrap();
    let _ = OrgTree::insert_root(&write, tenant.id()).await;
    for unit in [north, south] {
        OrgTree::insert(&write, tenant.id(), unit, root_of(tenant.id()), 8).await.unwrap();
    }
    write.commit().await.unwrap();
    Setup { app, tenant, north, south }
}

async fn png(app: &TestApp, who: &str) -> String {
    upload(app, who, "anh.png", "image/png", PNG).await
}

/// Một bản ghi có gắn file: khoá, tên phải hiện, và địa chỉ để xoá nó.
struct Held {
    key: String,
    title: String,
    uri: String,
}

impl Held {
    fn kind(&self) -> &str {
        self.key.split_once(':').unwrap().0
    }

    fn id(&self) -> &str {
        self.key.split_once(':').unwrap().1
    }
}

/// Mỗi loại một bản ghi ở nút `org`, cùng gắn `file`, tên có đuôi `mark`. Bài là bản nháp chưa đăng bao giờ.
async fn one_of_each(app: &TestApp, org: OrgId, file: &str, mark: &str) -> Vec<Held> {
    let org = org.as_uuid();
    let place = json!({"key": format!("home.{mark}"), "name": "Trang chủ", "org_id": org});
    made(app, "/placements", "ada", place).await;
    let banner = json!({"title": format!("Khuyến mãi {mark}"), "image_file_id": file});
    let uri = format!("/placements/home.{mark}/banners?org_id={org}");
    let banner = id(&made(app, &uri, "ada", banner).await);

    let mut author = json!({
        "name": format!("{PEN_NAME} {mark}"), "slug": format!("but-danh-{mark}"), "photo_file_id": file, "org_id": org,
    });
    // Một hồ sơ có tài khoản liên kết (mỗi tài khoản chỉ một hồ sơ), để test thấy tài khoản đó không lọt vào câu trả lời.
    if mark == "a" {
        author["user_id"] = json!(Uuid::from_u128(ADA));
    }
    let author = id(&made(app, "/authors", "ada", author).await);

    let image = json!({"type": "image", "attrs": {"fileId": file, "alt": "Ảnh"}});
    let entry = json!({
        "kind": "post", "locale": "vi", "title": format!("Bài nháp {mark}"), "org_id": org,
        "body": {"type": "doc", "content": [image]},
    });
    let entry = id(&made(app, "/entries", "ada", entry).await);
    let seo = Some(json!({"og_file_id": file}));
    let (status, answer) = call(app, "PUT", &format!("/entries/{entry}/seo"), "ada", seo).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let term = json!({"kind": "category", "org_id": org, "translations": [
        {"locale": "en", "name": format!("News {mark}"), "slug": format!("news-{mark}")},
        {"locale": "vi", "name": format!("Tin tức {mark}"), "slug": format!("tin-tuc-{mark}")},
    ]});
    let term = id(&made(app, "/terms", "ada", term).await);
    let seo = Some(json!({"og_file_id": file}));
    let (status, answer) = call(app, "PUT", &format!("/terms/{term}/seo/vi"), "ada", seo).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let held = |kind: &str, id: &str, title: &str, uri: &str| Held {
        key: format!("{kind}:{id}"),
        title: format!("{title} {mark}"),
        uri: format!("{uri}/{id}"),
    };
    vec![
        held("content.banner", &banner, "Khuyến mãi", "/banners"),
        held("content.author", &author, PEN_NAME, "/authors"),
        held("content.entry_body", &entry, "Bài nháp", "/entries"),
        held("content.entry_seo", &entry, "Bài nháp", "/entries"),
        held("content.term_seo", &term, "Tin tức", "/terms"),
    ]
}

async fn get(app: &TestApp, who: &str, path: &str) -> (StatusCode, String) {
    let request = app.get(path).token(who).header("accept-language", "vi");
    let answer = request.send().await.unwrap();
    (answer.status_code(), answer.text())
}

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// Câu trả lời nguyên chữ của danh sách file lọc theo `record`.
async fn listed(app: &TestApp, who: &str, record: &str) -> (StatusCode, String) {
    get(app, who, &format!("/api/v1/files?count=true&attached_to={record}")).await
}

fn file_ids((status, body): &(StatusCode, String)) -> Vec<String> {
    assert_eq!(*status, StatusCode::OK, "{body}");
    parsed(body)["data"].as_array().unwrap().iter().map(id).collect()
}

async fn usages(app: &TestApp, who: &str, file: &str, language: &str) -> Vec<Value> {
    let path = format!("/api/v1/files/{file}/usages");
    let answer = app.get(&path).token(who).header("accept-language", language);
    let answer = answer.send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{who}: {}", answer.text());
    answer.json()["data"].as_array().unwrap().clone()
}

/// (khoá, tên) của những bản ghi mà `usages` nêu tên.
fn told(usages: &[Value]) -> BTreeSet<(String, String)> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let named = usages.iter().filter(|usage| !usage["record"].is_null());
    named.map(|usage| (text(&usage["record"]), text(&usage["title"]))).collect()
}

/// Mã lỗi của trang hoạt động. Chương trình thử không có module `audit`, nên người xem được bản ghi nhận
/// `kernel.record_history_unavailable`, người không xem được nhận `kernel.record_not_found`.
async fn activity(app: &TestApp, who: &str, record: &Held) -> String {
    let (kind, id) = (record.kind(), record.id());
    let (status, body) =
        get(app, who, &format!("/api/v1/kernel/records/{kind}/{id}/activity")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    parsed(&body)["code"].as_str().unwrap().to_owned()
}

/// Bài và chuyên mục của [`one_of_each`] dưới khoá mà event của chúng ghi vào: hai loại chỉ có trang hoạt động, không gắn file.
fn with_activity(records: &[Held]) -> Vec<Held> {
    let held = |kind: &str, of: &Held| Held {
        key: format!("{kind}:{}", of.id()),
        title: of.title.clone(),
        uri: of.uri.clone(),
    };
    vec![held("content.entry", &records[2]), held("content.term", &records[4])]
}

/// Khoá cùng loại mà không có bản ghi nào.
fn missing(record: &Held) -> String {
    format!("{}:{}", record.kind(), Uuid::now_v7())
}

/// Hỏi thẳng sổ đối tượng, không qua lớp "phải có `content.read` trên cả khách" của core: ID → tên.
async fn names(
    setup: &Setup,
    caller: &Principal,
    kind: &str,
    ids: &[&str],
) -> BTreeMap<String, String> {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    let (resources, tenant) = (setup.app.modules().resources(), &setup.tenant);
    let caller = caller.clone().in_tenant(tenant.id());
    let found = resources.resolve(tenant, kind, &caller, &ids, Language::Vi).await.unwrap();
    found.into_iter().map(|(id, record)| (id, record.title)).collect()
}

fn one(record: &Held) -> BTreeMap<String, String> {
    [(record.id().to_owned(), record.title.clone())].into()
}

#[tokio::test]
async fn nguoi_doc_thay_ten_ban_ghi_va_file_cua_no() {
    TestDatabase::run(async |test| {
        let Setup { app, north, .. } = setup(test).await;
        let file = png(&app, "ada").await;
        let records = one_of_each(&app, north, &file, "a").await;
        let all: BTreeSet<(String, String)> =
            records.iter().map(|one| (one.key.clone(), one.title.clone())).collect();
        for who in ["ada", "reader"] {
            let found = usages(&app, who, &file, "vi").await;
            assert_eq!(told(&found), all, "{who}");
            let account = Uuid::from_u128(ADA).to_string();
            assert!(!json!(found).to_string().contains(&account), "{found:?}");
            // Module không biết đường dẫn trang quản trị nào.
            assert!(found.iter().all(|usage| usage["url"].is_null()), "{found:?}");
            for record in &records {
                let answer = listed(&app, who, &record.key).await;
                assert_eq!(file_ids(&answer), std::slice::from_ref(&file), "{who} {}", record.key);
                let code = activity(&app, who, record).await;
                assert_eq!(code, "kernel.record_history_unavailable", "{who} {}", record.key);
            }
        }
        // Chuyên mục có tên theo ngôn ngữ của người đọc; bài, banner, tác giả thì chỉ có một tên.
        let english = told(&usages(&app, "reader", &file, "en").await);
        let term = records.last().unwrap();
        assert!(english.contains(&(term.key.clone(), "News a".to_owned())), "{english:?}");
        assert_eq!(english.intersection(&all).count(), all.len() - 1);
    })
    .await
    .unwrap();
}

/// Bài đang đăng mà bản nháp đã đổi tiêu đề, rồi bị ẩn vì lý do pháp lý: tên luôn là tiêu đề trong `GET /entries`. Chuyên mục thiếu ngôn
/// ngữ của người đọc thì lấy ngôn ngữ mặc định của khách, không có nữa thì ngôn ngữ đầu tiên nó có.
#[tokio::test]
async fn ten_dung_nhu_danh_sach_quan_tri() {
    TestDatabase::run(async |test| {
        let Setup { app, north, .. } = setup(test).await;
        let file = png(&app, "ada").await;
        let shared = app.put(&format!("/api/v1/files/{file}/public")).token("ada").send().await;
        assert!(shared.unwrap().status_code().is_success());
        let records = one_of_each(&app, north, &file, "a").await;
        let (entry, term) = (records[2].id(), records[4].id());
        publish(&app, "ada", entry).await;
        let renamed = Some(json!({"title": "Tiêu đề mới"}));
        let (status, answer) =
            call(&app, "PATCH", &format!("/entries/{entry}"), "ada", renamed).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        for hidden in [false, true] {
            if hidden {
                restrict(&app, "ada", entry).await;
                deliver(&app).await;
            }
            let (_, list) = call(&app, "GET", "/entries", "reader", None).await;
            let row = &list["data"][0];
            assert_eq!(
                (&row["title"], &row["restricted"]),
                (&json!("Tiêu đề mới"), &json!(hidden))
            );
            let found = told(&usages(&app, "reader", &file, "vi").await);
            for record in &records[2..4] {
                let expected = (record.key.clone(), "Tiêu đề mới".to_owned());
                assert!(found.contains(&expected), "{hidden}: {found:?}");
            }
        }

        for (texts, drop, name) in [
            (json!([]), "en", "Tin tức a"),
            (json!([{"locale": "en", "name": "News", "slug": "news"}]), "vi", "News"),
        ] {
            let change = Some(json!({"translations": texts, "remove_locales": [drop]}));
            let uri = format!("/terms/{term}");
            let (status, answer) = call(&app, "PATCH", &uri, "ada", change).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            // Gỡ ngôn ngữ thì SEO của nó đi theo: đặt lại để chuyên mục còn giữ ảnh.
            let kept = if drop == "en" { "vi" } else { "en" };
            let seo = Some(json!({"og_file_id": file}));
            let (status, answer) =
                call(&app, "PUT", &format!("{uri}/seo/{kept}"), "ada", seo).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let other = if kept == "vi" { "en" } else { "vi" };
            let found = told(&usages(&app, "reader", &file, other).await);
            assert!(found.contains(&(records[4].key.clone(), name.to_owned())), "{found:?}");
        }
    })
    .await
    .unwrap();
}

/// Không xem được bản ghi: `attached_to` trả từng chữ như bản ghi không có và như ID sai dạng; `usages` chỉ nói có một bản ghi.
#[tokio::test]
async fn nguoi_khong_xem_duoc_khong_biet_gi() {
    TestDatabase::run(async |test| {
        let Setup { app, north, .. } = setup(test).await;
        let file = png(&app, "ada").await;
        let records = one_of_each(&app, north, &file, "a").await;
        for who in ["clerk", "writer", "elsewhere", "key_north", "key_south"] {
            for record in &records {
                let hidden = listed(&app, who, &record.key).await;
                assert!(file_ids(&hidden).is_empty(), "{who} {}", record.key);
                let malformed = format!("{}:not-an-id", record.kind());
                for other in [missing(record), malformed] {
                    assert_eq!(hidden, listed(&app, who, &other).await, "{who} {other}");
                }
                let code = activity(&app, who, record).await;
                assert_eq!(code, "kernel.record_not_found", "{who} {}", record.key);
            }
            let found = usages(&app, who, &file, "vi").await;
            assert_eq!(found.len(), records.len(), "{who}: vẫn đếm đủ");
            let text = json!(found).to_string();
            for record in &records {
                assert!(!text.contains(&record.title) && !text.contains(record.id()), "{text}");
            }
        }
        // Người đọc được: ID sai dạng cũng chỉ là không có.
        for record in &records {
            let malformed = format!("{}:not-an-id", record.kind());
            let none = listed(&app, "reader", &missing(record)).await;
            assert_eq!(listed(&app, "reader", &malformed).await, none);
            assert!(file_ids(&none).is_empty());
        }
    })
    .await
    .unwrap();
}

/// Khách khác gắn file của mình vào đúng khoá đó, và bản ghi đã xoá mà còn sót liên kết: không nêu tên, không kể file.
#[tokio::test]
async fn khach_khac_va_ban_ghi_da_xoa() {
    TestDatabase::run(async |test| {
        let Setup { app, tenant, north, .. } = setup(test).await;
        let file = png(&app, "ada").await;
        let theirs = png(&app, "cat").await;
        let records = one_of_each(&app, north, &file, "a").await;
        let other = app.tenant("c").await.unwrap();
        let attachments = app.api::<dyn Attachments>().unwrap();
        let attach = async |tenant: &TenantContext, user: u128, file: &str| {
            let who = Principal::new(Uuid::from_u128(user), ["files.upload".to_owned()]);
            let who = who.in_tenant(tenant.id());
            for record in &records {
                let key = RecordKey::parse(&record.key).unwrap();
                attachments.attach(tenant, &who, &key, file.parse().unwrap()).await.unwrap();
            }
        };
        attach(&other, CAT, &theirs).await;
        assert!(told(&usages(&app, "cat", &theirs, "vi").await).is_empty());
        for record in &records {
            let seen = listed(&app, "cat", &record.key).await;
            assert!(file_ids(&seen).is_empty());
            assert_eq!(seen, listed(&app, "cat", &missing(record)).await);
        }

        // Bài có hai khoá nên chỉ xoá một lần.
        for uri in records.iter().map(|record| &record.uri).collect::<BTreeSet<_>>() {
            let (status, answer) = call(&app, "DELETE", uri, "ada", None).await;
            assert!(status.is_success(), "{uri}: {status} {answer}");
        }
        deliver(&app).await;
        attach(&tenant, ADA, &file).await;
        let found = usages(&app, "ada", &file, "vi").await;
        assert_eq!((found.len(), told(&found).len()), (records.len(), 0), "{found:?}");
        for record in &records {
            let gone = listed(&app, "ada", &record.key).await;
            assert!(file_ids(&gone).is_empty());
            assert_eq!(gone, listed(&app, "ada", &missing(record)).await);
        }
    })
    .await
    .unwrap();
}

/// Bộ lọc của chính module (core chưa hỏi tới khi quyền chỉ ở một nhánh, nhưng cũng không hứa mãi như vậy): theo nút, theo đơn vị của API
/// key, theo phiên phải xác nhận lại. Cả lô một câu, đọc bản vừa commit.
#[tokio::test]
async fn loc_theo_don_vi_va_mot_cau_cho_ca_lo() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let (app, north, south) = (&setup.app, setup.north, setup.south);
        let file = png(app, "ada").await;
        let a = one_of_each(app, north, &file, "a").await;
        let b = one_of_each(app, south, &file, "b").await;
        let (pages_a, pages_b) = (with_activity(&a), with_activity(&b));
        let of_north = member(6, north, &[(READ, Scope::Subtree)]);
        let of_south = member(7, south, &[(READ, Scope::Subtree)]);
        let boss = member(8, north, &[(READ, Scope::Tenant)]);
        let key = boss.clone().via_api_key(Uuid::now_v7()).with_fence(north);
        let some_records =
            boss.clone().via_api_key(Uuid::now_v7()).with_record_fence([READ.to_owned()]);
        let writer = member(9, north, &[("content.write", Scope::Tenant)]);
        for (a, b) in a.iter().chain(&pages_a).zip(b.iter().chain(&pages_b)) {
            let kind = a.kind();
            let (gone, upper) = (Uuid::now_v7().to_string(), a.id().to_uppercase());
            let asked = [a.id(), b.id(), &gone, "not-an-id", "", &upper, a.id()];
            let both: BTreeMap<String, String> = one(a).into_iter().chain(one(b)).collect();
            assert_eq!(names(&setup, &boss, kind, &asked).await, both, "{kind}");
            for (caller, seen) in [(&of_north, a), (&of_south, b), (&key, a)] {
                assert_eq!(names(&setup, caller, kind, &asked).await, one(seen), "{kind}");
            }
            for caller in [&writer, &some_records, &stale(boss.clone(), READ)] {
                assert!(names(&setup, caller, kind, &asked).await.is_empty(), "{kind}");
            }
            let (_, single) = app.statements(names(&setup, &boss, kind, &asked[..1])).await;
            let (_, batch) = app.statements(names(&setup, &boss, kind, &asked)).await;
            assert_eq!((single.len(), batch.len()), (1, 1), "{kind}: {batch:#?}");
        }

        test.freeze_reads(app.database()).await.unwrap();
        for uri in a.iter().map(|record| &record.uri).collect::<BTreeSet<_>>() {
            assert!(call(app, "DELETE", uri, "ada", None).await.0.is_success());
        }
        for record in a.iter().chain(&pages_a) {
            let left = names(&setup, &boss, record.kind(), &[record.id()]).await;
            assert!(left.is_empty(), "{left:?}");
        }
    })
    .await
    .unwrap();
}

/// Trang hoạt động của bài và chuyên mục: ai xem được chúng trên cả khách thì mở được, qua REST và MCP (app này không có `audit` nên câu trả lời là
/// "không có nhật ký"); người khác nhận từng chữ như bản ghi không có, như ID sai dạng, như loại không có.
#[tokio::test]
async fn trang_hoat_dong_cua_bai_va_chuyen_muc() {
    TestDatabase::run(async |test| {
        let Setup { app, north, .. } = setup(test).await;
        let file = png(&app, "ada").await;
        let pages = with_activity(&one_of_each(&app, north, &file, "a").await);
        // Câu trả lời, đã thay ID và loại mà chính người hỏi gõ vào.
        let answer = async |who: &str, kind: &str, id: &str| {
            let (status, body) =
                get(&app, who, &format!("/api/v1/kernel/records/{kind}/{id}/activity")).await;
            let mut body = parsed(&body);
            // Mã của từng request, không phải của bản ghi.
            body.as_object_mut().unwrap().remove("request_id");
            (status, body.to_string().replace(id, "<id>").replace(kind, "<kind>"))
        };
        for page in &pages {
            let (kind, id) = (page.kind(), page.id());
            for who in ["ada", "reader"] {
                let code = activity(&app, who, page).await;
                assert_eq!(code, "kernel.record_history_unavailable", "{who} {}", page.key);
            }
            let gone = Uuid::now_v7().to_string();
            let none = answer("reader", kind, &gone).await;
            assert!(none.1.contains("kernel.record_not_found"), "{none:?}");
            assert_eq!(answer("reader", kind, "not-an-id").await, none);
            for who in ["clerk", "writer", "elsewhere", "key_north", "key_south"] {
                assert_eq!(answer(who, kind, id).await, none, "{who} {}", page.key);
                assert_eq!(answer(who, "content.restriction", id).await, none, "{who}");
            }
            assert_eq!(answer("cat", kind, id).await, none, "khách khác");

            for (who, code) in [
                ("reader", "kernel.record_history_unavailable"),
                ("elsewhere", "kernel.record_not_found"),
            ] {
                let client = app.mcp(who).await.unwrap();
                let ask = tool("kernel.get_record_activity", json!({"kind": kind, "id": id}));
                let answer = client.call_tool(ask).await.unwrap().structured_content.unwrap();
                assert_eq!(answer["code"], code, "{who} {answer}");
            }
        }
    })
    .await
    .unwrap();
}
