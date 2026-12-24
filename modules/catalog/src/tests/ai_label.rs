//! Nhãn AI của chữ sản phẩm / danh mục và quyền `_own` của agent.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::tool;

use super::categories::category;
use super::*;

fn agent(user: u128, key: u128, permissions: &[&str]) -> Principal {
    Principal::new(Uuid::from_u128(user), permissions.iter().map(|name| (*name).to_owned()))
        .via_api_key(Uuid::from_u128(key))
        .with_actor_kind(ActorKind::Agent)
}

/// `ada`: người, mọi quyền; `bot`: agent, mọi quyền; `eve`: người chỉ sửa; `pen`, `pen2`, `man`: cùng tài khoản, chỉ có quyền `_own`,
/// là agent khoá 1, agent khoá 2, và người khoá 1.
async fn app(test: &TestDatabase) -> TestApp {
    let own = ["catalog.read", "catalog.write_own", "catalog.delete_own", "catalog.prices.write"];
    let man = Principal::new(Uuid::from_u128(0x9e0), own.map(str::to_owned))
        .via_api_key(Uuid::from_u128(1));
    TestApp::builder(test)
        .user("ada", ADA, &ALL)
        .user("eve", 0xe5e, &["catalog.read", "catalog.write", "catalog.manage"])
        .principal("bot", agent(0xb07, 9, &ALL))
        .principal("pen", agent(0x9e0, 1, &own))
        .principal("pen2", agent(0x9e0, 2, &own))
        .principal("man", man)
        .module(content::module())
        .setting("APP_CATALOG_LAW_PACK", "none")
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// (nhãn, đã duyệt) của ngôn ngữ `locale`.
fn label(record: &Value, locale: &str) -> (String, bool) {
    let texts = record["translations"].as_array().unwrap();
    let text = texts.iter().find(|text| text["locale"] == locale).unwrap();
    (text["ai_label"].as_str().unwrap().into(), text["ai_reviewed"].as_bool().unwrap_or(false))
}

fn is(label: &str, reviewed: bool) -> (String, bool) {
    (label.to_owned(), reviewed)
}

/// Sửa một trường ở bản dịch của `(ngôn ngữ, tên)`; tên phải gửi lại.
fn text((locale, name): (&str, &str), field: &str, value: &str) -> Option<Value> {
    Some(json!({"translations": [{"locale": locale, "name": name, field: value}]}))
}

async fn code(
    app: &TestApp,
    who: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (u16, String) {
    let (status, answer) = send(app, who, method, uri, "*", body).await;
    (status.as_u16(), answer["code"].as_str().unwrap_or_default().to_owned())
}

fn refusal(status: u16, code: &str) -> (u16, String) {
    (status, code.to_owned())
}

#[tokio::test]
async fn agent_viet_thi_mang_nhan_va_nguoi_mo_ban() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Agent tạo: mọi ngôn ngữ mang nhãn, kể cả khi nó khai `none` thì bị từ chối.
        let mut lying = simple("Áo", "AO");
        lying["translations"][0]["ai_label"] = json!("none");
        assert_eq!(code(&app, "bot", "POST", "/products", Some(lying)).await, refusal(403, "catalog.ai_label_locked"));
        let made = ok_as(&app, "bot", "POST", "/products", Some(pan())).await;
        let uri = format!("/products/{}", id(&made));
        assert_eq!((label(&made, "vi"), label(&made, "en")), (is("ai_generated", false), is("ai_generated", false)));
        // Agent có `catalog.publish` cũng không mở bán được; người thì được, và là người duyệt.
        let open = format!("{uri}/put-on-sale");
        assert_eq!(code(&app, "bot", "POST", &open, None).await, refusal(409, "catalog.ai_review_required"));
        assert_eq!(public(&app, "/products/chao-gang?locale=vi").await.0, StatusCode::NOT_FOUND);
        let selling = ok(&app, "POST", &open, None).await;
        assert_eq!(label(&selling, "vi"), is("ai_generated", true));
        assert_eq!(selling, ok(&app, "GET", &uri, None).await);
        let ai = |label: Value, reviewed: bool, notice: bool| json!({"label": label, "reviewed": reviewed, "notice_required": notice});
        let page = async || public(&app, "/products/chao-gang?locale=vi").await.1["data"]["ai"].clone();
        let notice = content::api::ai_notice_required("ai_generated", Timestamp::now());
        assert_eq!(page().await, ai(json!("ai_generated"), true, notice));
        let (_, list) = public(&app, "/products?locale=vi").await;
        assert_eq!(list["data"][0]["ai"], ai(json!("ai_generated"), true, notice));
        // Agent sửa tiếp hàng đang bán: hiện ngay, chưa ai duyệt chữ mới; ngôn ngữ không đụng thì giữ.
        let edited = ok_as(&app, "bot", "PATCH", &uri, text(("vi", "Chảo gang"), "summary", "Mới")).await;
        assert_eq!((label(&edited, "vi"), label(&edited, "en")), (is("ai_generated", false), is("ai_generated", true)));
        assert_eq!(page().await, ai(json!("ai_generated"), false, notice));
        // Đang bán sẵn thì lệnh mở bán của agent không làm gì; của người là duyệt lại.
        ok_as(&app, "bot", "POST", &open, None).await;
        assert_eq!(page().await["reviewed"], false);
        ok(&app, "POST", &open, None).await;
        assert_eq!(page().await["reviewed"], true);
        // Hạ nhãn: người không có `catalog.publish` và agent đều không được; nâng thì được.
        for who in ["eve", "bot"] {
            assert_eq!(code(&app, who, "PATCH", &uri, text(("vi", "Chảo gang"), "ai_label", "ai_assisted")).await, refusal(403, "catalog.ai_label_locked"), "{who}");
        }
        let (status, answer) = send(&app, "ada", "PATCH", &uri, "*", text(("vi", "Chảo gang"), "ai_label", "robot")).await;
        assert_eq!((status.as_u16(), problems(&answer)), (422, vec!["translations.ai_label:one_of".into()]));
        let lowered = ok(&app, "PATCH", &uri, text(("vi", "Chảo gang"), "ai_label", "ai_assisted")).await;
        assert_eq!(label(&lowered, "vi").0, "ai_assisted");
        assert_eq!(page().await["notice_required"], content::api::ai_notice_required("ai_assisted", Timestamp::now()));
        ok(&app, "PATCH", &uri, text(("vi", "Chảo gang"), "ai_label", "none")).await;
        assert_eq!(page().await, ai(Value::Null, false, false));
        assert_eq!(label(&ok_as(&app, "eve", "PATCH", &uri, text(("vi", "Chảo gang"), "ai_label", "ai_assisted")).await, "vi").0, "ai_assisted");
    })
    .await
    .unwrap();
}

