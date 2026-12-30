//! Sửa chính sản phẩm hay danh mục: bản cũ được giữ, xem lại đúng thứ đã công khai lúc đó.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{TenantId, root_of};
use autoxide_testkit::{TestDatabase, leak_check};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::price_plans::tests::World;
use crate::tests::{ALL, Tree, ok_as, on_sale, send, simple};
use crate::versions::entity::Version;

/// Mỗi lần sửa thứ người mua thấy là một bản; xem lại đúng chữ VÀ giá của lúc đó. Nháp, sửa không đổi gì, chỉ đổi giá: không thêm bản nào.
#[tokio::test]
async fn sua_san_pham() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let draft = ok(app, "POST", "/products", Some(simple("Bản một", "MOT"))).await;
        let uri = page_of(&draft);
        let name = |name: &str| Some(json!({"translations": [{"locale": "vi", "name": name}]}));
        ok(app, "PATCH", &uri, name("Bản hai")).await;
        assert_eq!(versions(app, &uri).await.len(), 0, "chưa ai thấy gì");
        let before = app.clock().now();
        let opened = later(app, 10);
        ok(app, "POST", &format!("{uri}/put-on-sale"), None).await;
        world.work().await;
        let renamed = later(app, 10);
        ok(app, "PATCH", &uri, name("Bản ba")).await;
        ok(app, "PATCH", &uri, name("Bản ba")).await;
        let priced = later(app, 10);
        let variant = draft["variants"][0]["id"].as_str().unwrap();
        world.change(json!({"items": [{"variant_id": variant, "amount_minor": 70_000}]})).await;
        world.work().await;
        let kept = versions(app, &uri).await;
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert_eq!(
            (&kept[0]["shown_to"], &kept[0]["shown_from"]),
            (&Value::Null, &kept[1]["shown_to"])
        );
        // Ngừng bán cũng là thứ người mua thấy.
        let stopped = later(app, 10);
        ok(app, "POST", &format!("{uri}/stop-selling"), None).await;
        let now = later(app, 10);

        let seen = async |at: Timestamp| {
            let page = shown_at(app, &uri, at).await;
            let content = &page["shown"]["content"];
            (
                content["texts"]["vi"]["name"].clone(),
                content["status"].clone(),
                page["prices"][0]["price"]["amount_minor"].clone(),
            )
        };
        let nothing = (Value::Null, Value::Null, Value::Null);
        assert_eq!(seen(before).await, nothing);
        for (at, name, status, price) in [
            (opened, "Bản hai", "active", 100_000),
            (renamed - Duration::from_secs(1), "Bản hai", "active", 100_000),
            (renamed, "Bản ba", "active", 100_000),
            (priced + Duration::from_secs(1), "Bản ba", "active", 70_000),
            (stopped, "Bản ba", "inactive", 70_000),
            (now, "Bản ba", "inactive", 70_000),
        ] {
            assert_eq!(seen(at).await, (json!(name), json!(status), json!(price)), "{at}");
        }
        // Một bản đọc bằng id; id của bản hàng khác thì không có.
        let first = &versions(app, &uri).await[2];
        let one = ok(app, "GET", &format!("{uri}/versions/{}", id(first)), None).await;
        assert_eq!(one["label"]["names"]["vi"], "Bản hai");
        let other = on_sale(app, "ada", simple("Khác", "KHAC")).await;
        let wrong = format!("{}/versions/{}", page_of(&other), id(first));
        let (status, answer) = send(app, "ada", "GET", &wrong, "*", None).await;
        assert_eq!((status.as_u16(), &answer["code"]), (404, &json!("catalog.version_not_found")));
    })
    .await
    .unwrap();
}

async fn page_text(app: &TestApp, uri: &str) -> Value {
    crate::tests::public(app, uri).await.1
}

