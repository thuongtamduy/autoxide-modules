//! Ai thấy gì: cách ly khách, chi nhánh, và người không có quyền đọc hàng.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::{branch_leak_check, leak_check};

use super::*;

#[tokio::test]
async fn khong_doc_duoc_hang_thi_khong_thay_muc() {
    TestDatabase::run(async |test| {
        let (app, shelf) = app(test).await;
        let tenant = app.default_tenant();
        let id = shelf.put(&tenant, root(&app), "Pod MARKER-EVE");
        saved(&tenant, id).await;
        settle(&app).await;
        let item = only(&app).await;
        let one = format!("/items/{}", text(&item, "id"));
        // `eve` có quyền xem danh sách và quyền xem lại, nhưng không có `shop.read`.
        let page = ok(&app, "eve", "GET", "/items?count=true", None).await;
        assert_eq!(page["data"], json!([]));
        assert_eq!(page["pagination"]["total"], json!(0));
        assert_eq!(open_items(&app, "eve", None).await, Some(0));
        assert_eq!(open_items(&app, "bob", None).await, Some(1));
        for (method, uri) in [
            ("GET", one.clone()),
            ("POST", format!("{one}/dismiss")),
            ("POST", format!("{one}/reopen")),
        ] {
            let (status, answer) = send(&app, "eve", method, &uri, "", None).await;
            assert_eq!(
                (status, text(&answer, "code")),
                (StatusCode::NOT_FOUND, "moderation.item_not_found")
            );
        }
        let ids = [("id", text(&item, "id").to_owned()), ("record_id", id.to_string())];
        let leaks = leak_check(&app, "eve", "MARKER-EVE", &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khach_nay_khong_thay_cua_khach_kia() {
    TestDatabase::run(async |test| {
        let shelf = Arc::new(Shelf::default());
        let app = TestApp::builder(test)
            .tenant("a")
            .tenant_dedicated("b")
            .tenant("c")
            .user_in("a", "admin-a", 1, &ALL)
            .user_in("b", "admin-b", 2, &ALL)
            .user_in("c", "admin-c", 3, &ALL)
            .module(Shop(shelf.clone()))
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let a = app.tenant("a").await.unwrap();
        let org = autoxide_kernel::tenancy::root_of(a.id()).as_uuid();
        let id = shelf.put(&a, org, "Pod MARKER-A");
        saved(&a, id).await;
        let word = json!({"phrase": "MARKER-A"});
        let word = ok(&app, "admin-a", "POST", "/keywords", Some(word)).await;
        ok(&app, "admin-a", "PUT", "/defaults/tobacco", Some(json!({"enabled": false}))).await;
        settle(&app).await;
        let page = ok(&app, "admin-a", "GET", "/items", None).await;
        let item = text(&page["data"][0], "id").to_owned();
        let run = ok(&app, "admin-a", "GET", "/rescans", None).await;
        let run = text(&run["data"][0], "id").to_owned();
        let keyword = text(&word["data"], "id").to_owned();
        assert_eq!(open_items(&app, "admin-a", None).await, Some(1));
        for other in ["admin-b", "admin-c"] {
            assert_eq!(open_items(&app, other, None).await, Some(0));
            let ids = [
                ("id", item.clone()),
                ("id", keyword.clone()),
                ("id", run.clone()),
                ("record_id", id.to_string()),
            ];
            let leaks = leak_check(&app, other, "MARKER-A", &ids).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let (status, _) =
                send(&app, other, "POST", &format!("/items/{item}/dismiss"), "", None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let (status, _) =
                send(&app, other, "DELETE", &format!("/keywords/{keyword}"), "*", None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            // Tắt nhóm ở khách này không tắt ở khách kia.
            let shown = ok(&app, other, "GET", "/defaults", None).await;
            let groups = shown["data"]["groups"].as_array().unwrap();
            assert!(groups.iter().all(|group| group["enabled"] == json!(true)));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn chi_nhanh_nay_khong_thay_cua_chi_nhanh_kia() {
    TestDatabase::run(async |test| {
        let shelf = Arc::new(Shelf::default());
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let branch = |more: &[&'static str]| -> Vec<(&'static str, Scope)> {
            more.iter().map(|name| (*name, Scope::Subtree)).collect()
        };
        let app = builder(test, &shelf)
            .member("north", 11, north, &branch(&ALL))
            .member("south", 12, south, &branch(&ALL))
            // Xem danh sách ở cả hai nhánh, nhưng chỉ đọc được hàng ở nam.
            .member("mixed", 13, south, &[("shop.read", Scope::Subtree)])
            .principal(
                "mixed",
                autoxide_kernel::access::Principal::with_grants(
                    Uuid::from_u128(13),
                    [
                        (
                            "moderation.read".to_owned(),
                            autoxide_kernel::access::Grant::new(north, Scope::Unit),
                        ),
                        (
                            "moderation.read".to_owned(),
                            autoxide_kernel::access::Grant::new(south, Scope::Unit),
                        ),
                        (
                            "shop.read".to_owned(),
                            autoxide_kernel::access::Grant::new(south, Scope::Unit),
                        ),
                    ],
                ),
            )
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        let top = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        OrgTree::insert(&write, tenant.id(), north, top, 8).await.unwrap();
        OrgTree::insert(&write, tenant.id(), south, top, 8).await.unwrap();
        write.commit().await.unwrap();

        let in_north = shelf.put(&tenant, north.as_uuid(), "Pod MARKER-NORTH");
        let in_south = shelf.put(&tenant, south.as_uuid(), "Vape nam");
        for id in [in_north, in_south] {
            saved(&tenant, id).await;
        }
        settle(&app).await;
        assert_eq!(titles(&app, "ada", "").await.len(), 2);
        assert_eq!(titles(&app, "north", "").await, ["Pod MARKER-NORTH"]);
        for who in ["south", "mixed"] {
            assert_eq!(titles(&app, who, "").await, ["Vape nam"]);
        }
        // Số trên trang tổng quan bằng tổng của danh sách, cho từng người và từng nút.
        for (who, expected) in [("ada", 2), ("north", 1), ("south", 1), ("mixed", 1)] {
            assert_eq!(open_items(&app, who, None).await, Some(expected), "{who}");
            let page = ok(&app, who, "GET", "/items?count=true", None).await;
            assert_eq!(page["pagination"]["total"], json!(expected), "{who}");
        }
        assert_eq!(open_items(&app, "ada", Some(north.as_uuid())).await, Some(1));
        assert_eq!(open_items(&app, "north", Some(south.as_uuid())).await, None);
        // Giữ quyền xem danh sách ở bắc nhưng không đọc được hàng ở đó.
        assert_eq!(open_items(&app, "mixed", Some(north.as_uuid())).await, Some(0));
        let page = ok(&app, "north", "GET", "/items", None).await;
        let item = text(&page["data"][0], "id").to_owned();
        let ids = [("id", item.clone()), ("record_id", in_north.to_string())];
        for who in ["south", "mixed"] {
            let leaks = branch_leak_check(&app, who, "MARKER-NORTH", &ids).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
        }
        let (status, _) =
            send(&app, "south", "POST", &format!("/items/{item}/dismiss"), "", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Từ khoá dùng chung cả khách: người của một nhánh không sửa, không bấm quét lại được.
        for (method, uri, body) in [
            ("POST", "/keywords", Some(json!({"phrase": "abc"}))),
            ("PUT", "/defaults/tobacco", Some(json!({"enabled": false}))),
            ("POST", "/keywords/import", Some(json!({"csv": "phrase\nabc"}))),
            ("POST", "/rescans", None),
            ("GET", "/keywords", None),
        ] {
            let (status, answer) = send(&app, "north", method, uri, "", body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {answer}");
        }

        // Hàng vừa chuyển sang nam mà chưa kịp quét lại: người ở bắc hết thấy NGAY, dù mục còn ghi nút bắc.
        shelf.set(&tenant, in_north, south.as_uuid(), "Pod MARKER-NORTH", "");
        assert_eq!(titles(&app, "north", "").await, Vec::<String>::new());
        let (status, _) =
            send(&app, "north", "POST", &format!("/items/{item}/dismiss"), "", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        saved(&tenant, in_north).await;
        settle(&app).await;
        assert_eq!(titles(&app, "south", "").await.len(), 2);
    })
    .await
    .unwrap();
}
