//! Tách một nhánh thành khách riêng rồi gộp về, thật: thứ đang bị ẩn không hiện lại ở bên nào, lệnh của nhánh khác không đi theo.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::tenancy::{OrgId, root_of};
use autoxide_testkit::{TestDatabase, relocation_violations};
use uuid::Uuid;

use super::*;
use crate::restrictions::entity::Restriction;
use crate::tests::{ALL, Tree, id, ok, on_sale, simple};

async fn dispatch(app: &TestApp) {
    while app.deliver_events().await.unwrap() > 0 {}
}

#[tokio::test]
async fn tach_gop_khong_hien_lai_thu_bi_an() {
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(crate::tests::ADA), ALL.map(str::to_owned));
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
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned(root_of(acme.id())).plant(&app, Some("acme")).await;
        let shelf = json!({"translations": [{"locale": "vi", "name": "Kệ"}]});
        let shelf = id(&ok(&app, "POST", "/categories", Some(shelf)).await);
        let part = json!({"translations": [{"locale": "vi", "name": "Kệ B"}]});
        let part = id(&ok(&app, "POST", "/categories", Some(part)).await);
        let sell = async |name: &str, org: OrgId| {
            let mut body = simple(name, name);
            body["org_id"] = json!(org.as_uuid());
            body["category_ids"] = json!([shelf, part]);
            on_sale(&app, "ada", body).await
        };
        let (own, _, stays) =
            (sell("rieng", tree.a).await, sell("mo", tree.a).await, sell("chung", tree.root).await);
        let at = |org: OrgId| {
            let mut body = complaint();
            body["org_id"] = json!(org.as_uuid());
            body
        };
        restrict(&app, &format!("/products/{}", id(&own)), complaint()).await;
        restrict(&app, &format!("/products/{}", id(&stays)), at(tree.a)).await;
        restrict(&app, &format!("/categories/{shelf}"), complaint()).await;
        // Chỉ ẩn ở B: khách tách từ A không có lệnh này.
        restrict(&app, &format!("/categories/{part}"), at(tree.b)).await;

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        let page = async |tenant: &str, uri: &str| {
            let uri = format!("/api/v1/catalog/public{uri}?locale=vi");
            app.get(&uri)
                .header("autoxide-tenant", tenant)
                .send()
                .await
                .unwrap()
                .status_code()
                .as_u16()
        };
        // Đúng cả trước khi event tới.
        for _ in 0..2 {
            assert_eq!(page("acme-a", "/products/rieng").await, 451);
            assert_eq!(page("acme-a", "/products/mo").await, 200);
            assert_eq!(page("acme-a", "/categories/ke").await, 451);
            assert_eq!(page("acme-a", "/categories/ke-b").await, 200);
            assert_eq!(page("acme", "/categories/ke").await, 451);
            assert_eq!(page("acme", "/products/chung").await, 200);
            dispatch(&app).await;
        }
        // Người của khách mới đọc và gỡ được lệnh của bản chép; khách cũ vẫn ẩn bản của nó.
        let ledger = ok_as(&app, "north", "GET", "/restrictions", None).await;
        let ledger = ledger.as_array().unwrap();
        assert_eq!(ledger.len(), 2, "{ledger:?}");
        assert!(
            ledger
                .iter()
                .all(|row| row["org_id"] == json!(tree.a.as_uuid()) && row["everywhere"] == true),
            "{ledger:?}"
        );
        assert_eq!(ok(&app, "GET", "/restrictions", None).await.as_array().unwrap().len(), 3);
        let row = ledger.iter().find(|row| row["category_id"] == json!(shelf)).unwrap();
        ok_as(
            &app,
            "north",
            "POST",
            &format!("/restrictions/{}/lift", id(row)),
            Some(json!({"lift_reason": "x"})),
        )
        .await;
        assert_eq!(
            (page("acme-a", "/categories/ke").await, page("acme", "/categories/ke").await),
            (200, 451)
        );

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        for _ in 0..2 {
            assert_eq!(page("acme", "/products/rieng").await, 451);
            assert_eq!(page("acme", "/products/mo").await, 200);
            assert_eq!(page("acme", "/categories/ke").await, 451, "bản của khách nhận còn bị ẩn");
            dispatch(&app).await;
        }
        assert_eq!(
            ok(&app, "GET", "/restrictions?active=true", None).await.as_array().unwrap().len(),
            4
        );
    })
    .await
    .unwrap();
}

