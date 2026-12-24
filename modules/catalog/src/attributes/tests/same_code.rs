//! Nhiều thứ cùng một mã: định nghĩa ở hai nút (một nội bộ, một công khai; khác kiểu), tuỳ chọn trùng mã với thuộc tính. Và chỉ mục lọc còn
//! khớp sau khi tách / gộp, sau khi khôi phục cùng lúc với xoá thuộc tính.

use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use uuid::Uuid;

use super::*;
use crate::attributes::entity::Facet;
use crate::tests::{ALL, Tree, ok_as, public_names};

fn at(mut body: Value, org: OrgId) -> Value {
    body["org_id"] = json!(org.as_uuid());
    body
}

fn sorted(mut body: Value, sort_order: i32) -> Value {
    body["sort_order"] = json!(sort_order);
    body
}

fn number(code: &str, open: bool) -> Value {
    json!({"kind": "number", "code": code, "names": {"vi": code}, "visible": open, "filterable": open})
}

/// `ada` mọi quyền cả khách; website `a`, `b` của hai nhánh.
async fn world(test: &TestDatabase) -> (TestApp, Tree) {
    let mut ada = ALL.to_vec();
    ada.push("kernel.settings.manage");
    let app = TestApp::builder(test)
        .user("ada", 1, &ada)
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tree = Tree::planned(OrgId::from_uuid(Uuid::nil())).plant(&app, None).await;
    let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}});
    let put = app.put("/api/v1/kernel/settings/content.sites").token("ada");
    let answer = put.json(json!({"value": sites.to_string()})).send().await.unwrap();
    assert!(answer.status_code().is_success());
    (app, tree)
}

async fn sell(app: &TestApp, body: Value, values: Value) -> String {
    let uri = format!("/products/{}", id(&on_sale(app, "ada", body).await));
    set(app, &uri, values).await;
    uri
}

/// Thuộc tính nội bộ của nhánh A không lộ giá trị khi nút khác khai công khai cùng mã.
#[tokio::test]
async fn noi_bo_va_cong_khai() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        attribute(&app, at(number("diem", false), tree.a)).await;
        sell(&app, at(simple("Hàng A", "A"), tree.a), json!({"diem": 7.25})).await;
        attribute(&app, at(number("diem", true), tree.b)).await;
        sell(&app, at(simple("Hàng B", "B"), tree.b), json!({"diem": 1})).await;
        attribute(&app, at(number("diem", true), tree.root)).await;
        assert_eq!(filters(&app, "&site=a").await["attributes"], json!([]));
        for site in ["", "&site=b"] {
            let found = filters(&app, site).await;
            let one = &found["attributes"][0];
            assert_eq!((&one["min"], &one["max"]), (&json!(1.0), &json!(1.0)), "{site}: {found}");
        }
        for (query, seen) in
            [("&site=a&attributes=diem:..100", vec![]), ("&attributes=diem:..100", vec!["Hàng B"])]
        {
            assert_eq!(
                public_names(&app, &format!("/products?locale=vi{query}")).await,
                seen,
                "{query}"
            );
        }
    })
    .await
    .unwrap();
}

/// Hai nhánh khai một mã khác kiểu: danh sách và bộ đếm hiểu như nhau. Cùng kiểu thì gộp lựa chọn.
#[tokio::test]
async fn hai_nhanh_cung_ma() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        attribute(&app, at(sorted(choice("Nặng", &["Nhẹ"]), 5), tree.a)).await;
        attribute(&app, at(number("nang", true), tree.b)).await;
        attribute(&app, at(sorted(choice("Vải", &["Lụa"]), 6), tree.a)).await;
        attribute(&app, at(sorted(choice("Vải", &["Len"]), 7), tree.b)).await;
        sell(&app, at(simple("Hàng A", "A"), tree.a), json!({"nang": "nhe", "vai": "lua"})).await;
        sell(&app, at(simple("Hàng B", "B"), tree.b), json!({"nang": 3, "vai": "len"})).await;
        let all = filters(&app, "").await;
        assert_eq!(
            (&all["attributes"][0]["kind"], &all["attributes"][0]["max"]),
            (&json!("number"), &json!(3.0)),
            "{all}"
        );
        assert_eq!(counted(&all, "vai"), ["lua=1", "len=1"]);
        assert_eq!(filters(&app, "&attributes=nang:2..5").await["total"], 1);
        assert_eq!(
            public_names(&app, "/products?locale=vi&attributes=nang:2..5").await,
            ["Hàng B"]
        );
        assert_eq!(counted(&filters(&app, "&site=a").await, "nang"), ["nhe=1"]);
    })
    .await
    .unwrap();
}

