//! Tách một nhánh thành khách riêng rồi gộp về, THẬT (`TestApp::split_tenant` / `merge_tenant`): hàng của nhánh đi trọn khối, danh mục,
//! thương hiệu, thuộc tính ở nút trên mà nó dùng được chép sang, thứ của nhánh khác ở lại.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::root_of;
use autoxide_testkit::relocation_violations;

use super::*;

#[tokio::test]
async fn san_pham_di_theo_nhanh() {
    TestDatabase::run(async |test| {
        let boss = || {
            Principal::new(Uuid::from_u128(ADA), ALL.map(str::to_owned))
        };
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
        let at = |mut body: Value, org: OrgId| {
            body["org_id"] = json!(org.as_uuid());
            Some(body)
        };
        let named = |name: &str, parent: Option<&str>| json!({"parent_id": parent, "translations": [{"locale": "vi", "name": name}]});
        let shared = id(&ok(&app, "POST", "/categories", at(named("Chung", None), tree.root)).await);
        let own = id(&ok(&app, "POST", "/categories", at(named("Của A", Some(&shared)), tree.a)).await);
        let below = id(&ok(&app, "POST", "/categories", at(named("Con của A", Some(&own)), tree.a1)).await);
        let unused = id(&ok(&app, "POST", "/categories", at(named("Không ai dùng", None), tree.root)).await);
        let brand = id(&ok(&app, "POST", "/brands", at(json!({"name": "Hãng"}), tree.root)).await);
        let mut body = pan();
        body["category_ids"] = json!([own, shared]);
        body["brand_id"] = json!(brand);
        body["org_id"] = json!(tree.a.as_uuid());
        body["variants"][0]["net_content"] = json!({"value": 2, "unit": "kg"});
        let sold = on_sale(&app, "ada", body).await;
        let warranty = json!({"term": {"value": 1, "unit": "year"}});
        ok(&app, "PUT", &format!("/products/{}/warranty", id(&sold)), Some(warranty)).await;
        // Địa chỉ cũ, tiền tố cũ của nhánh và nhãn AI đi cùng nó.
        let renamed = json!({"translations": [{"locale": "vi", "name": "Chảo", "slug": "chao", "ai_label": "ai_assisted"}]});
        let moved = ok(&app, "PATCH", &format!("/products/{}", id(&sold)), Some(renamed)).await;
        let trashed = ok(&app, "POST", "/products", at(simple("Rác", "RAC"), tree.a1)).await;
        ok(&app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;
        let stays = ok(&app, "POST", "/products", at(simple("Ở lại", "OL"), tree.b)).await;
        let uri = format!("/products/{}", id(&moved));

        let north = app.split_tenant("acme", tree.a, "acme-a", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        while app.deliver_events().await.unwrap() > 0 {}
        // Cả khối sang khách mới, nguyên giá, phiên bản.
        let now = ok_as(&app, "north", "GET", &uri, None).await;
        for part in ["variants", "warranty", "translations", "options", "brand_id", "version", "first_active_at", "category_ids"] {
            assert_eq!(now[part], moved[part], "{part}");
        }
        ok_as(&app, "north", "POST", &format!("/trash/products/{}/restore", id(&trashed)), None).await;
        let resolve = "/api/v1/catalog/public/resolve?path=/san-pham/chao-gang";
        let old = app.get(resolve).header("autoxide-tenant", "acme-a").send().await.unwrap();
        assert_eq!(old.json()["data"]["redirect"]["href"], "/san-pham/chao", "{}", old.text());
        let left = app.get(resolve).header("autoxide-tenant", "acme").send().await.unwrap();
        assert_eq!(left.status_code(), StatusCode::NOT_FOUND);
        // Danh mục của nút trên mà nhánh dùng: cả hai bên cùng có, cây giữ nguyên; thứ không dùng thì ở lại.
        assert_eq!(ok_as(&app, "north", "GET", &format!("/categories/{own}"), None).await["parent_id"], json!(shared));
        assert_eq!(ok_as(&app, "north", "GET", &format!("/categories/{below}"), None).await["parent_id"], json!(own));
        let copy = ok_as(&app, "north", "GET", &format!("/categories/{shared}"), None).await;
        assert_eq!((&copy["org_id"], &copy["translations"]), (&json!(tree.a.as_uuid()), &json!(ok(&app, "GET", &format!("/categories/{shared}"), None).await["translations"])));
        let (status, _) = send(&app, "north", "GET", &format!("/categories/{unused}"), "*", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Mỗi bên sửa bản của mình; cùng thêm một ngôn ngữ thì gộp về vẫn được, giữ bản của khách nhận.
        for (who, name) in [("ada", "Common"), ("north", "Shared")] {
            let change = json!({"translations": [{"locale": "en", "name": name}, {"locale": "vi", "name": format!("Chung {name}")}]});
            ok_as(&app, who, "PATCH", &format!("/categories/{shared}"), Some(change)).await;
        }
        for (who, gone) in [("ada", &moved), ("north", &stays)] {
            let (status, _) = send(&app, who, "GET", &format!("/products/{}", id(gone)), "*", None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{who}");
        }
        ok_as(&app, "north", "PATCH", &uri, Some(json!({"category_ids": [own]}))).await;

        modules_common::people_check::parted(&crate::people::People, (&acme, &north), Uuid::from_u128(ADA)).await.unwrap();

        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
        let back = ok(&app, "GET", &uri, None).await;
        let old = app.get(resolve).header("autoxide-tenant", "acme").send().await.unwrap();
        assert_eq!(old.json()["data"]["redirect"]["href"], "/san-pham/chao");
        assert_eq!((&back["variants"], &back["category_ids"]), (&moved["variants"], &json!([own])));
        assert_eq!(back["brand_id"], json!(brand));
        let kept = ok(&app, "GET", &format!("/categories/{shared}"), None).await;
        let names: Vec<&Value> = kept["translations"].as_array().unwrap().iter().map(|one| &one["name"]).collect();
        assert_eq!((names, &kept["org_id"]), (vec![&json!("Common"), &json!("Chung Common")], &json!(tree.root.as_uuid())));
        modules_common::people_check::joined(&crate::people::People, &acme, Uuid::from_u128(ADA)).await.unwrap();
    })
    .await
    .unwrap();
}

/// Danh mục dưới một danh mục ẩn ở nút trên: tách rồi vẫn ẩn, vì cả đường lên gốc được chép theo. Danh mục mà cha ở một NHÁNH KHÁC (nút của
/// nó dời chỗ) thì mất cha: lên cấp một và ẩn; người của khách mới cho hiện lại thì giao lại event không ẩn nó nữa; gộp về không đổi gì.
#[tokio::test]
async fn danh_muc_an_van_an_mat_cha_thi_an() {
    use autoxide_kernel::event::{Delivered, EventHandler as _};
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(ADA), ALL.map(str::to_owned));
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
        let add = async |name: &str, parent: Option<&str>, org: OrgId, visible: bool| {
            let body = json!({"parent_id": parent, "org_id": org.as_uuid(), "visible": visible, "translations": [{"locale": "vi", "name": name}]});
            id(&ok(&app, "POST", "/categories", Some(body)).await)
        };
        let hidden = add("An", None, tree.root, false).await;
        // Cha hiện, nhưng ông ẩn: danh mục của nhánh chưa từng công khai.
        let middle = add("Giua", Some(&hidden), tree.root, true).await;
        let secret = add("Kin", Some(&middle), tree.b, true).await;
        let open = add("Mo", None, tree.root, true).await;
        add("Ho", Some(&open), tree.b, true).await;
        // Cha ở A, rồi A1 dời sang B: nhánh B tách đi thì cha ở lại.
        let of_a = add("Cua A", None, tree.a, true).await;
        let orphan = add("Mo coi", Some(&of_a), tree.a1, true).await;
        let below = add("Con", Some(&orphan), tree.a1, true).await;
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, acme.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        let page = async |tenant: &str, slug: &str| {
            let uri = format!("/api/v1/catalog/public/categories/{slug}?locale=vi");
            app.get(&uri).header("autoxide-tenant", tenant).send().await.unwrap().status_code().as_u16()
        };
        assert_eq!((page("acme", "kin").await, page("acme", "ho").await), (404, 200));

        let north = app.split_tenant("acme", tree.b, "acme-b", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(north.id()));
        // Trước khi event tới: cây đứt cũng không công khai.
        assert_eq!(page("acme-b", "mo-coi").await, 404);
        while app.deliver_events().await.unwrap() > 0 {}
        let read = async |who: &str, id: &str| {
            let row = ok_as(&app, who, "GET", &format!("/categories/{id}"), None).await;
            (row["parent_id"].clone(), row["visible"].as_bool().unwrap(), row["version"].clone())
        };
        // Đường lên gốc của `Kin` sang đủ, cờ ẩn của ông nó còn.
        let (parent, visible, _) = read("north", &secret).await;
        assert_eq!((parent, visible), (json!(middle), true));
        assert!(!read("north", &hidden).await.1);
        let (parent, visible, _) = read("north", &orphan).await;
        assert_eq!((parent, visible), (Value::Null, false));
        // Bản đã đăng ghi cả việc hệ thống ẩn nó.
        let kept = ok_as(&app, "north", "GET", &format!("/categories/{orphan}/versions"), None).await;
        let last = format!("/categories/{orphan}/versions/{}", id(&kept[0]));
        assert_eq!(ok_as(&app, "north", "GET", &last, None).await["content"]["visible"], false);
        assert!(read("north", &below).await.1);
        for (slug, status) in [("kin", 404), ("giua", 404), ("an", 404), ("ho", 200), ("mo-coi", 404), ("con", 404)] {
            assert_eq!(page("acme-b", slug).await, status, "{slug}");
        }

        ok_as(&app, "north", "PATCH", &format!("/categories/{orphan}"), Some(json!({"visible": true}))).await;
        let before = read("north", &orphan).await;
        let name = crate::relocation::FINISHED;
        let event = Delivered::new(north.clone(), "kernel", name, json!({"kind": "split"}));
        crate::relocation::FixAfter.handle(&event).await.unwrap();
        assert_eq!(read("north", &orphan).await, before);
        assert_eq!(page("acme-b", "con").await, 200);

        app.merge_tenant("acme-b", "acme", tree.root).await.unwrap();
        while app.deliver_events().await.unwrap() > 0 {}
        assert_eq!(read("ada", &orphan).await, before);
        assert_eq!((page("acme", "ho").await, page("acme", "kin").await), (200, 404));
    })
    .await
    .unwrap();
}

/// Hai nhánh cùng dùng một danh mục, thương hiệu, thuộc tính ở nút trên, tách vào CÙNG một database: mỗi khách mới giữ một bản cùng ID.
#[tokio::test]
async fn hai_nhanh_dung_chung_tach_vao_mot_database() {
    TestDatabase::run(async |test| {
        let boss = || Principal::new(Uuid::from_u128(ADA), ALL.map(str::to_owned));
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
        let shared = ok(&app, "POST", "/categories", Some(json!({"translations": [{"locale": "vi", "name": "Chung"}]}))).await;
        let brand = ok(&app, "POST", "/brands", Some(json!({"name": "Hãng"}))).await;
        ok(&app, "POST", "/attributes", Some(json!({"names": {"vi": "Màu"}, "kind": "choice", "filterable": true, "visible": true,
            "choices": [{"names": {"vi": "Đỏ"}}]}))).await;
        ok(&app, "POST", "/synonyms", Some(json!({"terms": ["chảo", "pan"]}))).await;
        ok(&app, "POST", "/rules", Some(json!({"kind": "min_age", "years": 16, "reason": "x"}))).await;
        let mut sold = Vec::new();
        for (sku, org) in [("A", tree.a), ("B", tree.b)] {
            let mut body = simple(&format!("Hàng {sku}"), sku);
            body["org_id"] = json!(org.as_uuid());
            body["category_ids"] = json!([shared["id"]]);
            body["brand_id"] = brand["id"].clone();
            let made = on_sale(&app, "ada", body).await;
            let uri = format!("/products/{}/attributes", id(&made));
            ok(&app, "PATCH", &uri, Some(json!({"values": {"mau": "do"}}))).await;
            sold.push(made);
        }
        for (slug, org, made) in [("acme-a", tree.a, &sold[0]), ("acme-b", tree.b, &sold[1])] {
            let new = app.split_tenant("acme", org, slug, "spare").await.unwrap();
            app.users().set(slug, boss().in_tenant(new.id()));
            let uri = format!("/products/{}", id(made));
            let now = ok_as(&app, slug, "GET", &uri, None).await;
            assert_eq!((&now["category_ids"], &now["brand_id"]), (&json!([shared["id"]]), &brand["id"]));
            assert_eq!(now["attributes"][0]["value"], "do", "{now}");
            for list in ["/categories", "/brands", "/attributes", "/rules", "/synonyms"] {
                assert_eq!(ok_as(&app, slug, "GET", list, None).await.as_array().unwrap().len(), 1, "{slug} {list}");
            }
        }
    })
    .await
    .unwrap();
}
