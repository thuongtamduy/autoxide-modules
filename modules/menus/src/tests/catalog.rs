//! Mục trỏ tới trang của `catalog`: địa chỉ và tên theo bản hiện tại, thứ website không hiện thì menu cũng không, và người sửa menu không
//! chọn được thứ mình không được xem.

use autoxide_kernel::access::{Principal, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestAppBuilder;

use super::*;

const SHOP: [&str; 9] = [
    "catalog.read",
    "catalog.write",
    "catalog.publish",
    "catalog.prices.write",
    "catalog.manage",
    "catalog.delete",
    "catalog.restrictions.manage",
    "catalog.restrictions.lift",
    "kernel.settings.manage",
];

fn everything() -> Vec<&'static str> {
    EDITOR.into_iter().chain(SHOP).collect()
}

fn with_shop<'a>(test: &'a TestDatabase, cache: &str) -> TestAppBuilder<'a> {
    TestApp::builder(test)
        .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", cache)
        .setting("APP_CATALOG_LAW_PACK", "none")
        .user("ada", ADA, &everything())
        // `menus` khai TRƯỚC `catalog`: kernel vẫn khởi động `catalog` trước (`optional`).
        .module(content::module())
        .module(crate::module())
        .module(::catalog::module())
}

async fn shop(test: &TestDatabase, cache: &str) -> TestApp {
    with_shop(test, cache).build().await.unwrap()
}