/// Mọi đường ghi chữ của agent đều đặt nhãn, đúng ngôn ngữ; việc không phải chữ thì không. Người viết thì nhãn giữ.
#[tokio::test]
async fn moi_duong_ghi_chu() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let uri = format!("/products/{}", id(&made));
        assert_eq!(label(&made, "vi"), is("none", false));
        let variant = format!("{uri}/variants/{}", id(&made["variants"][0]));
        // Gửi lại y như cũ, giá, cân nặng, mã thuế: không phải viết.
        for (method, target, body) in [
            ("PATCH", uri.clone(), text(("vi", "Chảo gang"), "name", "Chảo gang")),
            ("PATCH", uri.clone(), Some(json!({"tax_category": "vat.reduced"}))),
            ("PATCH", variant.clone(), Some(json!({"weight_grams": 7}))),
            ("PUT", format!("{variant}/price"), Some(json!({"amount_minor": 5}))),
        ] {
            let after = ok_as(&app, "bot", method, &target, body).await;
            assert_eq!(label(&after, "vi").0, "none", "{method} {target}");
        }
        let note = json!({"code": "note", "kind": "text", "names": {"vi": "Ghi chú"}});
        ok(&app, "POST", "/attributes", Some(note)).await;
        // Cả hai ngôn ngữ có sẵn chữ: trang này không phải mượn chữ của trang kia.
        let both = json!({"values": {"note": {"vi": "Rửa tay.", "en": "Wash."}}});
        ok(&app, "PATCH", &format!("{uri}/attributes"), Some(both)).await;
        let mut options = pan()["options"].clone();
        options[0]["names"]["en"] = json!("Diameter");
        for (target, method, body) in [
            (uri.clone(), "PATCH", json!({"options": options})),
            (format!("{uri}/seo/en"), "PUT", json!({"meta_title": "Best pan"})),
            (format!("{uri}/attributes"), "PATCH", json!({"values": {"note": {"vi": "Rửa tay.", "en": "Hand wash."}}})),
            (
                uri.clone(),
                "PATCH",
                json!({"translations": [{"locale": "en", "name": "Cast iron pan", "description": "New."}]}),
            ),
        ] {
            let after = ok_as(&app, "bot", method, &target, Some(body)).await;
            assert_eq!(
                (label(&after, "vi").0, label(&after, "en").0),
                ("none".into(), "ai_generated".into()),
                "{target}"
            );
            // Người viết tiếp: nhãn giữ, rồi họ hạ để thử đường sau.
            let kept = ok(&app, "PATCH", &uri, text(("en", "Cast iron pan"), "summary", &target)).await;
            assert_eq!(label(&kept, "en").0, "ai_generated");
            ok(&app, "PATCH", &uri, text(("en", "Cast iron pan"), "ai_label", "none")).await;
        }
        // Danh mục: chữ và SEO; thứ tự thì không. Danh mục hiện ngay nên `reviewed` luôn là `false`.
        let shelf = category(&app, "Bếp", None).await;
        let uri = format!("/categories/{shelf}");
        assert_eq!(
            label(&ok_as(&app, "bot", "PATCH", &uri, Some(json!({"sort_order": 3}))).await, "vi").0,
            "none"
        );
        for (target, method, body) in [
            (format!("{uri}/seo/vi"), "PUT", json!({"meta_title": "Đồ bếp"})),
            (
                uri.clone(),
                "PATCH",
                json!({"translations": [{"locale": "vi", "name": "Bếp", "description": "Mới"}]}),
            ),
        ] {
            assert_eq!(
                label(&ok_as(&app, "bot", method, &target, Some(body)).await, "vi").0,
                "ai_generated",
                "{target}"
            );
            let (_, page) = public(&app, "/categories/bep?locale=vi").await;
            assert_eq!(
                (&page["data"]["category"]["ai"]["label"], &page["data"]["category"]["ai"]["reviewed"]),
                (&json!("ai_generated"), &json!(false))
            );
            for who in ["bot", "eve"] {
                assert_eq!(
                    code(&app, who, "PATCH", &uri, text(("vi", "Bếp"), "ai_label", "none")).await,
                    refusal(403, "catalog.ai_label_locked")
                );
            }
            assert_eq!(
                label(&ok(&app, "PATCH", &uri, text(("vi", "Bếp"), "ai_label", "none")).await, "vi").0,
                "none"
            );
        }
        let made = ok_as(
            &app,
            "bot",
            "POST",
            "/categories",
            Some(json!({"translations": [{"locale": "vi", "name": "Áo"}]})),
        )
        .await;
        assert_eq!(label(&made, "vi").0, "ai_generated");
    })
    .await
    .unwrap();
}

