//! Thứ của nút trên, hay chưa công khai, lộ cho người ở chi nhánh qua một đường khác đường đọc chính.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::OrgId;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::price_plans::tests::{World, variant};
use crate::restrictions::tests::complaint;
use crate::tests::images::{PNG, set_public, upload};
use crate::tests::{ALL, Tree, id, ok, ok_as, on_sale, problems, public, refused, send, simple};

/// Danh mục của nút gốc nằm dưới một danh mục CHƯA hiện: website nào cũng 404. Người ở chi nhánh không đọc được nó, nhưng ra lệnh ẩn ở chi
/// nhánh mình thì nhận lại tên, slug, mô tả của nó. `Locked::published` chỉ xem cờ của chính danh mục, không xem các danh mục trên nó.
#[tokio::test]
async fn lenh_an_do_duoc_danh_muc_chua_hien() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let top = json!({"visible": false, "translations": [{"locale": "vi", "name": "Kho kín"}]});
        let top = id(&ok(app, "POST", "/categories", Some(top)).await);
        let below = json!({"parent_id": top, "translations": [{"locale": "vi", "name": "Sắp ra mắt", "description": "Mô tả kín"}]});
        let below = id(&ok(app, "POST", "/categories", Some(below)).await);
        assert_eq!(public(app, "/categories/sap-ra-mat?locale=vi&site=a").await.0, StatusCode::NOT_FOUND);
        let uri = format!("/categories/{below}");
        assert_eq!(send(app, "north", "GET", &uri, "*", None).await.0, StatusCode::NOT_FOUND);
        let mut order = complaint();
        order["org_id"] = json!(tree.a.as_uuid());
        let path = format!("{uri}/restrictions");
        let (status, answer) = send(app, "north", "POST", &path, "*", Some(order)).await;
        let mut seen = answer.to_string();
        if status.is_success() {
            let row = format!("/restrictions/{}", id(&answer["data"]["restriction"]));
            seen += &ok_as(app, "north", "GET", &row, None).await.to_string();
        }
        assert!(
            status == StatusCode::NOT_FOUND && !seen.contains("Sắp ra mắt") && !seen.contains("Mô tả kín"),
            "{status} {seen}"
        );
    })
    .await
    .unwrap();
}

/// Hàng NHÁP của nút gốc: người ở cửa hàng hỏi sản phẩm thì 404, nhưng hỏi giá tại cửa hàng mình, hay đặt giá riêng cho nó, thì ra SKU và giá.
#[tokio::test]
async fn gia_tai_nut_noi_ra_hang_nhap_cua_nut_tren() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let mut body = simple("Chưa ra mắt", "SKU-KIN");
        body["variants"][0]["price"]["amount_minor"] = json!(777_001);
        let draft = ok(app, "POST", "/products", Some(body)).await;
        let own = format!("/products/{}", id(&draft));
        assert_eq!(send(app, "store", "GET", &own, "*", None).await.0, StatusCode::NOT_FOUND);
        let org = tree.a1.as_uuid();
        let mut leaks = Vec::new();
        let ask = format!("/unit-prices?product_id={}&org_id={org}", id(&draft));
        let set = json!({"org_id": org, "items": [{"variant_id": draft["variants"][0]["id"], "change_minor": 1}]});
        for (method, uri, body) in [("GET", ask, None), ("POST", "/price-changes".to_owned(), Some(set))] {
            let (status, answer) = send(app, "store", method, &uri, "*", body).await;
            let text = answer.to_string();
            if status.is_success() || text.contains("SKU-KIN") || text.contains("777001") {
                leaks.push(format!("{method} {uri}: {status} {text}"));
            }
        }
        assert_eq!(leaks, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Bản đã đăng, và chứng cứ của lệnh ẩn, phải là thứ người mua thấy. Trang chỉ hiện giá trị tuỳ chọn của biến thể đang bán; bản chép ghi cả giá
/// trị chưa biến thể nào mang, và người ở chi nhánh đọc được nó qua chứng cứ dù không đọc được sản phẩm.
#[tokio::test]
async fn ban_da_dang_ghi_tuy_chon_khong_ai_thay() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let mut body = simple("Áo", "AO-M");
        body["options"] = json!([{"code": "mau", "names": {"vi": "Màu"}, "values": [
            {"code": "do", "names": {"vi": "Đỏ"}},
            {"code": "gioi-han", "names": {"vi": "Bản giới hạn tháng tư"}},
        ]}]);
        body["variants"][0]["options"] = json!({"mau": "do"});
        let made = on_sale(app, "ada", body).await;
        let secret = "Bản giới hạn tháng tư";
        let (status, page) = public(app, "/products/ao?locale=vi&site=a").await;
        assert!(status == StatusCode::OK && !page.to_string().contains(secret), "{page}");
        let uri = format!("/products/{}", id(&made));
        assert_eq!(send(app, "north", "GET", &uri, "*", None).await.0, StatusCode::NOT_FOUND);
        let mut order = complaint();
        order["org_id"] = json!(tree.a.as_uuid());
        let done = ok_as(app, "north", "POST", &format!("{uri}/restrictions"), Some(order)).await;
        let row = format!("/restrictions/{}", id(&done["restriction"]));
        let evidence = ok_as(app, "north", "GET", &row, None).await;
        assert!(!evidence["product"].is_null(), "{evidence}");
        assert!(
            !evidence.to_string().contains(secret),
            "chứng cứ: {}",
            evidence["product"]["options"]
        );
    })
    .await
    .unwrap();
}