/// Mọi phần của trang đi vào bản: chữ hai ngôn ngữ, lựa chọn, thuộc tính, ảnh kèm chữ thay ảnh, biến thể bị tắt thì biến mất.
#[tokio::test]
async fn du_phan_cua_trang() {
    TestDatabase::run(async |test| {
        let app = crate::tests::images::app(test).await;
        let picture = crate::tests::closing::shown(&app).await.0;
        let made = on_sale(&app, "ada", crate::tests::pan()).await;
        let uri = page_of(&made);
        ok(&app, "PUT", &format!("{uri}/images"), Some(json!({"file_ids": [picture]}))).await;
        ok(
            &app,
            "POST",
            "/attributes",
            Some(json!({"names": {"vi": "Chất liệu"}, "kind": "text", "visible": true})),
        )
        .await;
        let value = json!({"values": {"chat-lieu": {"vi": "Gang đúc"}}});
        ok(&app, "PATCH", &format!("{uri}/attributes"), Some(value)).await;
        let variant = made["variants"].as_array().unwrap().iter().find(|one| one["sku"] == "CG26");
        let variant = format!("{uri}/variants/{}", id(variant.unwrap()));
        let facts = json!({"net_content": {"value": 330, "unit": "ml", "count": 6}, "shelf_life": {"value": 12, "unit": "month"}});
        ok(&app, "PATCH", &variant, Some(facts)).await;
        let warranty = json!({"covered": true, "term": {"value": 24, "unit": "month"}, "starts": "purchase",
            "translations": [{"locale": "vi", "place": "Trạm bảo hành", "conditions": "Đổi mới"}]});
        ok(&app, "PUT", &format!("{uri}/warranty"), Some(warranty)).await;
        let last = &versions(&app, &uri).await[0];
        let one = ok(&app, "GET", &format!("{uri}/versions/{}", id(last)), None).await;
        let content = &one["content"];
        assert_eq!(content["texts"]["en"]["name"], "Cast iron pan");
        assert_eq!(content["texts"]["vi"]["description"], "Đoạn một.\n\nĐoạn hai.");
        assert_eq!(content["images"][0]["file_id"], json!(picture));
        assert_eq!(content["attributes"][0]["texts"]["vi"], "Gang đúc", "{content}");
        // Cỡ 28 chưa biến thể nào mang nên trang không hiện, bản cũng không ghi.
        assert_eq!(content["options"][0]["values"][0]["names"]["vi"], "26 cm");
        let variants = content["variants"].as_array().unwrap();
        assert_eq!(variants.len(), 2);
        let large = variants.iter().find(|one| one["sku"] == "CG26").unwrap();
        assert_eq!(
            (&large["options"]["size"], &large["weight_grams"]),
            (&json!("26"), &json!(3100))
        );
        let shown = page_text(&app, "/products/chao-gang?locale=vi").await;
        for (kept, at) in [
            (&large["net_content"]["vi"], "/data/variants"),
            (&content["warranty"]["term"]["vi"], "/data/warranty"),
            (&content["warranty"]["texts"]["vi"]["place"], "/data/warranty"),
        ] {
            let text = kept.as_str().unwrap();
            assert!(shown.pointer(at).unwrap().to_string().contains(text), "{text}: {shown}");
        }
        assert_eq!(large["shelf_life"]["vi"], "12 tháng");
        assert!(!content.to_string().contains("690000"), "giá đọc từ sổ lịch sử giá, không chép");
    })
    .await
    .unwrap();
}

/// Hàng mở bán từ trước khi có bảng này: lần sửa đầu tiên giữ cả bản vừa bị thay.
#[tokio::test]
async fn hang_co_tu_truoc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let made = world.product("Cũ").await;
        let uri = page_of(&made);
        let transaction = app.default_tenant().db().begin_write().await.unwrap();
        transaction.delete::<Version>().filter(Version::SHOWN_TO.is_null()).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let opened = app.clock().now();
        later(app, 10);
        ok(app, "PATCH", &uri, Some(json!({"translations": [{"locale": "vi", "name": "Mới"}]})))
            .await;
        assert_eq!(versions(app, &uri).await.len(), 2);
        assert_eq!(
            shown_at(app, &uri, opened).await["shown"]["content"]["texts"]["vi"]["name"],
            "Cũ"
        );
    })
    .await
    .unwrap();
}

