//! Cách ly: khách khác, nhánh khác, website khác.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{branch_leak_check, cursor_leak_check, leak_check};
use uuid::Uuid;

use super::*;
use crate::tests::{ALL, Tree, ok_as, public_names};

const MARKER: &str = "bi-mat";

fn at(mut body: Value, org: OrgId) -> Value {
    body["org_id"] = json!(org.as_uuid());
    body
}

#[tokio::test]
async fn khach_khac() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant("b")
            .tenant("c")
            .user_in("a", "ada", 1, &ALL)
            .user_in("b", "bea", 2, &ALL)
            .user_in("c", "cee", 3, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let color = attribute(&app, choice(MARKER, &[MARKER])).await;
        attribute(&app, choice(&format!("{MARKER} hai"), &[])).await;
        let made = on_sale(&app, "ada", simple(MARKER, "A")).await;
        let product = format!("/products/{}", id(&made));
        let made = set(&app, &product, json!({(MARKER): MARKER})).await;
        let uri = format!("/attributes/{}", id(&color));
        // Trước khi khách B có dữ liệu cùng tên.
        let ids = [("id", id(&color))];
        let (leaks, tried) = cursor_leak_check(&app, "ada", "bea", MARKER, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        assert!(tried >= 1);
        for who in ["bea", "cee"] {
            for value in [&color, &made] {
                let leaks = leak_check(&app, who, MARKER, &[("id", id(value))]).await.unwrap();
                assert_eq!(leaks, Vec::<String>::new());
            }
            for (method, target, body) in [
                ("GET", uri.clone(), None),
                ("PATCH", uri.clone(), Some(json!({"visible": false}))),
                ("DELETE", uri.clone(), None),
                (
                    "PATCH",
                    format!("{product}/attributes"),
                    Some(json!({"values": {(MARKER): MARKER}})),
                ),
            ] {
                let (status, answer) = send(&app, who, method, &target, "*", body).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{who} {method} {target}: {answer}");
            }
            // Cùng mã thì tạo được; ID thuộc tính của khách kia không gắn được vào sản phẩm của mình.
            let own = ok_as(&app, who, "POST", "/products", Some(simple("Riêng", "A"))).await;
            let target = format!("/products/{}/attributes", id(&own));
            let foreign = json!({"values": {(id(&color)): MARKER}});
            let (status, _) = send(&app, who, "PATCH", &target, "*", Some(foreign)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            ok_as(&app, who, "POST", "/attributes", Some(choice(MARKER, &["Riêng"]))).await;
        }
        assert_eq!(ok(&app, "GET", &uri, None).await, color);
    })
    .await
    .unwrap();
}