/// File của giấy tờ phải riêng tư. File đang có link chia sẻ vĩnh viễn thì ai có link cũng tải được: hàng số từ chối và đóng link
/// (`was_shared`), giấy tờ thì nhận và để link mở; sau đó người tải lên còn công khai được nó. Nay hai nơi cùng một cách.
#[tokio::test]
async fn file_giay_to_con_mo_cho_nguoi_la() {
    TestDatabase::run(async |test| {
        let world = crate::rules::tests::World::new(test).await;
        let app = &world.app;
        let file = upload(app, "ada", "image/png", PNG).await;
        let share = format!("/api/v1/files/{file}/share-links");
        let link =
            app.post(&share).token("ada").json(json!({"permanent": true})).send().await.unwrap();
        assert_eq!(link.status_code(), StatusCode::CREATED, "{}", link.text());
        let link = link.json()["data"]["url"].as_str().unwrap().to_owned();
        assert_eq!(app.get(&link).send().await.unwrap().status_code(), StatusCode::OK);
        let body = json!({"kind": "giay", "number": "1", "issuer": "x", "file_id": file});
        let answer =
            refused(app, "POST", "/documents", Some(body.clone()), (422, "validation_failed"))
                .await;
        assert_eq!(problems(&answer), ["file_id:was_shared"]);
        // Từ chối thì thả file ra: nó vẫn là của người tải lên.
        set_public(app, &file, true).await;
        set_public(app, &file, false).await;
        assert_ne!(
            app.get(&link).send().await.unwrap().status_code(),
            StatusCode::OK,
            "link đã đóng"
        );
        // Gửi lại thì nhận, và khoá: người tải lên cũng không công khai hay chia sẻ được nữa.
        let made = ok(app, "POST", "/documents", Some(body)).await;
        let open = async || {
            let path = format!("/api/v1/files/{file}/public");
            app.put(&path).token("ada").send().await.unwrap().status_code()
        };
        assert_eq!(open().await, StatusCode::CONFLICT);
        let again =
            app.post(&share).token("ada").json(json!({"permanent": true})).send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::CONFLICT, "{}", again.text());
        // Bỏ file khỏi giấy tờ: trả lại người tải lên.
        ok(app, "PATCH", &format!("/documents/{}", id(&made)), Some(json!({"file_id": null})))
            .await;
        assert_eq!(open().await, StatusCode::OK);
    })
    .await
    .unwrap();
}