/// Khách cũ gỡ lệnh của nó trong lúc nhánh đã tách còn giữ lệnh: gộp về, lệnh của nhánh còn hiệu lực ở nhánh đó. Lượt gộp của một nhánh khác không
/// biến lệnh của nhánh đã đi thành lệnh cho mọi website.
#[tokio::test]
async fn gop_ve_khong_mat_lenh_cua_nhanh() {
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(crate::tests::ADA), ALL.map(str::to_owned));
        let app = TestApp::builder(test)
            .tenant("acme")
            .placement("spare")
            .placement("other")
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
        let shelf = json!({"translations": [{"locale": "vi", "name": "Kệ"}]});
        let shelf = id(&ok(&app, "POST", "/categories", Some(shelf)).await);
        let shared = on_sale(&app, "ada", simple("chung", "chung")).await;
        for (sku, org) in [("a", tree.a), ("b", tree.b)] {
            let mut body = simple(sku, sku);
            body["org_id"] = json!(org.as_uuid());
            body["category_ids"] = json!([shelf]);
            on_sale(&app, "ada", body).await;
        }
        let mut only_a = complaint();
        only_a["org_id"] = json!(tree.a.as_uuid());
        restrict(&app, &format!("/products/{}", id(&shared)), only_a.clone()).await;
        let whole = restrict(&app, &format!("/categories/{shelf}"), complaint()).await;
        let own = restrict(&app, &format!("/categories/{shelf}"), only_a).await;
        let own_origin: Uuid = id(&own["restriction"]).parse().unwrap();
        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        app.split_tenant("acme", tree.b, "acme-b", "other").await.unwrap();
        dispatch(&app).await;
        let rows = ok_as(&app, "north", "GET", "/restrictions", None).await;
        assert_eq!(rows.as_array().unwrap().len(), 2, "{rows}");
        // Khách từng tách rồi gộp có thể chép sang hai bản của MỘT lệnh: chỉ một bản ở lại. Giao lại event không đổi gì.
        let read = north.db().read_latest();
        let stored = read.find::<Restriction>().order_asc(Restriction::ID).all().await.unwrap();
        let mut twin = stored[0].clone();
        (twin.id, twin.target_org_id) = (Uuid::now_v7(), tree.root.as_uuid());
        let mut first = twin.clone();
        first.id = Uuid::now_v7();
        let transaction = north.db().begin_write().await.unwrap();
        let old = transaction.delete::<Restriction>().filter(Restriction::ID.eq(stored[0].id));
        old.exec().await.unwrap();
        transaction.insert_many([first, twin]).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let event = json!({"kind": "split"});
        let event = Delivered::new(north.clone(), "kernel", crate::relocation::FINISHED, event);
        for _ in 0..2 {
            crate::relocation::FixAfter.handle(&event).await.unwrap();
        }
        let after = read.find::<Restriction>().all().await.unwrap();
        assert_eq!(after.len(), 2, "{after:?}");
        assert!(after.iter().all(|row| row.whole && row.org_id == tree.a.as_uuid()), "{after:?}");
        let own = after.iter().find(|row| row.origin_id == own_origin).unwrap().id;
        let why = Some(json!({"lift_reason": "x"}));
        ok_as(&app, "north", "POST", &format!("/restrictions/{own}/lift"), why).await;
        app.merge_tenant("acme-b", "acme", tree.root).await.unwrap();
        dispatch(&app).await;
        let row = async |id: &str| {
            let rows = ok(&app, "GET", "/restrictions?active=true", None).await;
            let rows: Vec<(Value, Value)> = rows
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| [&row["product_id"], &row["category_id"]].contains(&&json!(id)))
                .map(|row| (row["org_id"].clone(), row["everywhere"].clone()))
                .collect();
            rows
        };
        assert_eq!(row(&id(&shared)).await, [(json!(tree.a.as_uuid()), json!(false))]);
        lift(&app, &whole).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        dispatch(&app).await;
        let mut left = row(&shelf).await;
        left.sort_by_key(|(org, _)| org.to_string());
        let mut expected = [tree.a, tree.b].map(|org| (json!(org.as_uuid()), json!(false)));
        expected.sort_by_key(|(org, _)| org.to_string());
        assert_eq!(left, expected);
        // Lệnh chỉ ở A mà A đã gỡ trong lúc ở riêng: về rồi không sống lại, và sổ không có hai dòng cho nó.
        let rows =
            ok(&app, "GET", &format!("/restrictions?limit=100&category_id={shelf}"), None).await;
        assert_eq!(
            rows.as_array().unwrap().len(),
            4,
            "gốc, bản của A, bản của B, lệnh riêng của A: {rows}"
        );
        assert_eq!(row(&id(&shared)).await, [(json!(tree.a.as_uuid()), json!(false))]);
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Người đứng tên giấy tờ ở nút trên mà chứng cứ của cả khách cũ lẫn nhánh đã tách cùng trỏ tới: xoá chứng cứ ở khách cũ không được làm chứng cứ
/// của nhánh mất tên, kể cả sau khi nhánh gộp về.
#[tokio::test]
async fn xoa_chung_cu_khong_mat_ten_ma_nhanh_da_tach_con_can() {
    TestDatabase::run(async |test| {
        use crate::restrictions::entity::RestrictionContent;
        use crate::tests::moves::{acme, at, settle};
        use crate::versions::entity::DocumentHolder;
        use autoxide_kernel::db::TenantKey;
        let (app, tree) = acme(test).await;
        let holder = Uuid::now_v7();
        let paper = json!({"document_id": holder, "kind": "k", "number": "1", "issuer": "i", "holder_id": holder,
            "issued_on": null, "expires_on": null});
        let evidence = json!({"label": {"names": {"vi": "x"}, "lines": [], "statements": [], "min_age": null,
            "max_per_order": null, "exemption": null, "documents": [paper]}, "product": null, "category": null});
        let mut orders = Vec::new();
        for (name, org) in [("Goc", tree.root), ("Nhanh", tree.a)] {
            let made = on_sale(&app, "ada", at(simple(name, name), org)).await;
            let order = restrict(&app, &format!("/products/{}", id(&made)), complaint()).await;
            lift(&app, &order).await;
            orders.push(id(&order["restriction"]));
        }
        let tenant = app.tenant("acme").await.unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        let row = DocumentHolder {
            id: holder,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: tree.root.as_uuid(),
            document_id: holder,
            name: "Người Một".to_owned(),
            erased_at: None,
            erase_reason: None,
        };
        write.insert(row).exec().await.unwrap();
        for order in &orders {
            let order: Uuid = order.parse().unwrap();
            let update = write.update::<RestrictionContent>();
            let update = update.set(RestrictionContent::CONTENT, Some(evidence.to_string()));
            update.filter(RestrictionContent::ID.eq(order)).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        settle(&app).await;
        app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        settle(&app).await;
        let uri = format!("/restrictions/{}/erase-evidence", orders[0]);
        ok(&app, "POST", &uri, Some(json!({"erase_reason": "Yêu cầu số 7"}))).await;
        settle(&app).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        settle(&app).await;
        let names = async || {
            let read = tenant.db().read_latest();
            let rows = read.find::<DocumentHolder>().all().await.unwrap();
            rows.into_iter().map(|row| row.name).collect::<Vec<_>>()
        };
        assert_eq!(names().await, ["Người Một"]);
        // Người đó đòi xoá thì xoá được ngay, ở một chỗ.
        let uri = format!("/documents/{holder}/erase-holder");
        ok(&app, "POST", &uri, Some(json!({"erase_reason": "Yêu cầu số 8"}))).await;
        assert_eq!(names().await, [""]);
    })
    .await
    .unwrap();
}
