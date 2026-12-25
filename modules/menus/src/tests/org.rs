//! Nhiều website theo nút tổ chức (M9): menu thuộc một nút; người có quyền ở nhánh A không đọc / sửa / xoá / đếm thấy
//! menu của nhánh B (REST, MCP, `branch_leak_check`); mục chỉ trỏ tới bài / chuyên mục website của menu thấy được;
//! endpoint công khai `site=<khoá>` dùng menu của nút website, không có thì của nút trên gần nhất, bỏ mục trỏ sang nhánh
//! khác; bộ nhớ đệm không trả nhầm menu giữa hai website. Chạy trên SQLite và PostgreSQL.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestAppBuilder, TestDatabase, branch_leak_check, tool};
use serde_json::{Value, json};
use uuid::Uuid;

use self::kit::{Duration, StepUp};

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    pub(super) use autoxide_kernel::time::Duration;
    pub(super) use autoxide_kernel::unstable::access::StepUp;
}

const MARKER: &str = "menu-nhanh-a";

const ALL: [&str; 8] = [
    "menus.read",
    "menus.write",
    "menus.delete",
    "content.read",
    "content.write",
    "content.publish",
    "content.manage",
    "content.delete",
];

pub(super) struct Tree {
    root: OrgId,
    pub(super) a: OrgId,
    pub(super) b: OrgId,
    a1: OrgId,
}

/// `north`: mọi quyền ở nhánh A; `south`: ở nhánh B; `boss`: cả khách, kèm sửa cài đặt theo khách. `cache`: giây giữ
/// menu công khai trong tiến trình.
async fn app(test: &TestDatabase, cache: &str) -> (TestApp, Tree) {
    app_with(test, cache, |builder, _, _| builder).await
}

/// Như [`app`], `more` thêm phần của riêng test vào app trước khi dựng (hai nút trao vào: `a`, `b`).
pub(super) async fn app_with(
    test: &TestDatabase,
    cache: &str,
    more: impl FnOnce(TestAppBuilder<'_>, OrgId, OrgId) -> TestAppBuilder<'_>,
) -> (TestApp, Tree) {
    let org = || OrgId::from_uuid(Uuid::now_v7());
    let (a, b, a1) = (org(), org(), org());
    let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
    let mut boss = ALL.to_vec();
    boss.push("kernel.settings.manage");
    let app = TestApp::builder(test)
        .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", cache)
        .member("north", 1, a, &grants)
        .member("south", 2, b, &grants)
        .user("boss", 3, &boss)
        .member("reader", 4, a, &[("menus.read", Scope::Subtree)])
        .module(content::module())
        .module(crate::module());
    let app = more(app, a, b).build().await.unwrap();
    let tenant = app.default_tenant().id();
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, tenant).await.unwrap();
    OrgTree::insert(&write, tenant, a, root, 8).await.unwrap();
    OrgTree::insert(&write, tenant, b, root, 8).await.unwrap();
    OrgTree::insert(&write, tenant, a1, a, 8).await.unwrap();
    write.commit().await.unwrap();
    (app, Tree { root, a, b, a1 })
}

async fn call(
    app: &TestApp,
    method: &str,
    uri: &str,
    who: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, uri).token(who).header("if-match", "*");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

async fn made(app: &TestApp, uri: &str, who: &str, body: Value) -> Value {
    let (status, answer) = call(app, "POST", uri, who, Some(body)).await;
    assert!(status == StatusCode::CREATED || status == StatusCode::OK, "{uri}: {status} {answer}");
    answer["data"].clone()
}

