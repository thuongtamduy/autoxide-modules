//! Địa chỉ của `catalog` và `content` trên cùng website: ai thắng ở một địa chỉ, tiền tố tạm, trang nháp không bị nói ra.

use std::sync::Arc;

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
use content::api::{SiteAddresses, prefixes_clash};
use serde_json::{Value, json};
use uuid::Uuid;

use self::kit::{Nodes, OrgNodes};
use crate::addresses::{Layers, OwnPrefixes, Prefixes};
use crate::tests::{ALL, Tree, ok, on_sale, public, send, simple};

#[cfg(test)]
mod kit {
    use autoxide_kernel::error::Error;
    use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
    pub(super) use autoxide_kernel::unstable::tenancy::OrgNodes;

    pub(super) struct Nodes;

    #[autoxide_kernel::async_trait]
    impl OrgNodes for Nodes {
        async fn has_node(&self, tenant: &TenantContext, org: OrgId) -> Result<bool, Error> {
            OrgTree::contains(&tenant.db().read_latest(), tenant.id(), org).await
        }
    }
}

/// `ada`: mọi quyền; `shop`: chỉ `catalog.read` cả khách; `north`: chỉ `catalog.read` ở nhánh `a`.
async fn app(test: &TestDatabase) -> (TestApp, Tree) {
    app_on(test, None).await
}

/// `domain`: khách nhận theo tên miền, mọi request công khai phải có `Host`.
async fn app_on(test: &TestDatabase, domain: Option<&str>) -> (TestApp, Tree) {
    let unit = || OrgId::from_uuid(Uuid::now_v7());
    let (a, b, a1) = (unit(), unit(), unit());
    let content = [
        "content.read",
        "content.write",
        "content.publish",
        "content.delete",
        "kernel.settings.manage",
        "kernel.domains.manage",
    ];
    let ada: Vec<&str> = ALL.iter().copied().chain(content).collect();
    let app = TestApp::builder(test)
        .user("ada", 0xada, &ada)
        .user("shop", 0x51, &["catalog.read"])
        .member("north", 0x52, a, &[("catalog.read", Scope::Subtree)])
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module());
    let app = match domain {
        Some(domain) => app.provide::<dyn OrgNodes>(Arc::new(Nodes)).domain("default", domain),
        None => app,
    };
    let app = app.build().await.unwrap();
    let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id());
    let tree = Tree { root, a, b, a1 }.plant(&app, None).await;
    (app, tree)
}

async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

async fn set(app: &TestApp, name: &str, value: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let put = app.put(&uri).token("ada").json(json!({"value": value})).send().await.unwrap();
    assert!(put.status_code().is_success(), "{name}: {}", put.text());
    deliver(app).await;
}

async fn unset(app: &TestApp, name: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    let done = app.delete(&uri).token("ada").send().await.unwrap();
    assert!(done.status_code().is_success(), "{name}: {}", done.text());
    deliver(app).await;
}

async fn content(app: &TestApp, method: &str, uri: &str, body: Value) -> (u16, Value) {
    let method = Method::from_name(method).unwrap();
    let request = app.request(method, &format!("/api/v1/content{uri}")).token("ada");
    let answer = request.header("if-match", "*").json(body).send().await.unwrap();
    let status = answer.status_code().as_u16();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

async fn draft(app: &TestApp, kind: &str, slug: &str, more: Value) -> String {
    let mut body = json!({"kind": kind, "locale": "vi", "title": slug, "slug": slug});
    body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    let (status, answer) = content(app, "POST", "/entries", body).await;
    assert_eq!(status, 201, "{answer}");
    answer["data"]["id"].as_str().unwrap().to_owned()
}

async fn publish(app: &TestApp, id: &str) {
    let (status, answer) = content(app, "POST", &format!("/entries/{id}/publish"), json!({})).await;
    assert_eq!(status, 200, "{answer}");
}

fn said(status: u16, body: &Value) -> String {
    if status != 200 {
        return status.to_string();
    }
    let data = &body["data"];
    match data["result"].as_str().unwrap() {
        "redirect" => format!("301 {}", data["redirect"]["href"].as_str().unwrap()),
        kind => kind.to_owned(),
    }
}

/// (`content` nói gì, `catalog` nói gì) ở `path`.
async fn both(app: &TestApp, path: &str) -> (String, String) {
    let uri = format!("/api/v1/content/public/resolve?path={path}");
    let answer = app.get(&uri).send().await.unwrap();
    let theirs = said(answer.status_code().as_u16(), &answer.json());
    let (status, body) = public(app, &format!("/resolve?path={path}")).await;
    (theirs, said(status.as_u16(), &body))
}

/// Cửa hàng có sẵn trang viết tay `/san-pham`, `/san-pham/ao`; dọn chúng đi để sản phẩm dùng `/san-pham`.
#[tokio::test]
async fn dia_chi_cu_cua_trang_khong_che_san_pham() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        set(&app, "catalog.product_prefix", "/tam").await;
        let parent = draft(&app, "page", "san-pham", json!({})).await;
        publish(&app, &parent).await;
        let mut pages = Vec::new();
        for slug in ["ao", "quan"] {
            let page = draft(&app, "page", slug, json!({"parent_id": parent})).await;
            publish(&app, &page).await;
            pages.push(page);
        }
        on_sale(&app, "ada", simple("Áo", "AO")).await;
        on_sale(&app, "ada", simple("Quần", "QU")).await;
        // `quan` gỡ hẳn; `ao` đi theo trang cha tới slug mới.
        let (status, answer) =
            content(&app, "DELETE", &format!("/entries/{}", pages[1]), json!({})).await;
        assert!(status < 300, "{answer}");
        let uri = format!("/entries/{parent}");
        let (status, answer) =
            content(&app, "PATCH", &uri, json!({"slug": "gioi-thieu-hang"})).await;
        assert_eq!(status, 200, "{answer}");
        publish(&app, &parent).await;
        unset(&app, "catalog.product_prefix").await;
        // `content` còn nhớ địa chỉ cũ của các trang đó, nên website phải hỏi `catalog` trước.
        assert_eq!(
            both(&app, "/san-pham/ao").await,
            ("301 /gioi-thieu-hang/ao".into(), "product".into())
        );
        assert_eq!(both(&app, "/san-pham/quan").await, ("410".into(), "product".into()));
    })
    .await
    .unwrap();
}

