//! Lệnh ẩn trên danh mục dùng chung, đặt ở mọi độ sâu của cây tổ chức: ẩn đúng ở website của nút đặt lệnh và các nút dưới nó; đặt ở nút của chính
//! danh mục thì ẩn ở mọi website.

use std::collections::BTreeMap;

use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::*;
use crate::restrictions::Hidden;
use crate::tests::whole::{acme, at, category_at, page, settle};
use crate::tests::{id, ok, on_sale, simple};

/// Các nút từ nút đó lên gốc.
type Paths = [(&'static str, &'static [&'static str])];

const PATHS: &Paths = &[
    ("gốc", &["gốc"]),
    ("P", &["P", "gốc"]),
    ("A", &["A", "P", "gốc"]),
    ("A1", &["A1", "A", "P", "gốc"]),
    ("B", &["B", "gốc"]),
];

#[tokio::test]
async fn lenh_an_o_moi_do_sau() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        let tenant = app.tenant("acme").await.unwrap();
        // Nút P giữa gốc và A.
        let above = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::insert(&write, tenant.id(), above, tree.root, 8).await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a, above, 8).await.unwrap();
        write.commit().await.unwrap();
        let units = BTreeMap::from([
            ("gốc", tree.root),
            ("P", above),
            ("A", tree.a),
            ("A1", tree.a1),
            ("B", tree.b),
        ]);
        let mut made = Vec::new();
        for (home, orders) in [
            ("gốc", &["", "gốc", "P", "A", "A1", "B"][..]),
            ("P", &["", "P", "A", "A1"]),
            ("A", &["", "A", "A1"]),
        ] {
            for order in orders {
                let name = format!("{home}@{order}");
                let shelf = category_at(&app, "ada", &name, units[home].as_uuid(), None).await;
                if !order.is_empty() {
                    let body = at(complaint(), units[order]);
                    restrict(&app, &format!("/categories/{shelf}"), body).await;
                }
                made.push((home, *order, shelf.parse::<Uuid>().unwrap()));
            }
        }
        let wrong = async |paths: &Paths| {
            let read = tenant.db().read_latest();
            let mut wrong = Vec::new();
            for (unit, path) in paths {
                let chain =
                    crate::scope::chain(&read, &tenant, units[unit].as_uuid()).await.unwrap();
                let hidden = Hidden::at(&read, Some(&chain)).await.unwrap();
                for (home, order, shelf) in &made {
                    let expected = order == home || path.contains(order);
                    if hidden.category(*shelf) != expected {
                        wrong.push(format!("website {unit}, {home}@{order}: phải ẩn = {expected}"));
                    }
                }
            }
            wrong
        };
        assert_eq!(wrong(PATHS).await, Vec::<String>::new());
        // A dời sang dưới B: lệnh của A đi theo nó, từ nay theo lệnh của B, thôi theo lệnh của P.
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, tenant.id(), tree.a, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        settle(&app).await;
        let moved: &Paths = &[
            ("P", &["P", "gốc"]),
            ("A", &["A", "B", "gốc"]),
            ("A1", &["A1", "A", "B", "gốc"]),
            ("B", &["B", "gốc"]),
        ];
        assert_eq!(wrong(moved).await, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Lệnh ở nút giữa, nhìn từ trang công khai: website dưới nó 451, website nhánh khác vẫn mở; còn một lệnh chưa gỡ thì còn ẩn.
#[tokio::test]
async fn lenh_o_nut_giua() {
    TestDatabase::run(async |test| {
        let (app, tree) = acme(test).await;
        tree.websites(&app, "ada").await;
        let shelf = category_at(&app, "ada", "Kệ", tree.root.as_uuid(), None).await;
        let mut body = at(simple("Hàng", "HA"), tree.a1);
        body["category_ids"] = json!([shelf]);
        on_sale(&app, "ada", body).await;
        let uri = format!("/categories/{shelf}");
        let seen = async || {
            let mut all = Vec::new();
            for site in ["", "&site=a", "&site=a1", "&site=b"] {
                all.push(page(&app, "acme", &format!("/categories/ke?locale=vi{site}")).await.0);
            }
            all
        };
        let first = restrict(&app, &uri, at(complaint(), tree.a)).await;
        let second = restrict(&app, &uri, at(complaint(), tree.a)).await;
        settle(&app).await;
        assert_eq!(seen().await, [200, 451, 451, 200]);
        lift(&app, &first).await;
        assert_eq!(seen().await, [200, 451, 451, 200]);
        let active = ok(&app, "GET", "/restrictions?active=true", None).await;
        let active: Vec<String> = active.as_array().unwrap().iter().map(id).collect();
        assert_eq!(active, [id(&second["restriction"])]);
        lift(&app, &second).await;
        assert_eq!(seen().await, [200; 4]);
    })
    .await
    .unwrap();
}