/// Đơn vị thiếu một bản dịch vẫn là một đơn vị; kg với g thì không gộp.
#[tokio::test]
async fn cung_don_vi_moi_gop() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let unit = |units: Value, sort_order: i32, org: OrgId| {
            let mut body = number("nang", true);
            body["units"] = units;
            at(sorted(body, sort_order), org)
        };
        attribute(&app, unit(json!({"vi": "kg"}), 0, tree.a)).await;
        attribute(&app, unit(json!({"vi": "kg", "en": "kg"}), 1, tree.b)).await;
        attribute(&app, unit(json!({"vi": "g"}), 2, tree.root)).await;
        for (sku, org, value) in [("A", tree.a, 1), ("B", tree.b, 9), ("G", tree.root, 500)] {
            sell(&app, at(simple(sku, sku), org), json!({"nang": value})).await;
        }
        let all = filters(&app, "").await;
        let one = &all["attributes"][0];
        assert_eq!((&one["min"], &one["max"]), (&json!(1.0), &json!(9.0)), "{all}");
    })
    .await
    .unwrap();
}

/// Rất nhiều nhánh khai cùng một mã: mã khác vẫn có chỗ trong bộ lọc.
#[tokio::test]
async fn nhieu_nhanh_khong_chiem_cho() {
    TestDatabase::run(async |test| {
        let (app, tree) = world(test).await;
        let tenant = app.default_tenant();
        let units: Vec<OrgId> = (0..35).map(|_| OrgId::from_uuid(Uuid::now_v7())).collect();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        for unit in &units {
            OrgTree::insert(&write, tenant.id(), *unit, tree.root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        for unit in &units {
            attribute(&app, at(choice("Màu", &["Đỏ"]), *unit)).await;
        }
        attribute(&app, at(sorted(choice("Cỡ", &["S"]), 1), tree.root)).await;
        on_sale(&app, "ada", at(shirt("Áo", &[("do", "s", 1000)]), units[0])).await;
        // Hơn mười nhánh, mỗi nhánh một sản phẩm: đếm đủ, danh sách ra đủ.
        for (number, unit) in units.iter().take(12).enumerate() {
            attribute(&app, at(sorted(choice("Vải", &["Lụa"]), 2), *unit)).await;
            let body = simple(&format!("Hàng {number}"), &format!("H{number}"));
            sell(&app, at(body, *unit), json!({"vai": "lua"})).await;
        }
        let silk = public_names(&app, "/products?locale=vi&attributes=vai:lua").await;
        assert_eq!(silk.len(), 12);
        assert_eq!(counted(&filters(&app, "").await, "vai"), ["lua=12"]);
        let all = filters(&app, "").await;
        assert_eq!(
            (counted(&all, "mau"), counted(&all, "co")),
            (vec!["do=1".to_owned()], vec!["s=1".to_owned()])
        );
    })
    .await
    .unwrap();
}

/// Tuỳ chọn trùng mã với thuộc tính số không chen vào khoảng số; trùng mã với thuộc tính lựa chọn thì tuỳ chọn thắng giá trị chung của sản
/// phẩm, giá trị riêng của biến thể thì cộng thêm.
#[tokio::test]
async fn tuy_chon_trung_ma() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        attribute(&app, number("co", true)).await;
        let mut color = choice("Màu", &["Đỏ", "Xanh", "Tím"]);
        color["kind"] = json!("choices");
        attribute(&app, color).await;
        sell(&app, simple("Nồi", "N"), json!({"co": 28})).await;
        let made =
            on_sale(&app, "ada", shirt("Áo", &[("do", "s", 1000), ("xanh", "1", 1000)])).await;
        let uri = format!("/products/{}", id(&made));
        let all = filters(&app, "").await;
        assert_eq!(
            (&all["attributes"][0]["min"], &all["attributes"][0]["max"]),
            (&json!(28.0), &json!(28.0)),
            "{all}"
        );
        let names = async |attributes: &str| {
            public_names(&app, &format!("/products?locale=vi&attributes={attributes}")).await
        };
        assert_eq!(names("co:..30").await, ["Nồi"]);
        // Biến thể đỏ có cỡ 5, biến thể xanh có cỡ 9.
        set(&app, &uri, json!({"mau": ["do", "xanh"]})).await;
        let red = made["variants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|one| one["options"]["mau"] == "do")
            .unwrap();
        let red = format!("{uri}/variants/{}", id(red));
        set(&app, &uri, json!({"co": 9})).await;
        set(&app, &red, json!({"co": 5})).await;
        assert_eq!(names("mau:do;co:5").await, ["Áo"]);
        assert_eq!(names("mau:xanh;co:5").await, Vec::<String>::new());
        set(&app, &red, json!({"mau": ["tim"]})).await;
        assert_eq!(names("mau:tim;co:5").await, ["Áo"]);
        assert_eq!(names("mau:do;co:5").await, ["Áo"]);
    })
    .await
    .unwrap();
}