/// Chiều ngược lại: tiền tố cũ của `catalog` không chuyển hướng ở chỗ một trang đang hiện.
#[tokio::test]
async fn tien_to_cu_cua_hang_nhuong_trang() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        on_sale(&app, "ada", simple("Áo", "AO")).await;
        deliver(&app).await;
        set(&app, "catalog.product_prefix", "/hang").await;
        let parent = draft(&app, "page", "san-pham", json!({})).await;
        publish(&app, &parent).await;
        let page = draft(&app, "page", "ao", json!({"parent_id": parent})).await;
        publish(&app, &page).await;
        assert_eq!(both(&app, "/san-pham/ao").await, ("entry".into(), "404".into()));
    })
    .await
    .unwrap();
}

/// Hết số `-2`…`-5` thì hàng dùng địa chỉ mà `content` không bao giờ có được.
#[tokio::test]
async fn het_so_van_khong_hai_thu_mot_cho() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        on_sale(&app, "ada", simple("Áo", "AO")).await;
        for n in 2..=5 {
            let page = draft(&app, "page", &format!("san-pham-{n}"), json!({})).await;
            publish(&app, &page).await;
        }
        set(&app, "content.post_prefix", "/san-pham").await;
        let post = draft(&app, "post", "ao", json!({})).await;
        publish(&app, &post).await;
        let found = both(&app, "/san-pham/ao").await;
        assert_ne!(found, ("entry".into(), "product".into()), "hai thứ cùng hiện ở một địa chỉ");
    })
    .await
    .unwrap();
}

/// Tiền tố tạm (`-2`) do cài đặt của `content` đẩy ra cũng vào sổ: hết đụng thì địa chỉ tạm chuyển hướng.
#[tokio::test]
async fn tien_to_tam_duoc_nho() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        on_sale(&app, "ada", simple("Áo", "AO")).await;
        deliver(&app).await;
        set(&app, "content.post_prefix", "/san-pham").await;
        assert_eq!(both(&app, "/san-pham-2/ao").await.1, "product");
        set(&app, "content.post_prefix", "/bai-viet").await;
        assert_eq!(both(&app, "/san-pham/ao").await.1, "product");
        assert_eq!(both(&app, "/san-pham-2/ao").await.1, "301 /san-pham/ao");
    })
    .await
    .unwrap();
}

/// Website chỉ nhận theo tên miền có tiền tố khác tiền tố chung (trang của nhánh khác đẩy cái chung): đổi tiền tố thì địa chỉ cũ của nó vẫn chuyển hướng.
#[tokio::test]
async fn website_theo_ten_mien_duoc_nho() {
    TestDatabase::run(async |test| {
        let (app, tree) = app_on(test, Some("a.test")).await;
        let list = app.get("/api/v1/kernel/domains").token("ada").send().await.unwrap().json();
        for row in list["data"].as_array().unwrap() {
            if row["domain"] == "a.test" {
                let uri = format!("/api/v1/kernel/domains/{}", row["id"].as_str().unwrap());
                let body = json!({"org_id": tree.a.as_uuid()});
                let answer = app.patch(&uri).token("ada").json(body).send().await.unwrap();
                assert!(answer.status_code().is_success(), "{}", answer.text());
            }
        }
        // Trang `/san-pham` của nhánh B có từ trước khi hàng dùng tiền tố đó.
        set(&app, "catalog.product_prefix", "/tam").await;
        let page = draft(&app, "page", "san-pham", json!({"org_id": tree.b.as_uuid()})).await;
        publish(&app, &page).await;
        unset(&app, "catalog.product_prefix").await;
        on_sale(&app, "ada", simple("Áo", "AO")).await;
        deliver(&app).await;
        let at_a = async |path: &str| {
            let uri = format!("/api/v1/catalog/public/resolve?path={path}");
            let answer = app.get(&uri).host("a.test").send().await.unwrap();
            said(answer.status_code().as_u16(), &answer.json())
        };
        assert_eq!(at_a("/san-pham/ao").await, "product");
        set(&app, "catalog.product_prefix", "/hang").await;
        assert_eq!(at_a("/hang/ao").await, "product");
        assert_eq!(at_a("/san-pham/ao").await, "301 /hang/ao");
    })
    .await
    .unwrap();
}