/// Trang thiếu tên tuỳ chọn hay thuộc tính ở ngôn ngữ của nó thì mượn ngôn ngữ khác: chữ mượn do agent viết cũng phải có nhãn, kể
/// cả ở bản dịch thêm sau.
#[tokio::test]
async fn chu_muon_ngon_ngu_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let note = json!({"code": "note", "kind": "text", "names": {"vi": "Ghi chú"}});
        ok(&app, "POST", "/attributes", Some(note)).await;
        let made = ok(&app, "POST", "/products", Some(pan())).await;
        let uri = format!("/products/{}", id(&made));
        let values = json!({"values": {"note": {"vi": "Rửa tay."}}});
        let after = ok_as(&app, "bot", "PATCH", &format!("{uri}/attributes"), Some(values)).await;
        assert_eq!(
            (label(&after, "vi").0, label(&after, "en").0),
            ("ai_generated".into(), "ai_generated".into())
        );

        // Agent viết sản phẩm một ngôn ngữ; người chỉ có `catalog.write` thêm bản dịch: tên tuỳ chọn trên trang mới vẫn là chữ của agent.
        let mut body = pan();
        body["translations"].as_array_mut().unwrap().truncate(1);
        body["variants"] = json!([{"options": {"size": "24"}, "price": {"amount_minor": 5}}]);
        body["translations"][0]["slug"] = json!("chao-hai");
        let made = ok_as(&app, "bot", "POST", "/products", Some(body)).await;
        let uri = format!("/products/{}", id(&made));
        let after =
            ok_as(&app, "eve", "PATCH", &uri, text(("en", "Pan"), "summary", "By hand")).await;
        assert_eq!(label(&after, "en"), is("ai_generated", false));
        // Sản phẩm không có chữ nào ngoài bản dịch: bản dịch người viết không mang nhãn.
        let made = ok_as(&app, "bot", "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}", id(&made));
        let after =
            ok_as(&app, "eve", "PATCH", &uri, text(("en", "Shirt"), "summary", "By hand")).await;
        assert_eq!(
            (label(&after, "vi").0, label(&after, "en").0),
            ("ai_generated".into(), "none".into())
        );
    })
    .await
    .unwrap();
}