pub(super) fn id(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

/// Menu `header` tiếng Việt của `who` ở nút `org` (`None`: nút mặc định), trả cả `data`.
pub(super) async fn menu(app: &TestApp, who: &str, org: Option<OrgId>, name: &str) -> Value {
    let mut body = json!({"name": name, "location": "header", "locale": "vi"});
    if let Some(org) = org {
        body["org_id"] = json!(org.as_uuid());
    }
    made(app, "/api/v1/menus", who, body).await
}

pub(super) async fn add(app: &TestApp, menu: &str, who: &str, body: Value) -> (StatusCode, Value) {
    call(app, "POST", &format!("/api/v1/menus/{menu}/items"), who, Some(body)).await
}

/// Bài đã đăng của `who` ở nút `org`, trả id.
async fn post(app: &TestApp, who: &str, org: OrgId, slug: &str) -> String {
    let body = json!({"kind": "post", "locale": "vi", "title": slug, "slug": slug, "org_id": org.as_uuid()});
    let entry = id(&made(app, "/api/v1/content/entries", who, body).await);
    made(app, &format!("/api/v1/content/entries/{entry}/publish"), who, json!({})).await;
    entry
}

async fn sites(app: &TestApp, tree: &Tree) {
    let sites = json!({
        "a": {"org_id": tree.a.as_uuid()},
        "a1": {"org_id": tree.a1.as_uuid()},
        "b": {"org_id": tree.b.as_uuid()},
    });
    let answer = app
        .put("/api/v1/kernel/settings/content.sites")
        .token("boss")
        .json(json!({"value": sites.to_string()}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
}

/// Nhãn các mục cấp đầu của menu công khai `header` (tiếng Việt) theo `query`.
async fn public_labels(app: &TestApp, query: &str) -> (String, Vec<String>) {
    let answer =
        app.get(&format!("/api/v1/menus/public/header?locale=vi{query}")).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{query}: {}", answer.json());
    let body = answer.json();
    let labels = body["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap().to_owned())
        .collect();
    (body["data"]["location"].as_str().unwrap().to_owned(), labels)
}

#[tokio::test]
async fn nhanh_anh_em_khong_thay_menu_cua_nhau() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "0").await;
        let of_a = menu(&app, "north", None, &format!("Menu {MARKER}")).await;
        assert_eq!(of_a["org_id"], json!(tree.a.as_uuid()), "nút mặc định: nút duy nhất của người tạo");
        let of_a = id(&of_a);
        let (status, added) = add(&app, &of_a, "north", json!({"label": MARKER, "url": "/a"})).await;
        assert_eq!(status, StatusCode::CREATED);
        // Id mục THẬT: nếu bỏ kiểm phạm vi, sửa / xoá sẽ thành công chứ không phải "không có mục".
        let item = id(&added["data"]);

        let (status, page) = call(&app, "GET", "/api/v1/menus?count=true", "south", None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!((page["data"].clone(), page["pagination"]["total"].clone()), (json!([]), json!(0)), "{page}");
        for (method, uri, body) in [
            ("GET", format!("/api/v1/menus/{of_a}"), None),
            ("PATCH", format!("/api/v1/menus/{of_a}"), Some(json!({"name": "x"}))),
            ("DELETE", format!("/api/v1/menus/{of_a}"), None),
            ("POST", format!("/api/v1/menus/{of_a}/items"), Some(json!({"label": "x", "url": "/x"}))),
            ("PUT", format!("/api/v1/menus/{of_a}/layout"), Some(json!({"items": []}))),
            ("PATCH", format!("/api/v1/menus/{of_a}/items/{item}"), Some(json!({"label": "x"}))),
            ("DELETE", format!("/api/v1/menus/{of_a}/items/{item}"), None),
        ] {
            let (status, problem) = call(&app, method, &uri, "south", body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {problem}");
            assert_eq!(problem["code"], "menus.menu_not_found", "{method} {uri}");
        }
        let body = json!({"name": "Lạc", "location": "footer", "locale": "vi", "org_id": tree.a.as_uuid()});
        let (status, problem) = call(&app, "POST", "/api/v1/menus", "south", Some(body)).await;
        assert_eq!((status, problem["code"].as_str()), (StatusCode::FORBIDDEN, Some("org_out_of_scope")));
        // MCP: cùng service.
        let client = app.mcp("south").await.unwrap();
        for (name, args) in [
            ("menus.get_menu", json!({"id": of_a})),
            ("menus.delete_menu", json!({"id": of_a, "version": "*"})),
            ("menus.replace_menu_items", json!({"id": of_a, "version": "*", "items": []})),
            ("menus.add_menu_item", json!({"id": of_a, "version": "*", "label": "x", "url": "/x"})),
            (
                "menus.update_menu_item",
                json!({"id": of_a, "item_id": item, "version": "*", "label": "x"}),
            ),
            ("menus.delete_menu_item", json!({"id": of_a, "item_id": item, "version": "*"})),
        ] {
            let answer = client.call_tool(tool(name, args)).await.unwrap();
            assert_eq!(answer.is_error, Some(true), "{name}: {answer:?}");
            let problem = answer.structured_content.unwrap_or(Value::Null);
            assert_eq!(problem["code"], "menus.menu_not_found", "{name}: {problem}");
        }
        // Menu và mục của A còn nguyên.
        let (_, kept) = call(&app, "GET", &format!("/api/v1/menus/{of_a}"), "north", None).await;
        assert_eq!(kept["data"]["items"][0]["label"], MARKER, "{kept}");
        assert_eq!(kept["data"]["items"].as_array().unwrap().len(), 1, "{kept}");
        // Hai website cùng vị trí và ngôn ngữ, mỗi nút một menu.
        menu(&app, "south", None, "Menu B").await;
        let (_, page) = call(&app, "GET", "/api/v1/menus", "boss", None).await;
        assert_eq!(page["data"].as_array().unwrap().len(), 2, "{page}");
        let leaks = branch_leak_check(&app, "south", MARKER, &[("id", of_a.clone())]).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Mục chỉ trỏ tới bài / chuyên mục website của menu thấy được (nút của menu, nút trên, gốc).
#[tokio::test]
async fn muc_chi_tro_toi_thu_website_thay_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "0").await;
        let of_a = id(&menu(&app, "north", Some(tree.a), "A").await);
        let shared = post(&app, "boss", tree.root, "chung").await;
        let of_b = post(&app, "south", tree.b, "bai-b").await;
        let (status, _) = add(&app, &of_a, "boss", json!({"label": "", "entry_id": shared})).await;
        assert_eq!(status, StatusCode::CREATED, "bài ở gốc");
        let (status, problem) = add(&app, &of_a, "boss", json!({"label": "x", "entry_id": of_b})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "bài của B: {problem}");
        let tag = json!({"kind": "tag", "translations": [{"locale": "vi", "name": "B", "slug": "the-b"}]});
        let tag_b = id(&made(&app, "/api/v1/content/terms", "south", tag).await);
        let (status, problem) = add(&app, &of_a, "boss", json!({"label": "x", "term_id": tag_b})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "thẻ của B: {problem}");
    })
    .await
    .unwrap();
}

/// Endpoint công khai theo website: menu của nút mình, không có thì của nút trên gần nhất; không `site`: của gốc; mục
/// trỏ sang nhánh khác bị bỏ; bộ nhớ đệm khoá theo website.
#[tokio::test]
async fn menu_cong_khai_roi_ve_nut_tren_gan_nhat() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "60").await;
        sites(&app, &tree).await;
        let shared = id(&menu(&app, "boss", Some(tree.root), "Chung").await);
        let of_a = id(&menu(&app, "north", None, "A").await);
        add(&app, &shared, "boss", json!({"label": "Mục chung", "url": "/chung"})).await;
        add(&app, &of_a, "north", json!({"label": "Mục A", "url": "/a"})).await;
        // Menu gốc không trỏ được tới bài của B (website khác thấy menu gốc mà không thấy bài đó).
        let of_b = post(&app, "south", tree.b, "bai-b").await;
        let (status, _) =
            add(&app, &shared, "boss", json!({"label": "Bài B", "entry_id": of_b})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // Menu của B trỏ được bài của B; website A1 không bao giờ dùng menu của B.
        let menu_b = id(&menu(&app, "south", None, "B").await);
        add(&app, &menu_b, "south", json!({"label": "Bài B", "entry_id": of_b})).await;

        assert_eq!(public_labels(&app, "").await.1, ["Mục chung"]);
        // Gọi lần hai (từ bộ nhớ đệm) vẫn đúng từng website.
        for _ in 0..2 {
            assert_eq!(public_labels(&app, "&site=a").await.1, ["Mục A"]);
            assert_eq!(
                public_labels(&app, "&site=a1").await.1,
                ["Mục A"],
                "A1 không có: menu của A"
            );
            assert_eq!(
                public_labels(&app, "&site=b").await.1,
                ["Bài B"],
                "menu của B, không phải của gốc"
            );
        }
        let answer =
            app.get("/api/v1/menus/public/header?locale=vi&site=khong-co").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(answer.json()["code"], "menus.site_not_found");
        // Thêm menu riêng cho A1: dùng ngay (ghi menu xoá bộ nhớ đệm của khách).
        let of_a1 = id(&menu(&app, "north", Some(tree.a1), "A1").await);
        add(&app, &of_a1, "boss", json!({"label": "Mục A1", "url": "/a1"})).await;
        assert_eq!(public_labels(&app, "&site=a1").await.1, ["Mục A1"], "ghi menu xoá bộ nhớ đệm");
    })
    .await
    .unwrap();
}

