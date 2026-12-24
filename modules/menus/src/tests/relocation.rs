//! Tách một nhánh thành khách riêng rồi gộp về, THẬT (`TestApp::split_tenant` / `merge_tenant`): menu của website nhánh sang khách
//! mới cùng mọi mục, địa chỉ mục trỏ tới bài vẫn đúng; menu của nút trên và nhánh khác ở lại, không bên nào thấy của bên kia.

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::relocation_violations;

use super::*;

/// Một request của `who`, trả thân; phải thành công.
async fn ok(app: &TestApp, method: &str, uri: &str, who: &str, body: Option<Value>) -> Value {
    let method = autoxide_testkit::http::Method::from_name(method).unwrap();
    let mut request = app.request(method, uri).token(who).header("if-match", "*");
    if let Some(body) = body {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().is_success(), "{uri}: {}", answer.text());
    answer.json()
}

/// Menu `header` ở nút `org` có một nhóm, dưới nhóm là mục trỏ tới bài `slug` đang đăng của nút đó; trả id menu.
async fn menu(app: &TestApp, org: OrgId, slug: &str) -> String {
    let org = org.as_uuid();
    let post = json!({"kind": "post", "locale": "vi", "title": slug, "slug": slug, "org_id": org});
    let post = ok(app, "POST", "/api/v1/content/entries", "boss", Some(post)).await["data"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let publish = format!("/api/v1/content/entries/{post}/publish");
    ok(app, "POST", &publish, "boss", None).await;
    let body = json!({"name": format!("Menu {slug}"), "location": "header", "locale": "vi", "org_id": org});
    let made = ok(app, "POST", "/api/v1/menus", "boss", Some(body)).await;
    let menu = made["data"]["id"].as_str().unwrap().to_owned();
    let items = format!("/api/v1/menus/{menu}/items");
    let group =
        ok(app, "POST", &items, "boss", Some(json!({"label": format!("Nhóm {slug}")}))).await;
    let item = json!({"label": "", "entry_id": post, "parent_id": group["data"]["id"]});
    ok(app, "POST", &items, "boss", Some(item)).await;
    menu
}

#[tokio::test]
async fn menu_di_theo_website_cua_nhanh() {
    TestDatabase::run(async |test| {
        let boss = || {
            let more = ["kernel.settings.manage", "files.upload", "files.share", "files.share_permanent"];
            let names = EDITOR.iter().chain(&more);
            Principal::new(Uuid::from_u128(ADA), names.map(|name| (*name).to_owned()))
        };
        let app = TestApp::builder(test)
            .setting("APP_MENUS_PUBLIC_CACHE_SECONDS", "0")
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", boss())
            .module(autoxide_files::module())
            .module(content::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
        let acme = app.tenant("acme").await.unwrap();
        let (north, south) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, root, 8).await.unwrap();
        OrgTree::insert(&write, acme.id(), south, root, 8).await.unwrap();
        write.commit().await.unwrap();
        // Cùng vị trí `header` ở ba website: mỗi nút một menu.
        let (of_root, of_north, of_south) = (
            menu(&app, root, "goc").await,
            menu(&app, north, "bac").await,
            menu(&app, south, "nam").await,
        );
        // Ô nổi bật của menu nhánh có ảnh công khai: ảnh đi theo menu.
        let file = super::features::upload_as(&app, "boss").await;
        ok(&app, "PUT", &format!("/api/v1/files/{file}/public"), "boss", None).await;
        let group = ok(&app, "GET", &format!("/api/v1/menus/{of_north}"), "boss", None).await;
        let group = group["data"]["items"][0]["id"].as_str().unwrap().to_owned();
        let feature = json!({"feature": {"title": "Ô", "image_file_id": file}});
        let uri = format!("/api/v1/menus/{of_north}/items/{group}");
        ok(&app, "PATCH", &uri, "boss", Some(feature)).await;
        // Menu của nhánh còn trỏ tới một chuyên mục và một bài của nút gốc, những thứ sẽ ở lại.
        let term = json!({"kind": "category", "org_id": root.as_uuid(), "translations": [{"locale": "vi", "name": "Tin", "slug": "tin"}]});
        let term = ok(&app, "POST", "/api/v1/content/terms", "boss", Some(term)).await["data"]["id"].clone();
        let posts = ok(&app, "GET", "/api/v1/content/entries?order=asc", "boss", None).await;
        let shared = posts["data"].as_array().unwrap().iter().find(|row| row["slug"] == "goc").unwrap();
        for item in [json!({"label": "Tin", "term_id": term, "auto_children": 5}), json!({"label": "Gốc", "entry_id": shared["id"]})] {
            let uri = format!("/api/v1/menus/{of_north}/items");
            ok(&app, "POST", &uri, "boss", Some(item)).await;
        }
        let read = async |menu: &str, who: &str| {
            ok(&app, "GET", &format!("/api/v1/menus/{menu}"), who, None).await["data"].clone()
        };
        let hidden = async |menu: &str, who: &str| {
            let answer = app.get(&format!("/api/v1/menus/{menu}")).token(who).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{menu}: {}", answer.text());
        };
        let before = (
            read(&of_north, "boss").await,
            read(&of_root, "boss").await,
            read(&of_south, "boss").await,
        );
        assert_eq!(before.0["items"][0]["children"].as_array().unwrap().len(), 1, "{}", before.0);

        let moved = app.split_tenant("acme", north, "acme-north", "spare").await.unwrap();
        app.users().set("north", boss().in_tenant(moved.id()));
        assert_eq!(read(&of_north, "north").await, before.0);
        assert_eq!(
            (read(&of_root, "boss").await, read(&of_south, "boss").await),
            (before.1.clone(), before.2.clone())
        );
        hidden(&of_north, "boss").await;
        hidden(&of_root, "north").await;
        hidden(&of_south, "north").await;
        // Website: menu của khách mới, mục còn trỏ đúng bài.
        let shown = ok(&app, "GET", "/api/v1/menus/public/header?locale=vi", "north", None).await;
        assert_eq!(shown["data"]["items"][0]["label"], "Nhóm bac", "{shown}");
        assert_eq!(shown["data"]["items"][0]["children"][0]["href"], "/bai-viet/bac", "{shown}");
        assert_eq!(shown["data"]["items"].as_array().unwrap().len(), 1, "mục trỏ tới thứ ở lại: {shown}");
        let image = shown["data"]["items"][0]["feature"]["image"]["url"].as_str().unwrap();
        assert_eq!(app.get(image).send().await.unwrap().status_code(), StatusCode::OK, "{image}");

        app.merge_tenant("acme-north", "acme", root).await.unwrap();
        assert_eq!(read(&of_north, "boss").await, before.0);
        assert_eq!(
            (read(&of_root, "boss").await, read(&of_south, "boss").await),
            (before.1, before.2)
        );
        // Website ở gốc vẫn dùng menu của gốc.
        let sites = json!({"goc": {"org_id": root.as_uuid()}}).to_string();
        let uri = "/api/v1/kernel/settings/content.sites";
        ok(&app, "PUT", uri, "boss", Some(json!({"value": sites}))).await;
        let shown =
            ok(&app, "GET", "/api/v1/menus/public/header?locale=vi&site=goc", "boss", None).await;
        assert_eq!(shown["data"]["items"][0]["label"], "Nhóm goc", "{shown}");
    })
    .await
    .unwrap();
}