/// Tool MCP là AI dù khoá của người; REST của cùng người đó thì không.
#[tokio::test]
async fn tool_mcp_la_ai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let made = ok(&app, "POST", "/products", Some(simple("Áo", "AO"))).await;
        let shelf = category(&app, "Bếp", None).await;
        let ada = app.mcp("ada").await.unwrap();
        for (name, args) in [
            (
                "catalog.update_product",
                json!({"id": made["id"], "version": "*", "locale": "vi", "name": "Áo", "summary": "Đẹp"}),
            ),
            (
                "catalog.set_category_seo",
                json!({"id": shelf, "version": "*", "locale": "vi", "meta_title": "Tốt"}),
            ),
        ] {
            let answer = ada.call_tool(tool(name, args)).await.unwrap().structured_content.unwrap();
            assert_eq!(label(&answer["data"], "vi").0, "ai_generated", "{name}: {answer}");
        }
        let open = ada
            .call_tool(tool("catalog.put_on_sale", json!({"id": made["id"], "version": "*"})))
            .await
            .unwrap();
        assert!(
            open.is_error == Some(true)
                && format!("{open:?}").contains("catalog.ai_review_required")
        );
        ada.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// `_own`: đúng sản phẩm của mình (tài khoản + khoá + loại bên gọi), chỉ khi chưa từng mở bán.