async fn send(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Value,
) -> (StatusCode, Value) {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = app.request(method, uri).token(who).header("if-match", "*");
    if !body.is_null() {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let status = answer.status_code();
    (status, if answer.body().is_empty() { Value::Null } else { answer.json() })
}

async fn ok_as(app: &TestApp, who: &str, method: &str, uri: &str, body: Value) -> Value {
    let (status, answer) = send(app, who, method, uri, body).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer["data"].clone()
}

async fn cat(app: &TestApp, method: &str, uri: &str, body: Value) -> Value {
    ok_as(app, "ada", method, &format!("/api/v1/catalog{uri}"), body).await
}

async fn setting(app: &TestApp, name: &str, value: &str) {
    let uri = format!("/api/v1/kernel/settings/{name}");
    ok_as(app, "ada", "PUT", &uri, json!({"value": value})).await;
}

fn both(vi: &str, en: &str) -> Value {
    json!([{"locale": "vi", "name": vi}, {"locale": "en", "name": en}])
}

fn product(name: &str, org: Option<OrgId>) -> Value {
    let mut body = json!({
        "kind": "physical",
        "translations": both(name, &format!("{name} EN")),
        "variants": [{"sku": Uuid::now_v7().to_string(), "price": {"amount_minor": 100_000}}],
    });
    if let Some(org) = org {
        body["org_id"] = json!(org.as_uuid());
    }
    body
}

async fn on_sale(app: &TestApp, body: Value) -> String {
    let made = id_of(&cat(app, "POST", "/products", body).await);
    cat(app, "POST", &format!("/products/{made}/put-on-sale"), Value::Null).await;
    made
}

fn id_of(value: &Value) -> String {
    value["id"].as_str().unwrap().to_owned()
}

fn points_to(kind: &str, id: &str) -> Value {
    json!({"label": "", "catalog": {"kind": kind, "id": id}})
}

async fn menu_in(app: &TestApp, locale: &str) -> String {
    let body = json!({"name": "Menu", "location": "header", "locale": locale});
    id_of(&ok_as(app, "ada", "POST", "/api/v1/menus", body).await)
}

async fn add(app: &TestApp, menu: &str, item: Value) -> String {
    id_of(&ok_as(app, "ada", "POST", &format!("/api/v1/menus/{menu}/items"), item).await)
}

async fn website(app: &TestApp, query: &str) -> Value {
    let uri = format!("/api/v1/menus/public/header?locale=vi{query}");
    let answer = app.get(&uri).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"].clone()
}

/// `nhãn → địa chỉ` của các mục cấp đầu.
fn links(menu: &Value) -> Vec<String> {
    let items = menu["items"].as_array().unwrap().iter();
    items
        .map(|item| {
            format!("{} {}", item["label"].as_str().unwrap(), item["href"].as_str().unwrap_or("-"))
        })
        .collect()
}

async fn deliver(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    while dispatcher.run_once().await.unwrap() > 0 {}
}

#[tokio::test]
async fn ten_va_dia_chi_theo_ban_hien_tai() {
    TestDatabase::run(async |test| {
        let app = shop(test, "0").await;
        let pan = on_sale(&app, product("Chảo", None)).await;
        let kitchen = id_of(
            &cat(&app, "POST", "/categories", json!({"translations": both("Bếp", "Kitchen")}))
                .await,
        );
        let brand = id_of(&cat(&app, "POST", "/brands", json!({"name": "Hãng"})).await);
        let set = json!({"translations": both("Quà Tết", "Gifts"), "product_ids": [pan]});
        let set = id_of(&cat(&app, "POST", "/collections", set).await);
        for locale in ["vi", "en"] {
            let menu = menu_in(&app, locale).await;
            for (kind, id) in
                [("product", &pan), ("category", &kitchen), ("brand", &brand), ("collection", &set)]
            {
                add(&app, &menu, points_to(kind, id)).await;
            }
        }
        let shown = website(&app, "").await;
        let vi = [
            "Chảo /san-pham/chao",
            "Bếp /danh-muc/bep",
            "Hãng /thuong-hieu/hang",
            "Quà Tết /bo-suu-tap/qua-tet",
        ];
        assert_eq!(links(&shown), vi, "{shown}");
        assert_eq!(shown["items"][0]["catalog"], json!({"kind": "product", "id": pan}));
        let en = app.get("/api/v1/menus/public/header?locale=en").send().await.unwrap().json();
        let en = links(&en["data"]);
        assert_eq!(en[0], "Chảo EN /en/san-pham/chao-en");
        assert_eq!(en[3], "Gifts /en/bo-suu-tap/gifts");

        // Đổi slug, đổi tên, đổi tiền tố: menu tự theo, không sửa gì ở menu.
        let renamed =
            json!({"translations": [{"locale": "vi", "name": "Chảo gang", "slug": "chao-gang"}]});
        cat(&app, "PATCH", &format!("/products/{pan}"), renamed).await;
        setting(&app, "catalog.product_prefix", "/hang").await;
        assert_eq!(links(&website(&app, "").await)[0], "Chảo gang /hang/chao-gang");

        // Trang quản trị: mục giữ đúng đích; đổi đích thì thay hẳn đích cũ; nhãn riêng thì dùng nhãn riêng.
        let list = app.get("/api/v1/menus").token("ada").send().await.unwrap().json();
        let vi =
            list["data"].as_array().unwrap().iter().find(|menu| menu["locale"] == "vi").unwrap();
        let view = read_menu(&app, vi["id"].as_str().unwrap()).await;
        let first = &view["items"][0];
        assert_eq!((&first["catalog"]["id"], &first["heading"]), (&json!(pan), &json!(false)));
        let uri = format!("/api/v1/menus/{}/items/{}", id_of(vi), id_of(first));
        let now = ok_as(&app, "ada", "PATCH", &uri, json!({"url": "/x", "label": "X"})).await;
        assert_eq!((&now["catalog"], &now["url"]), (&Value::Null, &json!("/x")));
        let back = json!({"catalog": {"kind": "brand", "id": brand}, "label": "Hiệu"});
        let now = ok_as(&app, "ada", "PATCH", &uri, back).await;
        assert_eq!((&now["catalog"]["kind"], &now["url"]), (&json!("brand"), &Value::Null));
        assert_eq!(links(&website(&app, "").await)[0], "Hiệu /thuong-hieu/hang");
        let now = ok_as(&app, "ada", "PATCH", &uri, json!({"heading": true})).await;
        assert_eq!((&now["catalog"], &now["heading"]), (&Value::Null, &json!(true)));
    })
    .await
    .unwrap();
}

/// Mỗi thứ dưới đây có người trỏ tới, và website không hiện nó: câu trả lời công khai không có tên, địa chỉ hay ID nào của nó, kể cả mục con.
#[tokio::test]
async fn thu_website_khong_hien_thi_menu_khong_lo() {
    TestDatabase::run(async |test| {
        let app = shop(test, "0").await;
        let menu = menu_in(&app, "vi").await;
        let set = |name: &str, more: Value| {
            let mut body = json!({"translations": both(name, name)});
            body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            body
        };
        let category = async |name: &str, more: Value| {
            id_of(&cat(&app, "POST", "/categories", set(name, more)).await)
        };
        let collection = async |name: &str, more: Value| {
            id_of(&cat(&app, "POST", "/collections", set(name, more)).await)
        };
        let ago = |hours: i64| Timestamp::now() + Duration::from_secs(hours * 3600);
        let draft = id_of(&cat(&app, "POST", "/products", product("Mật nháp", None)).await);
        let stopped = on_sale(&app, product("Mật ngừng", None)).await;
        let trashed = id_of(&cat(&app, "POST", "/products", product("Mật rác", None)).await);
        let hidden = category("Mật ẩn", json!({"visible": false})).await;
        let below = category("Mật dưới danh mục ẩn", json!({"parent_id": hidden})).await;
        let soon = collection("Mật sắp mở", json!({"starts_at": ago(5)})).await;
        let over =
            collection("Mật đã hết", json!({"starts_at": ago(-5), "ends_at": ago(-1)})).await;
        let off = collection("Mật tắt", json!({"visible": false})).await;
        let only_en = json!({"translations": [{"locale": "en", "name": "Mật tiếng Anh"}]});
        let only_en = id_of(&cat(&app, "POST", "/categories", only_en).await);
        let brand = id_of(&cat(&app, "POST", "/brands", json!({"name": "Mật hiệu"})).await);
        let secrets = [
            ("product", &draft),
            ("product", &stopped),
            ("product", &trashed),
            ("category", &hidden),
            ("category", &below),
            ("collection", &soon),
            ("collection", &over),
            ("collection", &off),
            ("category", &only_en),
            ("brand", &brand),
        ];
        for (kind, id) in secrets {
            let parent = add(&app, &menu, points_to(kind, id)).await;
            let child = json!({"label": "Mật con", "url": "/mat", "parent_id": parent});
            add(&app, &menu, child).await;
        }
        cat(&app, "POST", &format!("/products/{stopped}/stop-selling"), Value::Null).await;
        cat(&app, "DELETE", &format!("/products/{trashed}"), Value::Null).await;
        cat(&app, "DELETE", &format!("/brands/{brand}"), Value::Null).await;
        let seen = on_sale(&app, product("Hiện", None)).await;
        add(&app, &menu, points_to("product", &seen)).await;

        let shown = website(&app, "").await;
        assert_eq!(links(&shown), ["Hiện /san-pham/hien"], "{shown}");
        let text = shown.to_string().to_lowercase();
        assert!(!text.contains("mật") && !text.contains("mat"), "{text}");
        for (_, id) in secrets {
            assert!(!text.contains(id.as_str()), "{text}");
        }

        // Ẩn vì lý do pháp lý, cả sản phẩm lẫn danh mục: mất khỏi menu, gỡ lệnh thì trở lại.
        let shelf = category("Mật kệ", json!({})).await;
        add(&app, &menu, points_to("category", &shelf)).await;
        let order =
            json!({"source": "complaint", "reason": "intellectual_property", "basis": "Điều 129"});
        let mut orders = Vec::new();
        for uri in [format!("/products/{seen}"), format!("/categories/{shelf}")] {
            orders.push(cat(&app, "POST", &format!("{uri}/restrictions"), order.clone()).await);
        }
        assert_eq!(website(&app, "").await["items"], json!([]));
        for done in orders {
            let uri = format!("/restrictions/{}/lift", id_of(&done["restriction"]));
            let body = json!({"lift_reason": "Bị bác", "lift_basis": "Kết luận 12"});
            cat(&app, "POST", &uri, body).await;
        }
        assert_eq!(links(&website(&app, "").await).len(), 2);
        cat(&app, "PATCH", &format!("/categories/{shelf}"), json!({"visible": false})).await;

        // Hiện lại thì mục tự trở lại, đúng chỗ cũ, kèm mục con.
        cat(&app, "POST", &format!("/products/{draft}/put-on-sale"), Value::Null).await;
        cat(&app, "PATCH", &format!("/categories/{hidden}"), json!({"visible": true})).await;
        let shown = website(&app, "").await;
        let names: Vec<String> = links(&shown);
        assert_eq!(names.len(), 4, "{shown}");
        assert_eq!(shown["items"][0]["children"][0]["label"], "Mật con");
    })
    .await
    .unwrap();
}

/// gốc → A, gốc → B. `ada`: cả khách; `north`: sửa menu và hàng ở A; `helper`: chỉ sửa menu ở A, không có quyền gì ở `catalog`.
async fn branches(test: &TestDatabase) -> (TestApp, [OrgId; 3]) {
    let unit = || OrgId::from_uuid(Uuid::now_v7());
    let (a, b) = (unit(), unit());
    let all: Vec<(&str, Scope)> =
        everything().into_iter().map(|one| (one, Scope::Subtree)).collect();
    let menus: Vec<(&str, Scope)> = EDITOR[..3].iter().map(|one| (*one, Scope::Subtree)).collect();
    let app = with_shop(test, "0")
        .member("north", 0x11, a, &all)
        .member("helper", 0x12, a, &menus)
        .build()
        .await
        .unwrap();
    let tenant = app.default_tenant();
    let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
    let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
    OrgTree::insert(&write, tenant.id(), a, root, 8).await.unwrap();
    OrgTree::insert(&write, tenant.id(), b, root, 8).await.unwrap();
    write.commit().await.unwrap();
    (app, [root, a, b])
}

#[tokio::test]
async fn chi_nhanh_nao_chi_thay_hang_cua_minh_va_nut_tren() {
    TestDatabase::run(async |test| {
        let (app, [root, a, b]) = branches(test).await;
        let sites = json!({"a": {"org_id": a.as_uuid()}, "b": {"org_id": b.as_uuid()}}).to_string();
        setting(&app, "content.sites", &sites).await;
        let shared = on_sale(&app, product("Chung", Some(root))).await;
        let of_a = on_sale(&app, product("Hang A", Some(a))).await;
        let of_b = on_sale(&app, product("Hang B", Some(b))).await;
        let draft_b = id_of(&cat(&app, "POST", "/products", product("Nhap B", Some(b))).await);
        let draft_root =
            id_of(&cat(&app, "POST", "/products", product("Nhap goc", Some(root))).await);
        let draft_a = id_of(&cat(&app, "POST", "/products", product("Nhap A", Some(a))).await);

        let body =
            json!({"name": "A", "location": "header", "locale": "vi", "org_id": a.as_uuid()});
        let menu = id_of(&ok_as(&app, "ada", "POST", "/api/v1/menus", body).await);
        let items = format!("/api/v1/menus/{menu}/items");
        let choose = async |who: &str, id: &str| {
            let (status, answer) = send(&app, who, "POST", &items, points_to("product", id)).await;
            if status == StatusCode::CREATED {
                return "được".to_owned();
            }
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
            // Câu trả lời không phân biệt "không có" với "không được xem".
            assert_eq!(problem_fields(&answer), [("catalog".to_owned(), "not_found".to_owned())]);
            answer["errors"][0]["detail"].as_str().unwrap().replace(id, "")
        };
        let missing = choose("ada", &Uuid::now_v7().to_string()).await;
        for (who, id, allowed) in [
            // Hàng nhánh khác: kể cả người của cả khách cũng không đặt vào menu của A được.
            ("ada", &of_b, false),
            ("north", &of_b, false),
            ("helper", &of_b, false),
            ("north", &draft_b, false),
            // Của nút trên: đang bán thì ai cũng xem được rồi; bản nháp thì phải đọc được ở nút đó.
            ("north", &shared, true),
            ("helper", &shared, true),
            ("north", &draft_root, false),
            ("ada", &draft_root, true),
            // Của A: `helper` không có quyền ở `catalog` nên chỉ chọn được thứ website đang hiện.
            ("north", &draft_a, true),
            ("helper", &draft_a, false),
            ("helper", &of_a, true),
        ] {
            let answer = choose(who, id).await;
            assert_eq!(answer == "được", allowed, "{who} {id}: {answer}");
            assert!(allowed || answer == missing, "{answer}");
        }

        // Hàng chung bị ẩn vì pháp lý chỉ ở A: website A thôi hiện nó nên `helper` không chọn được nữa.
        let order = json!({"source": "complaint", "reason": "intellectual_property", "basis": "Điều 129", "org_id": a.as_uuid()});
        cat(&app, "POST", &format!("/products/{shared}/restrictions"), order).await;
        assert_eq!(choose("helper", &shared).await, missing);
        assert!(!website(&app, "&site=a").await.to_string().contains(&shared));

        // Menu của cả khách trỏ tới hàng của B (đặt từ lúc hàng còn ở gốc, hay sửa tay): website A không hiện, website B hiện.
        let whole =
            json!({"name": "Gốc", "location": "header", "locale": "vi", "org_id": root.as_uuid()});
        let whole = id_of(&ok_as(&app, "ada", "POST", "/api/v1/menus", whole).await);
        add(&app, &whole, points_to("product", &shared)).await;
        let write = app.default_tenant().db().begin_write().await.unwrap();
        let item = crate::entity::Item::CATALOG_ID;
        let of_whole = crate::entity::Item::MENU_ID.eq(Uuid::parse_str(&whole).unwrap());
        let update = write.update::<crate::entity::Item>().filter(of_whole);
        update.set(item, Some(Uuid::parse_str(&of_b).unwrap())).exec().await.unwrap();
        write.commit().await.unwrap();
        ok_as(&app, "ada", "DELETE", &format!("/api/v1/menus/{menu}"), Value::Null).await;
        let at_a = website(&app, "&site=a").await;
        assert_eq!(at_a["items"], json!([]), "{at_a}");
        assert_eq!(links(&website(&app, "&site=b").await), ["Hang B /san-pham/hang-b"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_cai_catalog_thi_menus_van_chay() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (menu, version) = header_menu(&app).await;
        let item = points_to("product", &Uuid::now_v7().to_string());
        let answer = add_item(&app, &menu, "*", item).await;
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let answer = answer.json();
        assert_eq!(problem_fields(&answer), [("catalog".to_owned(), "unsupported".to_owned())]);
        // Mục có từ lúc còn `catalog`: website bỏ qua, trang quản trị vẫn đọc được.
        let (item, _) = add_url(&app, &menu, &version, "Cũ", None).await;
        add_url(&app, &menu, "*", "Còn", None).await;
        let write = app.default_tenant().db().begin_write().await.unwrap();
        let of_item = crate::entity::Item::ID.eq(Uuid::parse_str(&item).unwrap());
        write
            .update::<crate::entity::Item>()
            .filter(of_item)
            .set(crate::entity::Item::URL, None::<String>)
            .set(crate::entity::Item::CATALOG_KIND, Some("product".to_owned()))
            .set(crate::entity::Item::CATALOG_ID, Some(Uuid::now_v7()))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(shape(&website(&app, "").await["items"]), "Còn");
        assert_eq!(read_menu(&app, &menu).await["items"][0]["catalog"]["kind"], "product");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dich_sai_bi_tu_choi_va_mcp_cung_luat() {
    TestDatabase::run(async |test| {
        let app = shop(test, "0").await;
        let pan = on_sale(&app, product("Chảo", None)).await;
        let menu = menu_in(&app, "vi").await;
        let uri = format!("/api/v1/menus/{menu}/items");
        let target = json!({"kind": "product", "id": pan});
        for (body, field, code) in [
            (json!({"label": "", "catalog": {"kind": "trang", "id": pan}}), "catalog.kind", "choice"),
            (json!({"label": "", "catalog": {"kind": "brand", "id": pan}}), "catalog", "not_found"),
            (json!({"label": "x", "url": "/x", "catalog": target}), "catalog", "exclusive"),
            (json!({"label": "", "auto_children": 3, "catalog": target}), "auto_children", "unsupported"),
        ] {
            let (status, answer) = send(&app, "ada", "POST", &uri, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
            assert_eq!(problem_fields(&answer), [(field.to_owned(), code.to_owned())], "{answer}");
        }
        // Tool MCP: cùng service, cùng lỗi.
        let ada = app.mcp("ada").await.unwrap();
        let call = async |name: &str, args: Value| {
            let answer = ada.call_tool(tool(name, args)).await.unwrap();
            (answer.is_error == Some(true), answer.structured_content.unwrap_or(Value::Null))
        };
        let item = |catalog: Value| json!({"id": menu, "version": "*", "catalog": catalog});
        for (catalog, code) in [
            (json!("x"), "invalid"),
            (json!({"kind": "product", "id": pan, "them": 1}), "invalid"),
            (json!({"kind": "product", "id": Uuid::now_v7()}), "not_found"),
        ] {
            let (error, answer) = call("menus.add_menu_item", item(catalog)).await;
            assert!(error, "{answer}");
            assert_eq!(problem_fields(&answer), [("catalog".to_owned(), code.to_owned())]);
        }
        let (error, made) = call("menus.add_menu_item", item(target.clone())).await;
        assert!(!error, "{made}");
        assert_eq!(made["data"]["catalog"], target);
        assert_eq!(links(&website(&app, "").await), ["Chảo /san-pham/chao"]);
        let to_link = json!({"id": menu, "version": "*", "item_id": made["data"]["id"], "label": "A", "url": "/a"});
        let (error, now) = call("menus.update_menu_item", to_link).await;
        assert!(!error, "{now}");
        assert_eq!(now["data"]["catalog"], Value::Null);
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Bộ nhớ đệm: thứ được trỏ tới đổi thì event xoá, giao lại event không hỏng gì; bộ sưu tập hết giờ thì mất đúng giờ, không chờ event.
#[tokio::test]
async fn bo_nho_dem_theo_event_va_theo_gio() {
    TestDatabase::run(async |test| {
        let app = shop(test, "3600").await;
        let pan = on_sale(&app, product("Chảo", None)).await;
        let menu = menu_in(&app, "vi").await;
        add(&app, &menu, points_to("product", &pan)).await;
        deliver(&app).await;
        assert_eq!(links(&website(&app, "").await), ["Chảo /san-pham/chao"]);
        setting(&app, "catalog.product_prefix", "/hang").await;
        assert_eq!(links(&website(&app, "").await), ["Chảo /san-pham/chao"], "chưa giao event");
        deliver(&app).await;
        assert_eq!(links(&website(&app, "").await), ["Chảo /hang/chao"]);
        cat(&app, "POST", &format!("/products/{pan}/stop-selling"), Value::Null).await;
        deliver(&app).await;
        assert_eq!(website(&app, "").await["items"], json!([]));
        // Trang của `content` cũng vậy.
        let page = create_published_entry(&app, "Giới thiệu").await;
        add(&app, &menu, json!({"label": "", "entry_id": page})).await;
        assert_eq!(links(&website(&app, "").await), ["Giới thiệu /gioi-thieu"]);
        let uri = format!("/api/v1/content/entries/{page}/unpublish");
        ok_as(&app, "ada", "POST", &uri, Value::Null).await;
        deliver(&app).await;
        assert_eq!(website(&app, "").await["items"], json!([]));

        let ends = Timestamp::now() + Duration::from_secs(60);
        let set = json!({"translations": both("Chớp nhoáng", "Flash"), "ends_at": ends});
        let set = id_of(&cat(&app, "POST", "/collections", set).await);
        add(&app, &menu, points_to("collection", &set)).await;
        deliver(&app).await;
        assert_eq!(links(&website(&app, "").await), ["Chớp nhoáng /bo-suu-tap/chop-nhoang"]);
        app.clock().advance(Duration::from_secs(61));
        assert_eq!(website(&app, "").await["items"], json!([]), "hết giờ mà cache còn giữ");
    })
    .await
    .unwrap();
}

/// Hai website cùng một nút, khác tiền tố của `catalog`: bộ nhớ đệm không trả địa chỉ của website này cho website kia. Mục đang bị giấu có
/// badge hẹn giờ: hạn cache không nói ra giờ đó.
#[tokio::test]
async fn bo_nho_dem_theo_website_va_khong_lo_gio() {
    TestDatabase::run(async |test| {
        let app = shop(test, "3600").await;
        let root = autoxide_kernel::tenancy::root_of(app.default_tenant().id()).as_uuid();
        let sites = json!({"a": {"org_id": root}, "b": {"org_id": root}}).to_string();
        setting(&app, "content.sites", &sites).await;
        setting(&app, "catalog.sites", r#"{"a": {"product_prefix": "/p"}}"#).await;
        let pan = on_sale(&app, product("Chảo", None)).await;
        let draft = id_of(&cat(&app, "POST", "/products", product("Mật", None)).await);
        let menu = menu_in(&app, "vi").await;
        add(&app, &menu, points_to("product", &pan)).await;
        let mut secret = points_to("product", &draft);
        let soon = Timestamp::now() + Duration::from_secs(20);
        secret["badge"] = json!({"text": "Mới", "tone": "new", "from": soon});
        add(&app, &menu, secret).await;
        for _ in 0..2 {
            assert_eq!(links(&website(&app, "&site=a").await), ["Chảo /p/chao"]);
            assert_eq!(links(&website(&app, "&site=b").await), ["Chảo /san-pham/chao"]);
        }
        let answer = app.get("/api/v1/menus/public/header?locale=vi").send().await.unwrap();
        assert!(
            answer.header("cache-control").contains("s-maxage=60"),
            "hạn cache lộ giờ của mục đang giấu"
        );
    })
    .await
    .unwrap();
}

/// Tách một nhánh rồi gộp về: mục đi theo menu, trỏ đúng hàng đi cùng; hàng của nút trên ở lại thì mục khuất, gộp về thì hiện lại.
#[tokio::test]
async fn tach_gop_khach() {
    TestDatabase::run(async |test| {
        let boss =
            || Principal::new(Uuid::from_u128(ADA), everything().into_iter().map(str::to_owned));
        let app = TestApp::builder(test)
            .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", "0")
            .setting("APP_CATALOG_LAW_PACK", "none")
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .module(crate::module())
            .module(::catalog::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let north = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let own = on_sale(&app, product("Cua nhanh", Some(north))).await;
        let shared = on_sale(&app, product("Cua goc", Some(root))).await;
        let menu =
            json!({"name": "Bắc", "location": "header", "locale": "vi", "org_id": north.as_uuid()});
        let menu = id_of(&ok_as(&app, "ada", "POST", "/api/v1/menus", menu).await);
        for id in [&own, &shared] {
            add(&app, &menu, points_to("product", id)).await;
        }
        let before = read_menu(&app, &menu).await;

        let moved = app.split_tenant("acme", north, "acme-north", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(moved.id()));
        let shown = async |who: &str, query: &str| {
            let uri = format!("/api/v1/menus/public/header?locale=vi{query}");
            links(&ok_as(&app, who, "GET", &uri, Value::Null).await)
        };
        assert_eq!(read_menu_as(&app, "north", &menu).await, before, "đích giữ nguyên ID");
        assert_eq!(shown("north", "").await, ["Cua nhanh /san-pham/cua-nhanh"]);

        app.merge_tenant("acme-north", "acme", root).await.unwrap();
        assert_eq!(read_menu(&app, &menu).await, before);
        let sites = json!({"bac": {"org_id": north.as_uuid()}}).to_string();
        setting(&app, "content.sites", &sites).await;
        let all = ["Cua nhanh /san-pham/cua-nhanh", "Cua goc /san-pham/cua-goc"];
        assert_eq!(shown("ada", "&site=bac").await, all);
    })
    .await
    .unwrap();
}