/// Migration m0005 lùi rồi nâng trên dữ liệu có sẵn: menu cũ về nút gốc, không mất menu / mục nào, website một-site (không
/// `site`) vẫn đọc được menu như trước.
#[tokio::test]
async fn migration_gan_nut_goc_cho_menu_cu() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "0").await;
        let of_a = id(&menu(&app, "north", None, "A").await);
        add(&app, &of_a, "north", json!({"label": "Mục", "url": "/a"})).await;
        migrations::redo_from_m0005(&app).await;
        let (status, found) =
            call(&app, "GET", &format!("/api/v1/menus/{of_a}"), "boss", None).await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["data"]["org_id"], json!(tree.root.as_uuid()));
        assert_eq!(found["data"]["items"].as_array().unwrap().len(), 1);
        assert_eq!(public_labels(&app, "").await.1, ["Mục"]);
    })
    .await
    .unwrap();
}

/// Đọc được mà không ghi được: 403 (không giả vờ không có), cả ở lệnh kiểm sớm (thêm mục) lẫn lệnh kiểm trong transaction.
#[tokio::test]
async fn doc_duoc_khong_ghi_duoc_la_403() {
    TestDatabase::run(async |test| {
        let (app, _tree) = app(test, "0").await;
        let of_a = id(&menu(&app, "north", None, "A").await);
        let (status, _) = call(&app, "GET", &format!("/api/v1/menus/{of_a}"), "reader", None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = add(&app, &of_a, "reader", json!({"label": "x", "url": "/x"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = call(
            &app,
            "PATCH",
            &format!("/api/v1/menus/{of_a}"),
            "reader",
            Some(json!({"name": "x"})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    })
    .await
    .unwrap();
}

/// Nút đang khoá thì báo đúng `org_frozen`, kể cả khi quyền đọc đòi xác nhận lại đăng nhập: không hỏi quyền đọc khi lỗi không phải lỗi
/// phạm vi.
#[tokio::test]
async fn nut_khoa_bao_org_frozen_ca_khi_quyen_doc_doi_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "0").await;
        let of_a = id(&menu(&app, "north", None, "A").await);
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let tenant = app.default_tenant().id();
        OrgTree::set_writable(&write, tenant, tree.a, false).await.unwrap();
        write.commit().await.unwrap();
        let grants = ALL.map(|name| (name.to_owned(), Grant::new(tree.a, Scope::Subtree)));
        let stale = StepUp::new(None, Duration::from_mins(15));
        let north = Principal::with_grants(Uuid::from_u128(1), grants)
            .with_step_up(stale.with_marked(["menus.read".to_owned()]));
        app.users().set("north", north);
        let uri = format!("/api/v1/menus/{of_a}");
        let (status, answer) = call(&app, "GET", &uri, "north", None).await;
        assert_eq!(
            (status, &answer["code"]),
            (StatusCode::UNAUTHORIZED, &json!("step_up_required"))
        );
        let rename = Some(json!({"name": "x"}));
        let (status, answer) = call(&app, "PATCH", &uri, "north", rename).await;
        assert_eq!((status, &answer["code"]), (StatusCode::FORBIDDEN, &json!("org_frozen")));
    })
    .await
    .unwrap();
}

/// `site` sai dạng / rỗng: 400; đổi `content.sites` có hiệu lực ngay dù menu công khai đang trong bộ nhớ đệm; mục cũ của
/// menu gốc trỏ sang nhánh khác bị bỏ khi website không thấy nó.
#[tokio::test]
async fn website_doi_cai_dat_va_muc_cu() {
    use autoxide_kernel::db::{Queries as _, TenantKey};
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "60").await;
        sites(&app, &tree).await;
        let shared = id(&menu(&app, "boss", Some(tree.root), "Chung").await);
        add(&app, &shared, "boss", json!({"label": "Mục chung", "url": "/chung"})).await;
        let of_a = id(&menu(&app, "north", None, "A").await);
        add(&app, &of_a, "north", json!({"label": "Mục A", "url": "/a"})).await;
        for bad in ["&site=", "&site=%20", "&site=Sai", &format!("&site={}", "a".repeat(41))] {
            let answer = app.get(&format!("/api/v1/menus/public/header?locale=vi{bad}")).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::BAD_REQUEST, "{bad}");
            assert_eq!(answer.json()["code"], "menus.site_invalid", "{bad}");
        }
        assert_eq!(public_labels(&app, "&site=a").await.1, ["Mục A"]);
        // Khoá `a` nay trỏ nút B (không có menu): menu gốc ngay, không chờ hết hạn bộ nhớ đệm.
        let moved = json!({"a": {"org_id": tree.b.as_uuid()}}).to_string();
        let answer = app
            .put("/api/v1/kernel/settings/content.sites")
            .token("boss")
            .json(json!({"value": moved}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        assert_eq!(public_labels(&app, "&site=a").await.1, ["Mục chung"]);

        // Mục cũ của menu gốc trỏ tới bài của B (dữ liệu từ trước M9, ghi thẳng): website A1 (khoá `a1` cũ đã gỡ,
        // khai lại) không thấy, không gửi `site` thì vẫn hiện như trước.
        let body = json!({"kind": "post", "locale": "vi", "title": "Bài B", "slug": "bai-b", "org_id": tree.b.as_uuid()});
        let entry = id(&made(&app, "/api/v1/content/entries", "south", body).await);
        made(&app, &format!("/api/v1/content/entries/{entry}/publish"), "south", json!({})).await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let tenant = app.default_tenant().id();
        let count = write
            .find::<crate::entity::Item>()
            .filter(crate::entity::Item::MENU_ID.eq(shared.parse::<Uuid>().unwrap()))
            .count()
            .await
            .unwrap();
        write
            .insert(crate::entity::Item {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant),
                menu_id: shared.parse().unwrap(),
                parent_id: None,
                position: i32::try_from(count).unwrap(),
                label: "Bài B".to_owned(),
                url: None,
                entry_id: Some(entry.parse().unwrap()),
                term_id: None,
                catalog_kind: None,
                catalog_id: None,
                auto_children: None,
                icon: None,
                highlight: None,
                badge_text: None,
                badge_tone: None,
                badge_from: None,
                badge_until: None,
                feature_title: None,
                feature_summary: None,
                feature_url: None,
                feature_file_id: None,
                created_at: autoxide_kernel::time::Timestamp::now(),
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let again = json!({"a": {"org_id": tree.b.as_uuid()}, "x": {"org_id": tree.a1.as_uuid()}, "r": {"org_id": tree.root.as_uuid()}}).to_string();
        app.put("/api/v1/kernel/settings/content.sites")
            .token("boss")
            .json(json!({"value": again}))
            .send()
            .await
            .unwrap();
        // A1 không có menu riêng: menu của A (nút trên gần nhất).
        assert_eq!(public_labels(&app, "&site=x").await.1, ["Mục A"]);
        // Không `site` (bộ nhớ đệm có thể còn bản cũ tới khi ghi menu): ghi một menu để xoá rồi đọc.
        menu(&app, "south", None, "B").await;
        assert_eq!(public_labels(&app, "").await.1, ["Mục chung", "Bài B"]);
        // Website của nút gốc dùng menu gốc nhưng không thấy bài của nhánh B: mục cũ bị bỏ.
        assert_eq!(public_labels(&app, "&site=r").await.1, ["Mục chung"]);
        // Website `a` (nút B) không có menu `header` ở B? Có (vừa tạo, rỗng): dùng menu của B.
        assert_eq!(public_labels(&app, "&site=a").await.1, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Địa chỉ của mục trỏ tới bài, chuyên mục, thẻ theo tiền tố và ngôn ngữ của website đang hỏi: hai website cùng nút không dùng
/// chung bản trong bộ nhớ đệm, và đổi tiền tố có hiệu lực ngay.
#[tokio::test]
async fn dia_chi_theo_tien_to_cua_website() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "60").await;
        let set = async |sites: Value| {
            let uri = "/api/v1/kernel/settings/content.sites";
            let body = json!({"value": sites.to_string()});
            let answer = app.put(uri).token("boss").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        };
        let org = tree.a.as_uuid();
        set(json!({"mot": {"org_id": org}, "hai": {"org_id": org, "post_prefix": "/tin", "tag_prefix": "/tu-khoa"}})).await;
        let post = post(&app, "boss", tree.root, "bai").await;
        let mut targets = vec![json!({"entry_id": post})];
        for kind in ["category", "tag"] {
            let body = json!({"kind": kind, "org_id": tree.root.as_uuid(), "translations": [
                {"locale": "vi", "name": "Tên", "slug": "ten"}, {"locale": "en", "name": "Name", "slug": "name"},
            ]});
            targets.push(json!({"term_id": id(&made(&app, "/api/v1/content/terms", "boss", body).await)}));
        }
        let shared = id(&menu(&app, "boss", Some(tree.root), "Chung").await);
        let english = json!({"name": "EN", "location": "header", "locale": "en", "org_id": tree.root.as_uuid()});
        let english = id(&made(&app, "/api/v1/menus", "boss", english).await);
        for target in &targets {
            assert_eq!(add(&app, &shared, "boss", target.clone()).await.0, StatusCode::CREATED);
        }
        assert_eq!(add(&app, &english, "boss", targets[1].clone()).await.0, StatusCode::CREATED);
        let hrefs = async |query: &str| -> Vec<String> {
            let uri = format!("/api/v1/menus/public/header?{query}");
            let body = app.get(&uri).send().await.unwrap().json();
            let items = body["data"]["items"].as_array().unwrap().iter();
            items.map(|item| item["href"].as_str().unwrap().to_owned()).collect()
        };
        for _ in 0..2 {
            let own = ["/tin/bai", "/chuyen-muc/ten", "/tu-khoa/ten"];
            assert_eq!(hrefs("locale=vi&site=hai").await, own);
            let common = ["/bai-viet/bai", "/chuyen-muc/ten", "/the/ten"];
            assert_eq!(hrefs("locale=vi&site=mot").await, common);
            assert_eq!(hrefs("locale=vi").await, common);
            assert_eq!(hrefs("locale=en").await, ["/en/chuyen-muc/name"]);
        }
        set(json!({"mot": {"org_id": org, "post_prefix": "/moi"}})).await;
        assert_eq!(hrefs("locale=vi&site=mot").await[0], "/moi/bai");
    })
    .await
    .unwrap();
}

/// Ngôn ngữ mặc định khách tự đặt phải nằm trong danh sách ngôn ngữ: đổi cái nào làm hỏng cái kia thì bị từ chối, không lưu gì.
#[tokio::test]
async fn ngon_ngu_mac_dinh_phai_trong_danh_sach() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test, "0").await;
        let save = async |name: &str, value: &str| {
            let uri = format!("/api/v1/kernel/settings/menus.{name}");
            let put = app.put(&uri).token("boss").json(json!({"value": value}));
            put.send().await.unwrap().status_code().as_u16()
        };
        assert_eq!(save("default_locale", "ja").await, 422);
        assert_eq!(save("locales", "vi,ja").await, 200);
        assert_eq!(save("default_locale", "ja").await, 200);
        assert_eq!(save("locales", "vi,en").await, 422);
        // Bỏ danh sách là quay về danh sách của chương trình, không có `ja`.
        let gone = app.delete("/api/v1/kernel/settings/menus.locales").token("boss");
        assert_eq!(gone.send().await.unwrap().status_code().as_u16(), 422);
        assert_eq!(save("default_locale", "vi").await, 200);
        assert_eq!(save("locales", "vi,en").await, 200);
    })
    .await
    .unwrap();
}