#[tokio::test]
async fn quyen_own() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let theirs = ok(&app, "POST", "/products", Some(simple("Mũ", "MU"))).await;
        let mine = ok_as(&app, "pen", "POST", "/products", Some(simple("Áo", "AO"))).await;
        let uri = format!("/products/{}", id(&mine));
        let variant = format!("{uri}/variants/{}", id(&mine["variants"][0]));
        let commands = [
            ("PATCH", uri.clone(), text(("vi", "Áo"), "summary", "Đẹp")),
            ("PATCH", uri.clone(), Some(json!({"options": [{"code": "size", "names": {"vi": "Cỡ"}, "values": [{"code": "m", "names": {"vi": "M"}}, {"code": "l", "names": {"vi": "L"}}]}]}))),
            ("POST", format!("{uri}/variants"), Some(json!({"sku": "AO-L", "options": {"size": "l"}}))),
            ("PATCH", variant, Some(json!({"weight_grams": 5}))),
            ("PUT", format!("{uri}/images"), Some(json!({"file_ids": []}))),
            ("PUT", format!("{uri}/seo/vi"), Some(json!({"meta_title": "Áo"}))),
        ];
        let denied = refusal(403, "permission_denied");
        for (method, target, body) in &commands {
            for who in ["pen2", "man"] {
                assert_eq!(code(&app, who, method, target, body.clone()).await, denied, "{who} {method} {target}");
            }
            ok_as(&app, "pen", method, target, body.clone()).await;
        }
        let other = format!("/products/{}", id(&theirs));
        for (method, target, body) in [
            ("PATCH", other.clone(), text(("vi", "Mũ"), "summary", "x")),
            ("DELETE", other, None),
            ("POST", format!("{uri}/put-on-sale"), None),
            ("POST", "/categories".into(), Some(json!({"translations": [{"locale": "vi", "name": "x"}]}))),
        ] {
            assert_eq!(code(&app, "pen", method, &target, body).await, denied, "{method} {target}");
        }
        // Đã mở bán, kể cả rồi ngừng: chữ thuộc cửa hàng, cần `catalog.write` / `catalog.delete`.
        ok(&app, "PATCH", &format!("{uri}/variants/{}", id(&ok(&app, "GET", &uri, None).await["variants"][1])), Some(json!({"active": false}))).await;
        for command in ["put-on-sale", "stop-selling"] {
            ok(&app, "POST", &format!("{uri}/{command}"), None).await;
            // Vừa mở: thử một lệnh; ngừng rồi: thử hết (thử hết cả hai lần thì chạm giới hạn tốc độ của khoá API).
            let tried = if command == "put-on-sale" { 1 } else { commands.len() };
            for (method, target, body) in &commands[..tried] {
                assert_eq!(code(&app, "pen", method, target, body.clone()).await, denied, "{command}: {method} {target}");
            }
            assert_eq!(code(&app, "pen", "DELETE", &uri, None).await, denied);
        }
        // Bản nháp của mình thì xoá được, không khôi phục được.
        let draft = ok_as(&app, "pen", "POST", "/products", Some(simple("Tất", "TAT"))).await;
        let uri = format!("/products/{}", id(&draft));
        assert_eq!(code(&app, "pen2", "DELETE", &uri, None).await, denied);
        assert!(send(&app, "pen", "DELETE", &uri, "*", None).await.0.is_success());
        assert_eq!(code(&app, "pen", "POST", &format!("/trash{uri}/restore"), None).await, denied);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tool_voi_quyen_own() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Tool: agent chỉ có quyền `_own` thấy và dùng được tool ghi của mình; không thấy mở bán.
        let pen = app.mcp("pen").await.unwrap();
        let tools = pen.list_all_tools().await.unwrap();
        let sees = |name: &str| tools.iter().any(|tool| tool.name == format!("catalog.{name}"));
        assert!(
            [
                "create_product",
                "update_product",
                "add_variant",
                "delete_product",
                "set_product_seo"
            ]
            .into_iter()
            .all(sees)
        );
        assert!(!["put_on_sale", "stop_selling", "create_category"].into_iter().any(sees));
        let made = pen
            .call_tool(tool("catalog.create_product", json!({"locale": "vi", "name": "Giày"})))
            .await
            .unwrap();
        let made = made.structured_content.unwrap()["data"].clone();
        let gone = pen
            .call_tool(tool("catalog.delete_product", json!({"id": made["id"], "version": "*"})))
            .await
            .unwrap();
        assert_ne!(gone.is_error, Some(true), "{gone:?}");
        pen.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// `_own` theo cây: chỉ tạo được ở nút của grant; sản phẩm mình tạo mà nay ở nút khác thì như không có.