/// Danh mục: sửa, ẩn, chuyển, xoá. Bản cũ còn xem được sau khi xoá; danh mục chưa từng hiện thì không có bản nào.
#[tokio::test]
async fn danh_muc() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let draft = json!({"visible": false, "translations": [{"locale": "vi", "name": "Kín"}]});
        let draft = ok(app, "POST", "/categories", Some(draft)).await;
        let secret = format!("/categories/{}", id(&draft));
        ok(
            app,
            "PATCH",
            &secret,
            Some(json!({"translations": [{"locale": "vi", "name": "Kín hai"}]})),
        )
        .await;
        assert_eq!(versions(app, &secret).await.len(), 0);
        let made = crate::tests::categories::category(app, "Bếp", None).await;
        let uri = format!("/categories/{made}");
        let first = app.clock().now();
        later(app, 5);
        ok(
            app,
            "PATCH",
            &uri,
            Some(json!({"translations": [{"locale": "vi", "name": "Nhà bếp"}]})),
        )
        .await;
        let second = app.clock().now();
        let hidden = later(app, 5);
        ok(app, "PATCH", &uri, Some(json!({"visible": false}))).await;
        later(app, 5);
        ok(app, "DELETE", &uri, None).await;
        let gone = app.clock().now();
        assert_eq!(versions(app, &uri).await.len(), 3);
        let seen = async |at| {
            let content = shown_at(app, &uri, at).await["shown"]["content"].clone();
            (content["texts"]["vi"]["name"].clone(), content["visible"].clone())
        };
        assert_eq!(seen(first).await, (json!("Bếp"), json!(true)));
        assert_eq!(seen(second).await, (json!("Nhà bếp"), json!(true)));
        assert_eq!(seen(hidden).await, (json!("Nhà bếp"), json!(false)));
        assert_eq!(seen(gone).await, (Value::Null, Value::Null));
        // Chưa bản nào được ghi (danh mục hiện từ trước khi có bảng này) mà bị xoá: thứ đã công khai vẫn còn xem được.
        let copied = crate::tests::categories::category(app, "Chép", None).await;
        let from = app.clock().now();
        let transaction = app.default_tenant().db().begin_write().await.unwrap();
        let copied_id: Uuid = copied.parse().unwrap();
        let delete = transaction.delete::<Version>().filter(Version::TARGET_ID.eq(copied_id));
        assert_eq!(delete.exec().await.unwrap(), 1);
        transaction.commit().await.unwrap();
        later(app, 5);
        let copied = format!("/categories/{copied}");
        ok(app, "DELETE", &copied, None).await;
        let kept = versions(app, &copied).await;
        assert_eq!(kept.len(), 1);
        assert!(!kept[0]["shown_to"].is_null(), "{kept:?}");
        let page = shown_at(app, &copied, from).await;
        assert_eq!(page["shown"]["content"]["texts"]["vi"]["name"], "Chép");
    })
    .await
    .unwrap();
}

/// Ai xem được bản cũ: đúng ai đọc được sản phẩm; và không đường nào sửa hay xoá một bản.
#[tokio::test]
async fn ai_xem_duoc() {
    TestDatabase::run(async |test| {
        let root = root_of(TenantId::from_uuid(Uuid::nil()));
        let tree = Tree::planned(root);
        let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = TestApp::builder(test)
            .user("ada", 0xada, &ALL)
            .user("nobody", 1, &["catalog.restrictions.manage"])
            .member("north", 5, tree.a, &all)
            .member("south", 6, tree.b, &all)
            .tenant("globex")
            .user_in("globex", "eve", 2, &ALL)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let mut body = simple("Dấu riêng", "A");
        body["org_id"] = json!(tree.a.as_uuid());
        let made = on_sale(&app, "ada", body).await;
        let uri = page_of(&made);
        let version = id(&versions(&app, &uri).await[0]);
        let paths = [
            format!("{uri}/versions"),
            format!("{uri}/versions/{version}"),
            format!("{uri}/shown-at?at={}", moment(Timestamp::now())),
        ];
        for path in &paths {
            for (who, expected) in [("north", 200), ("south", 404), ("eve", 404), ("nobody", 403)] {
                let status = send(&app, who, "GET", path, "*", None).await.0;
                assert_eq!(status.as_u16(), expected, "{who} {path}");
            }
            let open = app.get(&format!("/api/v1/catalog{path}")).send().await.unwrap();
            assert_eq!(open.status_code().as_u16(), 401);
        }
        for method in ["PATCH", "PUT", "DELETE", "POST"] {
            let status = send(&app, "ada", method, &paths[1], "*", Some(json!({}))).await.0;
            assert_eq!(status.as_u16(), 405, "{method}");
        }
        // `org_id` phải là nút dưới nút của hàng.
        let at = moment(Timestamp::now());
        for (org, expected) in [(tree.a1, 200), (tree.b, 404)] {
            let path = format!("{uri}/shown-at?at={at}&org_id={}", org.as_uuid());
            assert_eq!(send(&app, "ada", "GET", &path, "*", None).await.0.as_u16(), expected);
        }
        ok_as(
            &app,
            "north",
            "GET",
            &format!("{uri}/shown-at?at={at}&org_id={}", tree.a1.as_uuid()),
            None,
        )
        .await;
        let leaks =
            leak_check(&app, "eve", "Dấu riêng", &[("id", id(&made)), ("version_id", version)])
                .await
                .unwrap();
        assert_eq!(leaks, Vec::<String>::new());
    })
    .await
    .unwrap();
}