/// Đặt quy tắc cho danh mục của nhánh khác mà không nêu nút: 403 kèm ID nút của nhánh đó; danh mục không có thì 422. Hai câu khác nhau nên người ở B
/// biết danh mục nào có thật ở A và nó ở nút nào. Mọi đường khác báo như không có.
#[tokio::test]
async fn quy_tac_noi_ra_danh_muc_cua_nhanh_khac() {
    TestDatabase::run(async |test| {
        let world = crate::rules::tests::World::new(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let of_a = json!({"org_id": tree.a.as_uuid(), "translations": [{"locale": "vi", "name": "Của A"}]});
        let of_a = id(&ok(app, "POST", "/categories", Some(of_a)).await);
        let rule = |category: &str| Some(json!({"kind": "min_age", "years": 3, "reason": "x", "category_id": category}));
        let (status, answer) = send(app, "south", "POST", "/rules", "*", rule(&of_a)).await;
        let (missing, none) = send(app, "south", "POST", "/rules", "*", rule(&uuid::Uuid::now_v7().to_string())).await;
        let unit = tree.a.as_uuid().to_string();
        assert!(
            (status, &answer["code"]) == (missing, &none["code"]) && !answer.to_string().contains(&unit),
            "của A: {status} {}; không có: {missing} {}",
            answer["detail"],
            none["code"]
        );
    })
    .await
    .unwrap();
}

/// `gia`: chỉ có quyền đặt giá ở cả khách, không có `catalog.read`; `north`: mọi quyền ở A.
async fn people(test: &TestDatabase) -> (TestApp, Tree) {
    let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
    let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
    let app = TestApp::builder(test)
        .user("ada", 0xada, &ALL)
        .user("gia", 0x91a, &["catalog.prices.write"])
        .member("north", 1, tree.a, &all)
        .publish_users()
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap();
    let tree = tree.plant(&app, None).await;
    (app, tree)
}

/// Người chỉ có quyền giá đặt giá cho hàng nháp của CHÍNH nút họ có quyền: nêu nút hay không nêu nút phải như nhau.
#[tokio::test]
async fn neu_nut_cua_minh_thi_khong_dat_gia_duoc() {
    TestDatabase::run(async |test| {
        let (app, tree) = people(test).await;
        let made = ok(&app, "POST", "/products", Some(simple("Nháp", "NH"))).await;
        let items = |amount: i64| json!([{"variant_id": variant(&made), "amount_minor": amount}]);
        let without =
            send(&app, "gia", "POST", "/price-changes", "*", Some(json!({"items": items(2000)})))
                .await;
        let named = json!({"org_id": tree.root.as_uuid(), "items": items(3000)});
        let with = send(&app, "gia", "POST", "/price-changes", "*", Some(named)).await;
        assert_eq!((without.0.as_u16(), with.0.as_u16()), (200, 200), "{} / {}", without.1, with.1);
    })
    .await
    .unwrap();
}

/// Hàng nháp của nút trên, người của A không đọc được: mọi lệnh nhận ID phải trả lời như với ID không có.
#[tokio::test]
async fn do_hang_nhap_cua_nut_tren() {
    TestDatabase::run(async |test| {
        let (app, tree) = people(test).await;
        let draft = ok(&app, "POST", "/products", Some(simple("Kín", "KIN"))).await;
        let mut own = simple("Của A", "CA");
        own["org_id"] = json!(tree.a.as_uuid());
        let own = ok_as(&app, "north", "POST", "/products", Some(own)).await;
        let (known, unknown) = (id(&draft), Uuid::now_v7().to_string());
        let (part, no_part) = (variant(&draft).to_string(), Uuid::now_v7().to_string());
        let mut told = Vec::new();
        let related = format!("/products/{}/related", id(&own));
        let at_a = tree.a.as_uuid();
        for (what, method, uri, body) in [
            ("gợi ý", "PUT", related.as_str(), &(|one: &str, _: &str| json!({"goes_with": [one]})) as &dyn Fn(&str, &str) -> Value),
            ("bộ sưu tập", "POST", "/collections", &|one, _| json!({"org_id": at_a, "translations": [{"locale": "vi", "name": "B"}], "product_ids": [one]})),
            ("giấy tờ", "POST", "/documents", &|one, _| json!({"org_id": at_a, "kind": "giay", "number": "1", "issuer": "x", "product_ids": [one]})),
            ("đặt giá", "POST", "/price-changes", &|_, one| json!({"org_id": at_a, "items": [{"variant_id": one, "amount_minor": 1}]})),
        ] {
            let yes = send(&app, "north", method, uri, "*", Some(body(&known, &part))).await;
            let no = send(&app, "north", method, uri, "*", Some(body(&unknown, &no_part))).await;
            if (yes.0, &yes.1["code"]) != (no.0, &no.1["code"]) {
                told.push(format!("{what}: có {} {}, không có {} {}", yes.0, yes.1["code"], no.0, no.1["code"]));
            }
        }
        assert_eq!(told, Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Combo của chi nhánh trỏ tới biến thể của hàng NHÁP ở nút trên: câu trả lời giống hệt câu cho một ID không có thật, và không nói SKU. Món đã nằm sẵn
/// trong combo thì sửa số lượng vẫn được.
#[tokio::test]
async fn combo_khong_do_duoc_hang_nhap_cua_nut_tren() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let draft = ok(app, "POST", "/products", Some(simple("Chưa ra mắt", "SKU-KIN"))).await;
        let sold = on_sale(app, "ada", simple("Chung", "CHUNG")).await;
        let own = format!("/products/{}", id(&draft));
        assert_eq!(send(app, "north", "GET", &own, "*", None).await.0, StatusCode::NOT_FOUND);
        let bundle = |name: &str, sku: &str| {
            let mut body = simple(name, sku);
            body["kind"] = json!("bundle");
            Some(body)
        };
        let slot = |combo: &Value| {
            format!("/products/{}/variants/{}/components", id(combo), id(&combo["variants"][0]))
        };
        let with = |ids: &[&Value], quantity: i32| {
            let rows = ids.iter().map(|id| json!({"variant_id": id, "quantity": quantity}));
            Some(json!({"components": rows.collect::<Vec<_>>()}))
        };
        let (kin, chung) = (&draft["variants"][0]["id"], &sold["variants"][0]["id"]);
        let made = ok_as(app, "north", "POST", "/products", bundle("Bộ", "BO")).await;
        let set = async |components: Option<Value>| {
            let (status, answer) = send(app, "north", "PUT", &slot(&made), "*", components).await;
            assert!(!answer.to_string().contains("SKU-KIN"), "{answer}");
            let wrong = if status.is_success() { Vec::new() } else { problems(&answer) };
            (status, wrong)
        };
        let missing = set(with(&[&json!(Uuid::now_v7())], 1)).await;
        assert_eq!(missing.1, ["components.variant_id:not_found"]);
        assert_eq!(set(with(&[kin], 1)).await, missing);
        assert_eq!(set(with(&[chung, kin], 1)).await.0, missing.0);
        assert_eq!(set(with(&[chung], 1)).await.0, StatusCode::OK);
        // Hàng nháp mà là combo cũng không được báo khác đi.
        let hidden = ok(app, "POST", "/products", bundle("Bộ kín", "BO-KIN")).await;
        assert_eq!(set(with(&[&hidden["variants"][0]["id"]], 1)).await, missing);

        // Người ở nút gốc đặt món nháp vào combo của chi nhánh; người chi nhánh vẫn sửa được phần còn lại.
        ok(app, "PUT", &slot(&made), with(&[kin, chung], 1)).await;
        let (status, answer) =
            send(app, "north", "PUT", &slot(&made), "*", with(&[kin, chung], 2)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(set(with(&[chung], 2)).await.0, StatusCode::OK);
        assert_eq!(set(with(&[kin, chung], 2)).await, missing, "bỏ ra rồi thì như chưa từng có");
    })
    .await
    .unwrap();
}