/// `check` không được nói được khi lưu rồi không có hiệu lực, vì một cài đặt khác của cùng tầng đang sai.
#[tokio::test]
async fn check_noi_dung_dieu_se_xay_ra() {
    TestDatabase::run(async |test| {
        let (app, _) = app(test).await;
        set(&app, "catalog.category_prefix", "/bai-viet").await;
        let wanted = json!({"product_prefix": "/hang"});
        let (status, answer) =
            send(&app, "ada", "POST", "/addresses/check", "*", Some(wanted)).await;
        if status.as_u16() != 200 {
            return;
        }
        let promised = answer["data"]["product_prefix"].clone();
        set(&app, "catalog.product_prefix", "/hang").await;
        let now = ok(&app, "GET", "/addresses", None).await;
        assert_eq!(now["websites"][0]["product_prefix"], promised, "{now}");
    })
    .await
    .unwrap();
}

/// Người không đọc được trang nháp của `content` thì không dò được địa chỉ của nó qua `catalog`.
#[tokio::test]
async fn khong_do_duoc_trang_nhap() {
    TestDatabase::run(async |test| {
        let (app, tree) = app(test).await;
        let sites = json!({"a": {"org_id": tree.a.as_uuid()}}).to_string();
        set(&app, "content.sites", &sites).await;
        draft(&app, "page", "ra-mat-goc", json!({})).await;
        draft(&app, "page", "ra-mat-b", json!({"org_id": tree.b.as_uuid()})).await;
        let mut leaks = Vec::new();
        for (who, site, path) in [
            ("shop", None, "/ra-mat-goc"),
            ("shop", None, "/ra-mat-b"),
            ("north", Some("a"), "/ra-mat-goc"),
            ("north", Some("a"), "/ra-mat-b"),
            ("shop", None, "/khong-co"),
            ("north", Some("a"), "/khong-co"),
        ] {
            let body = json!({"site": site, "product_prefix": path});
            let (status, answer) =
                send(&app, who, "POST", "/addresses/check", "*", Some(body)).await;
            if status.as_u16() != 200 {
                leaks.push(format!("{who} {path}: {status} {}", answer["code"]));
            }
        }
        set(&app, "catalog.product_prefix", "/ra-mat-b").await;
        let (_, list) = send(&app, "shop", "GET", "/addresses", "*", None).await;
        if list.to_string().contains("prefix_is_page") {
            leaks.push(format!("GET /addresses: {}", list["data"]["websites"][0]["problems"]));
        }
        assert!(leaks.is_empty(), "{leaks:#?}");
    })
    .await
    .unwrap();
}

/// Vét cạn hàm thuần: bộ đang hiệu lực không bao giờ trùng nhau, đụng `content`, ngôn ngữ hay trang.
#[test]
fn vet_can_settle() {
    let choices = [None, Some("/p"), Some("/q"), Some("/q/r"), Some("/san-pham-2"), Some("/en")];
    let own = |product: usize, category: usize| OwnPrefixes {
        product: choices[product].map(str::to_owned),
        category: choices[category].map(str::to_owned),
        ..OwnPrefixes::default()
    };
    let pages = ["/san-pham", "/san-pham-2", "/danh-muc", "/p", "/q"];
    for post in ["", "/bai-viet", "/san-pham", "/q", "/p/x"] {
        let mut content = SiteAddresses::default();
        content.post_prefix = post.to_owned();
        for tenant in 0..36 {
            for site in 0..37 {
                for mask in 0..32_u32 {
                    let here: Vec<String> = (0..5)
                        .filter(|bit| mask & (1 << bit) != 0)
                        .map(|bit| pages[bit].to_owned())
                        .collect();
                    let layers = Layers {
                        server: Prefixes::default(),
                        tenant: own(tenant / 6, tenant % 6),
                        site: (site < 36).then(|| own(site / 6, site % 6)),
                        locales: vec!["vi".to_owned(), "en".to_owned()],
                    };
                    let known = layers.paths();
                    let settled = layers.settle(&content, &here).prefixes;
                    let all = settled.all();
                    for (index, one) in all.iter().enumerate() {
                        assert!(!all[..index].contains(one), "trùng {all:?}");
                        assert!(!here.iter().any(|page| page == one), "trang {all:?} {here:?}");
                        assert!(known.iter().any(|path| path == one), "không hỏi trang ở {one}");
                        assert!(!one.starts_with("/en"), "{all:?}");
                        for theirs in
                            [&content.post_prefix, &content.category_prefix, &content.tag_prefix]
                        {
                            assert!(!prefixes_clash(theirs, one), "{theirs} {all:?}");
                        }
                    }
                }
            }
        }
    }
}