/// Thuộc tính ở nút trên được chép sang khi tách: lọc được ngay ở khách mới, sửa sản phẩm ở đó rồi gộp về thì vẫn lọc đúng.
#[tokio::test]
async fn chi_muc_qua_tach_va_gop() {
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(7), ALL.map(str::to_owned));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(acme.id())).plant(&app, Some("acme")).await;
        attribute(&app, at(choice("Chất liệu", &["Lụa"]), tree.root)).await;
        let edited =
            sell(&app, at(simple("Áo 1", "A1"), tree.a), json!({"chat-lieu": "lua"})).await;
        sell(&app, at(simple("Áo 2", "A2"), tree.a), json!({"chat-lieu": "lua"})).await;
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        let dispatcher = app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
        let shown = async |tenant: &str| {
            let get = app.get("/api/v1/catalog/public/product-filters?locale=vi");
            let answer = get.header("autoxide-tenant", tenant).send().await.unwrap();
            counted(&answer.json()["data"], "chat-lieu")
        };
        ok_as(&app, "north", "POST", "/attributes", Some(choice("Kiểu", &["Lụa"]))).await;
        assert_eq!(
            (shown("acme-a").await, shown("acme").await),
            (vec!["lua=2".to_owned()], vec![])
        );
        let values = json!({"values": {"kieu": "lua"}});
        let now =
            ok_as(&app, "north", "PATCH", &format!("{edited}/attributes"), Some(values)).await;
        assert_eq!(super::values(&now), json!({"chat-lieu": "lua", "kieu": "lua"}));
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        assert_eq!(shown("acme").await, ["lua=2"]);
    })
    .await
    .unwrap();
}

/// Khôi phục sản phẩm cùng lúc với xoá thuộc tính nó có: xoá được thì không còn dòng chỉ mục nào của thuộc tính đó.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn khoi_phuc_cung_luc_voi_xoa_thuoc_tinh() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        for round in 0..12 {
            let made = attribute(&app, choice(&format!("M{round}"), &["Một"])).await;
            let code = made["code"].as_str().unwrap().to_owned();
            let uri = sell_draft(&app, round, &code).await;
            ok(&app, "DELETE", &uri, None).await;
            let (restore, target) =
                (format!("/trash{uri}/restore"), format!("/attributes/{}", id(&made)));
            let (restored, deleted) =
                tokio::join!(send(&app, "ada", "POST", &restore, "*", None), async {
                    tokio::time::sleep(Duration::from_micros(round * 500)).await;
                    send(&app, "ada", "DELETE", &target, "*", None).await
                });
            assert!(restored.0.is_success(), "{}", restored.1);
            let tenant = app.default_tenant();
            let read = tenant.db().read_latest();
            let rows = read.find::<Facet>().filter(Facet::CODE.eq(code)).count().await.unwrap();
            let left = ok(&app, "GET", &uri, None).await["attributes"].as_array().unwrap().len();
            let expected = if deleted.0.is_success() { 0 } else { 1 };
            assert_eq!((rows, left), (expected, expected as usize), "vòng {round}: {}", deleted.1);
        }
    })
    .await
    .unwrap();
}

async fn sell_draft(app: &TestApp, round: u64, code: &str) -> String {
    let body = simple(&format!("H{round}"), &format!("S{round}"));
    let uri = format!("/products/{}", id(&ok(app, "POST", "/products", Some(body)).await));
    set(app, &uri, json!({(code): "mot"})).await;
    uri
}