/// `north` mọi quyền ở nhánh A, `south` ở nhánh B, `reader` chỉ đọc nhánh A.
#[tokio::test]
async fn nhanh_khac_va_website_khac() {
    TestDatabase::run(async |test| {
        let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
        let grants: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let mut ada = ALL.to_vec();
        ada.push("kernel.settings.manage");
        let app = TestApp::builder(test)
            .user("ada", 1, &ada)
            .member("north", 2, tree.a, &grants)
            .member("south", 3, tree.b, &grants)
            .member("reader", 4, tree.a, &[("catalog.read", Scope::Subtree)])
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let shared = attribute(&app, at(choice("Màu", &["Đỏ", "Xanh"]), tree.root)).await;
        // Không nêu nút: nút duy nhất họ quản lý. Mã của nút trên không khai lại được, mã của nhánh kia thì được.
        let own = ok_as(&app, "north", "POST", "/attributes", Some(choice(MARKER, &["Một"]))).await;
        assert_eq!(own["org_id"], tree.a.to_string());
        let (status, answer) =
            send(&app, "north", "POST", "/attributes", "*", Some(choice("Màu", &[]))).await;
        assert_eq!(
            (status.as_u16(), &answer["code"]),
            (409, &json!("catalog.attribute_code_taken"))
        );
        let theirs =
            ok_as(&app, "south", "POST", "/attributes", Some(choice("Riêng B", &["Hai"]))).await;
        let leaks = branch_leak_check(&app, "south", MARKER, &[("id", id(&own))]).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        let uri = format!("/attributes/{}", id(&own));
        for (method, body) in [("PATCH", Some(json!({"sort_order": 1}))), ("DELETE", None)] {
            assert_eq!(
                send(&app, "south", method, &uri, "*", body.clone()).await.0,
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                send(&app, "reader", method, &uri, "*", body).await.0,
                StatusCode::FORBIDDEN
            );
        }
        // Người của nhánh không quản lý được thuộc tính chung, nhưng thấy nó khi hỏi "dùng được ở nút của tôi".
        let common = format!("/attributes/{}", id(&shared));
        assert_eq!(
            send(&app, "north", "PATCH", &common, "*", Some(json!({"sort_order": 1}))).await.0,
            StatusCode::NOT_FOUND
        );
        let codes = async |who: &str, query: &str| -> Vec<Value> {
            let list = ok_as(&app, who, "GET", &format!("/attributes{query}"), None).await;
            list.as_array().unwrap().iter().map(|one| one["code"].clone()).collect()
        };
        assert_eq!(codes("north", "").await, [MARKER]);
        assert_eq!(codes("north", &format!("?usable_in={}", tree.a)).await, ["mau", MARKER]);
        assert_eq!(codes("north", &format!("?usable_in={}", tree.a1)).await, ["mau", MARKER]);
        for org in [tree.b, tree.root] {
            let (status, _) =
                send(&app, "north", "GET", &format!("/attributes?usable_in={org}"), "*", None)
                    .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }

        // Sản phẩm chỉ nhận thuộc tính của nút mình và nút trên, nêu bằng mã hay ID đều vậy, kể cả người thấy cả khách.
        let made = on_sale(&app, "north", shirt("Áo A", &[("do", "s", 1000)])).await;
        let target = format!("/products/{}/attributes", id(&made));
        for who in ["north", "ada"] {
            for key in ["rieng-b".to_owned(), id(&theirs)] {
                let (status, answer) =
                    send(&app, who, "PATCH", &target, "*", Some(json!({"values": {(key): "hai"}})))
                        .await;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{who}: {answer}");
            }
        }
        let values = json!({"values": {(MARKER): "mot"}});
        assert_eq!(
            send(&app, "reader", "PATCH", &target, "*", Some(values.clone())).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&app, "south", "PATCH", &target, "*", Some(values.clone())).await.0,
            StatusCode::NOT_FOUND
        );
        ok_as(&app, "north", "PATCH", &target, Some(values)).await;
        on_sale(&app, "south", shirt("Áo B", &[("do", "s", 1000), ("xanh", "s", 1000)])).await;

        let sites = json!({"a": {"org_id": tree.a.as_uuid()}, "b": {"org_id": tree.b.as_uuid()}})
            .to_string();
        let put = app
            .put("/api/v1/kernel/settings/content.sites")
            .token("ada")
            .json(json!({"value": sites}));
        assert_eq!(put.send().await.unwrap().status_code(), StatusCode::OK);
        let (a, b) = (filters(&app, "&site=a").await, filters(&app, "&site=b").await);
        assert_eq!(
            (counted(&a, "mau"), counted(&a, MARKER)),
            (vec!["do=1".to_owned()], vec!["mot=1".to_owned()])
        );
        assert_eq!(
            (counted(&b, "mau"), counted(&b, MARKER)),
            (vec!["do=1".to_owned(), "xanh=1".to_owned()], Vec::new())
        );
        assert!(!b.to_string().contains(MARKER), "{b}");
        // Lọc theo thuộc tính của nhánh kia báo như không có.
        let (_, foreign) =
            public(&app, &format!("/products?locale=vi&site=b&attributes={MARKER}:mot")).await;
        let (_, unknown) = public(&app, "/products?locale=vi&site=b&attributes=khong-co:mot").await;
        assert_eq!(problems(&foreign), ["attributes:not_found"]);
        assert_eq!(foreign["errors"], unknown["errors"]);
        assert_eq!(
            public_names(&app, "/products?locale=vi&site=b&attributes=mau:do").await,
            ["Áo B"]
        );
    })
    .await
    .unwrap();
}