#[tokio::test]
async fn own_theo_nut() {
    use autoxide_kernel::access::Scope;
    TestDatabase::run(async |test| {
        let tree = Tree::planned(OrgId::from_uuid(Uuid::nil()));
        let grants = ["catalog.read", "catalog.write_own", "catalog.delete_own"].map(|name| (name, Scope::Subtree));
        // Cùng một tài khoản, hai grant khác nhánh.
        let app = TestApp::builder(test)
            .user("ada", ADA, &ALL)
            .member("in_a", 7, tree.a, &grants)
            .member("in_b", 7, tree.b, &grants)
            .module(content::module())
            .setting("APP_CATALOG_LAW_PACK", "none")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tree = tree.plant(&app, None).await;
        let at = |unit: OrgId, name: &str| json!({"org_id": unit.as_uuid(), "kind": "physical", "translations": [{"locale": "vi", "name": name}], "variants": [{}]});
        assert_eq!(code(&app, "in_a", "POST", "/products", Some(at(tree.b, "X"))).await.0, 403);
        let made = ok_as(&app, "in_a", "POST", "/products", Some(at(tree.a1, "Áo"))).await;
        let uri = format!("/products/{}", id(&made));
        // Cùng tài khoản, cùng khoá, nhưng grant ở nút khác: 404, không lộ là có.
        assert_eq!(code(&app, "in_b", "PATCH", &uri, text(("vi", "Áo"), "summary", "x")).await, refusal(404, "catalog.product_not_found"));
        assert_eq!(code(&app, "in_b", "DELETE", &uri, None).await, refusal(404, "catalog.product_not_found"));
        ok_as(&app, "in_a", "PATCH", &uri, text(("vi", "Áo"), "summary", "Đẹp")).await;
        // Bỏ trống nút: vào nút của grant `catalog.write_own`.
        let mut body = at(tree.a, "Mũ");
        body.as_object_mut().unwrap().remove("org_id");
        assert_eq!(ok_as(&app, "in_a", "POST", "/products", Some(body)).await["org_id"], json!(tree.a.as_uuid()));
    })
    .await
    .unwrap();
}

/// Người tạo: có trong bản xuất, bị bỏ khi tài khoản bị xoá, kể cả ở sản phẩm trong thùng rác.
#[tokio::test]
async fn nguoi_tao_bi_quen() {
    use crate::entity::Product;
    use crate::people::People;
    use autoxide_kernel::db::Queries as _;
    use autoxide_kernel::event::{Delivered, EventHandler as _};
    use autoxide_kernel::privacy::PersonalData as _;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let kept = ok_as(&app, "pen", "POST", "/products", Some(simple("Áo", "AO"))).await;
        let trashed = ok_as(&app, "pen", "POST", "/products", Some(simple("Mũ", "MU"))).await;
        ok(&app, "DELETE", &format!("/products/{}", id(&trashed)), None).await;
        ok(&app, "POST", "/products", Some(simple("Tất", "TAT"))).await;
        let (tenant, pen) = (app.default_tenant(), Uuid::from_u128(0x9e0));
        let export = People.export(&tenant, pen).await.unwrap();
        let mut ids: Vec<String> = export["products_created"]
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one["product_id"].as_str().unwrap().into())
            .collect();
        ids.sort();
        let mut expected = vec![id(&kept), id(&trashed)];
        expected.sort();
        assert_eq!(ids, expected);
        let name = autoxide_kernel::privacy::USER_DELETED;
        let event = Delivered::new(tenant.clone(), "auth", name, json!({"before": {"id": pen}}));
        People.handle(&event).await.unwrap();
        assert_eq!(People.export(&tenant, pen).await.unwrap()["products_created"], json!([]));
        let rows = tenant.db().read_latest().find::<Product>().with_deleted().all().await.unwrap();
        let known = rows.iter().filter(|row| row.created_by.is_some()).count();
        assert_eq!((rows.len(), known), (3, 1), "sản phẩm của người khác giữ nguyên");
        assert!(
            rows.iter()
                .filter(|row| row.created_by.is_none())
                .all(|row| row.creator_key_id.is_none())
        );
        assert_eq!(
            code(
                &app,
                "pen",
                "PATCH",
                &format!("/products/{}", id(&kept)),
                text(("vi", "Áo"), "summary", "x")
            )
            .await
            .0,
            403
        );
    })
    .await
    .unwrap();
}