/// Website khai ngôn ngữ của mình (`locales` trong `content.sites`): ngôn ngữ nó không phục vụ, hay không gửi, thì dùng menu của
/// ngôn ngữ mặc định của NÓ, và địa chỉ của mục không mang tiền tố ngôn ngữ đó. Bản trong bộ nhớ đệm không lẫn giữa hai website
/// cùng nút.
#[tokio::test]
async fn menu_theo_ngon_ngu_cua_website() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "60").await;
        let org = tree.a.as_uuid();
        let sites = json!({"viet": {"org_id": org}, "anh": {"org_id": org, "locales": ["en"]}});
        let answer = app
            .put("/api/v1/kernel/settings/content.sites")
            .token("boss")
            .json(json!({"value": sites.to_string()}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
        let term = json!({"kind": "tag", "org_id": org, "translations": [
            {"locale": "vi", "name": "Tên", "slug": "ten"}, {"locale": "en", "name": "Name", "slug": "name"},
        ]});
        let term = id(&made(&app, "/api/v1/content/terms", "north", term).await);
        for locale in ["vi", "en"] {
            let body = json!({"name": locale, "location": "header", "locale": locale, "org_id": org});
            let menu = id(&made(&app, "/api/v1/menus", "north", body).await);
            let (status, _) = add(&app, &menu, "north", json!({"term_id": term})).await;
            assert_eq!(status, StatusCode::CREATED);
        }
        let shown = async |query: &str| -> [String; 2] {
            let uri = format!("/api/v1/menus/public/header?{query}");
            let body = app.get(&uri).send().await.unwrap().json();
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            [text(&body["data"]["locale"]), text(&body["data"]["items"][0]["href"])]
        };
        for _ in 0..2 {
            for query in ["site=anh", "site=anh&locale=en", "site=anh&locale=vi"] {
                assert_eq!(shown(query).await, ["en", "/the/name"], "{query}");
            }
            assert_eq!(shown("site=viet").await, ["vi", "/the/ten"]);
            assert_eq!(shown("site=viet&locale=en").await, ["en", "/en/the/name"]);
        }
    })
    .await
    .unwrap();
}

/// `auto_children` đếm SAU khi lọc theo website: chuyên mục chung có con cũ hơn thuộc website khác vẫn hiện đủ số con
/// website này thấy. Không gửi `site`: cả khách, như trước.
#[tokio::test]
async fn chuyen_muc_con_loc_theo_website_truoc_gioi_han() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test, "0").await;
        sites(&app, &tree).await;
        let shared = id(&menu(&app, "boss", Some(tree.root), "Chung").await);
        let category = |name: &str, org: OrgId, parent: Option<&str>| {
            json!({"kind": "category", "parent_id": parent, "org_id": org.as_uuid(),
                   "translations": [{"locale": "vi", "name": name, "slug": name.to_lowercase()}]})
        };
        let uri = "/api/v1/content/terms";
        let parent = id(&made(&app, uri, "boss", category("Cha", tree.root, None)).await);
        for (name, org) in
            [("B1", tree.b), ("B2", tree.b), ("A1", tree.a), ("Goc", tree.root), ("A2", tree.a)]
        {
            let child = id(&made(&app, uri, "boss", category(name, org, Some(&parent))).await);
            // Chuyên mục con chỉ tự hiện khi có bài đang đăng.
            let entry = post(&app, "boss", org, &format!("bai-{}", name.to_lowercase())).await;
            let uri = format!("/api/v1/content/entries/{entry}/terms");
            let (status, answer) =
                call(&app, "PUT", &uri, "boss", Some(json!({"term_ids": [child]}))).await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        let (status, _) = add(
            &app,
            &shared,
            "boss",
            json!({"label": "Cha", "term_id": parent, "auto_children": 2}),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        for (query, expected) in
            [("&site=a", ["A1", "Goc"]), ("&site=b", ["B1", "B2"]), ("", ["B1", "B2"])]
        {
            let answer = app
                .get(&format!("/api/v1/menus/public/header?locale=vi{query}"))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
            let children: Vec<String> = answer.json()["data"]["items"][0]["children"]
                .as_array()
                .unwrap()
                .iter()
                .map(|child| child["label"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(children, expected, "{query:?}");
        }
    })
    .await
    .unwrap();
}

// Khối `mod … {}` ngay trong file: luật `unstable-feature` của core chỉ bỏ qua mã test viết ở dạng này. Mã chạy thật không
// dùng phần thử nghiệm của core.
#[cfg(test)]
mod migrations {
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;
    use autoxide_testkit::TestApp;

    /// Lùi m0007, m0006 và m0005 rồi nâng lại, trên database đang có dữ liệu của `app`.
    pub(super) async fn redo_from_m0005(app: &TestApp) {
        let own = ModuleMigrations::new("menus", crate::migration::all());
        let migrator = Migrator::new(vec![own]).unwrap();
        migrator.down(app.database(), "menus", 3).await.unwrap();
        migrator.up(app.database()).await.unwrap();
    }
}
