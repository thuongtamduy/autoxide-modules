//! Cách ly: khách này không chạm được chương trình của khách kia, nhánh này không chạm được của nhánh kia; quyền nào việc nấy; cửa hàng tự tắt được khuyến mại của nút trên.

use autoxide_kernel::access::Scope;
use autoxide_testkit::{branch_leak_check, cursor_leak_check, leak_check, tool};

use super::*;

/// Dấu của dữ liệu không được lộ: không thể trùng ngẫu nhiên với một UUID.
const SECRET: &str = "BIMATCUAA";

struct Seeded {
    program: String,
    code: String,
    batch: String,
}

/// Chương trình đủ mọi thứ mang [`SECRET`], do `who` lập ở nút `org`.
async fn seed(app: &TestApp, who: &str, org: Uuid) -> Seeded {
    let mut last = None;
    // Hai cái, để danh sách có con trỏ trang.
    for n in 0..2 {
        let text = format!("{SECRET}{n}");
        let program = plan(json!({"name": text, "title": text, "terms": text, "trigger": "code"}));
        let made = ok(
            app,
            who,
            "POST",
            "/promotions/programs",
            Some(json!({"org_id": org, "program": program})),
        )
        .await;
        let program = id(&made);
        let own = json!({"seller_name": SECRET, "seller_address": SECRET, "seller_phone": "1", "area": SECRET});
        ok(app, who, "PUT", &format!("/promotions/settings/{org}"), Some(own)).await;
        let code = json!({"program_id": program, "code": text, "terms": {"note": SECRET}});
        let code = id(&ok(app, who, "POST", "/promotions/codes", Some(code)).await);
        let batch = json!({"program_id": program, "key": SECRET, "quantity": 2, "prefix": SECRET});
        let batch = id(&ok(app, who, "POST", "/promotions/code-batches", Some(batch)).await);
        ok(app, who, "POST", &format!("/promotions/programs/{program}/activate"), None).await;
        last = Some(Seeded { program, code, batch });
    }
    drain(app).await;
    last.unwrap()
}

/// Mọi lệnh trên dữ liệu của người khác đều là 404, bằng REST lẫn MCP; danh sách, ô tìm kiếm không có dấu nào.
async fn untouchable(app: &TestApp, who: &str, them: &Seeded, org: Uuid, own_org: Uuid) {
    let Seeded { program, code, batch } = them;
    let new = json!({"program": plan(json!({}))});
    let reason = json!({"reason": "other"});
    let of = |path: &str| format!("/promotions/programs/{program}{path}");
    let commands: Vec<(&str, String, Option<Value>)> = vec![
        ("GET", of(""), None),
        ("PUT", of(""), Some(new.clone())),
        ("DELETE", of(""), None),
        ("PUT", of("/legal"), Some(json!({}))),
        ("GET", of("/check"), None),
        ("POST", of("/activate"), None),
        ("POST", of("/pause"), Some(reason.clone())),
        ("POST", of("/end"), Some(reason.clone())),
        ("GET", of("/units"), None),
        ("GET", of("/report"), None),
        (
            "PUT",
            format!("/promotions/units/{own_org}/programs/{program}"),
            Some(json!({"enabled": true})),
        ),
        ("GET", format!("/promotions/codes/{code}"), None),
        ("PUT", format!("/promotions/codes/{code}"), Some(json!({"terms": {}}))),
        (
            "POST",
            "/promotions/codes/search".to_owned(),
            Some(json!({"code": format!("{SECRET}1")})),
        ),
        (
            "POST",
            "/promotions/codes".to_owned(),
            Some(json!({"program_id": program, "code": "CUATOI", "terms": {}})),
        ),
        (
            "POST",
            "/promotions/code-batches".to_owned(),
            Some(json!({"program_id": program, "key": "k", "quantity": 1})),
        ),
        ("GET", format!("/promotions/code-batches/{batch}"), None),
    ];
    for (verb, uri, body) in commands {
        let (status, answer) = call(app, who, verb, &uri, body).await;
        assert_eq!(status.as_u16(), 404, "{verb} {uri}: {answer}");
        assert!(!answer.to_string().contains(SECRET), "{answer}");
    }
    for uri in [
        "/promotions/programs".to_owned(),
        format!("/promotions/codes?program_id={program}"),
        format!("/promotions/codes?batch_id={batch}"),
        "/promotions/code-batches".to_owned(),
        format!("/promotions/uses?program_id={program}"),
        format!("/promotions/units/{own_org}/programs"),
        format!("/kernel/find?q={SECRET}"),
    ] {
        let (status, page) = call(app, who, "GET", &uri, None).await;
        assert!(status.is_success(), "{uri}: {page}");
        assert!(!page.to_string().contains(SECRET), "{uri}: {page}");
    }
    let (status, answer) =
        call(app, who, "GET", &format!("/promotions/settings/{org}"), None).await;
    assert!(!answer.to_string().contains(SECRET), "{status} {answer}");
    let client = app.mcp(who).await.unwrap();
    for (name, args) in [
        ("get_program", json!({"id": program})),
        ("update_program", json!({"id": program, "version": "*", "program": new["program"]})),
        ("delete_program", json!({"id": program, "version": "*"})),
        ("check_program", json!({"id": program})),
        ("declare_program_legal", json!({"id": program, "version": "*", "legal": {}})),
        ("pause_program", json!({"id": program, "version": "*", "reason": "other"})),
        ("end_program", json!({"id": program, "version": "*", "reason": "other"})),
        ("list_program_units", json!({"id": program})),
        ("switch_unit_program", json!({"org_id": own_org, "id": program, "enabled": true})),
        ("get_program_report", json!({"id": program})),
        ("get_code", json!({"id": code})),
        ("search_code", json!({"code": format!("{SECRET}1")})),
        ("get_code_batch", json!({"id": batch})),
    ] {
        let answer = client.call_tool(tool(&format!("promotions.{name}"), args)).await.unwrap();
        let seen = format!("{answer:?}");
        assert_eq!(answer.is_error, Some(true), "{name}: {seen}");
        assert!(seen.contains("_not_found") && !seen.contains(SECRET), "{name}: {seen}");
    }
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn khach_thue_khong_cham_nhau() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .tenant("acme")
            .tenant("other")
            .user_in("acme", "ada", 0xada, &everything())
            .user_in("other", "bea", 0xbea, &everything())
            .build()
            .await
            .unwrap();
        app.clock().set(at(OPENING));
        let (acme, other) = (app.tenant("acme").await.unwrap(), app.tenant("other").await.unwrap());
        let (a, b) = (root_of(acme.id()).as_uuid(), root_of(other.id()).as_uuid());
        let them = seed(&app, "ada", a).await;
        // Hai khách cùng đặt một mã: không ai biết tới ai.
        untouchable(&app, "bea", &them, a, b).await;
        let ids = [
            ("id", them.program.clone()),
            ("program_id", them.program.clone()),
            ("org_id", a.to_string()),
        ];
        let leaks = leak_check(&app, "bea", SECRET, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        let (leaks, tried) = cursor_leak_check(&app, "ada", "bea", SECRET, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        assert!(tried >= 2, "{tried}");
    })
    .await
    .unwrap();
}

struct Branches {
    app: TestApp,
    tree: Tree,
}

async fn branches(test: &TestDatabase) -> Branches {
    let tree = Tree::planned();
    let all: Vec<(&str, Scope)> =
        everything().into_iter().map(|name| (name, Scope::Subtree)).collect();
    let shop = [("promotions.read", Scope::Subtree), ("promotions.publish", Scope::Subtree)];
    let app = builder(test)
        .user("boss", BOSS, &everything())
        .member("north", 0x1, tree.a, &all)
        .member("south", 0x2, tree.b, &all)
        .member("shop", 0x3, tree.a1, &shop)
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at(OPENING));
    let tree = tree.plant(&app.default_tenant()).await;
    settle_in(&app, tree.root.as_uuid(), json!({})).await;
    Branches { app, tree }
}

#[tokio::test]
async fn nhanh_khong_cham_nhau() {
    TestDatabase::run(async |test| {
        let Branches { app, tree } = branches(test).await;
        let them = seed(&app, "north", tree.a.as_uuid()).await;
        untouchable(&app, "south", &them, tree.a.as_uuid(), tree.b.as_uuid()).await;
        let ids = [("id", them.program.clone()), ("program_id", them.program.clone())];
        let leaks = branch_leak_check(&app, "south", SECRET, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        // Mã duy nhất trong cả tổ chức: nhánh kia đặt trùng thì bị từ chối, và chỉ biết là phải chọn mã khác.
        let body = json!({"org_id": tree.b.as_uuid(), "program": plan(json!({"trigger": "code"}))});
        let own = id(&ok(&app, "south", "POST", "/promotions/programs", Some(body)).await);
        let body = json!({"program_id": own, "code": format!("{SECRET}1"), "terms": {}});
        refused(
            &app,
            "south",
            "POST",
            "/promotions/codes",
            Some(body),
            (409, "promotions.code_exists"),
        )
        .await;
    })
    .await
    .unwrap();
}

/// Cửa hàng A1 thấy chương trình của nút trên, tự tắt cho mình; nơi khác không đổi. Nút gần nơi bán nhất quyết.
#[tokio::test]
async fn bat_tat_theo_nut() {
    TestDatabase::run(async |test| {
        let Branches { app, tree } = branches(test).await;
        let (_, goods) = goods_at(&app, "DV", 100_000, None, json!({"kind": "service"})).await;
        let program = runs_at(&app, tree.root.as_uuid(), json!({})).await;
        let off = async |org: OrgId| {
            let body = json!({"org_id": org.as_uuid(), "lines": [{"variant_id": goods, "quantity": 1}]});
            minor(&ok(&app, "boss", "POST", "/promotions/evaluate", Some(body)).await, "discount_minor")
        };
        let here = async || (off(tree.root).await, off(tree.a).await, off(tree.a1).await, off(tree.b).await);
        assert_eq!(here().await, (10_000, 10_000, 10_000, 10_000));
        let unit = |org: OrgId| format!("/promotions/units/{}/programs", org.as_uuid());
        let seen = call(&app, "shop", "GET", &unit(tree.a1), None).await.1;
        assert_eq!((&seen["data"][0]["id"], &seen["data"][0]["enabled"]), (&json!(program), &json!(true)));
        let own = format!("{}/{program}", unit(tree.a1));
        let wrong = refused(&app, "shop", "PUT", &own, Some(json!({"enabled": false})), (422, "validation_failed")).await;
        assert_eq!(problems(&wrong), ["reason:required"]);
        ok(&app, "shop", "PUT", &own, Some(json!({"enabled": false, "reason": "other"}))).await;
        assert_eq!(here().await, (10_000, 10_000, 0, 10_000));
        // Nút A tắt, cửa hàng A1 bật lại cho riêng mình.
        ok(&app, "north", "PUT", &format!("{}/{program}", unit(tree.a)), Some(json!({"enabled": false, "reason": "other"}))).await;
        ok(&app, "shop", "PUT", &own, Some(json!({"enabled": true}))).await;
        assert_eq!(here().await, (10_000, 0, 10_000, 10_000));
        // Cửa hàng không đụng được nút khác hay chính chương trình.
        for org in [tree.a, tree.b, tree.root] {
            let (status, _) = call(&app, "shop", "PUT", &format!("{}/{program}", unit(org)), Some(json!({"enabled": true}))).await;
            assert_eq!(status.as_u16(), 403);
        }
        let end = format!("/promotions/programs/{program}/end");
        refused(&app, "shop", "POST", &end, Some(json!({"reason": "other"})), (404, "promotions.program_not_found")).await;
        let units = call(&app, "boss", "GET", &format!("/promotions/programs/{program}/units"), None).await.1;
        assert_eq!(units["data"].as_array().unwrap().len(), 2);
        // Chương trình của nhánh A không tới nhánh B.
        let local = runs_at(&app, tree.a1.as_uuid(), json!({"title": "Riêng A1", "benefit": {"kind": "amount", "percent": null, "amount_minor": 7_000}})).await;
        assert_eq!(here().await, (10_000, 0, 17_000, 10_000));
        let to_b = format!("{}/{local}", unit(tree.b));
        refused(&app, "south", "PUT", &to_b, Some(json!({"enabled": true})), (404, "promotions.program_not_found")).await;
    })
    .await
    .unwrap();
}

/// Mỗi lệnh đòi đúng quyền của nó; người chỉ đọc thì đọc được chương trình mà không đọc được mã.
#[tokio::test]
async fn quyen_nao_viec_nay() {
    TestDatabase::run(async |test| {
        let app = people(builder(test))
            .user("writer", 0x111, &["promotions.read", "promotions.write"])
            .user("publisher", 0x222, &["promotions.read", "promotions.publish"])
            .user(
                "coder",
                0x333,
                &["promotions.read", "promotions.codes.manage", "promotions.codes.read"],
            );
        let store = stock_up(app.build().await.unwrap()).await;
        let program = store.runs(json!({"trigger": "code"})).await;
        let draft = id(&ok(
            &store,
            "writer",
            "POST",
            "/promotions/programs",
            Some(json!({"program": plan(json!({}))})),
        )
        .await);
        let new = json!({"program": plan(json!({}))});
        let of = |path: &str| format!("/promotions/programs/{draft}{path}");
        let code = json!({"program_id": program, "code": "ABC", "terms": {}});
        let org = root(&store).as_uuid();
        let commands: [(&str, String, Option<Value>, &str); 16] = [
            ("POST", "/promotions/programs".to_owned(), Some(new.clone()), "writer"),
            ("PUT", of(""), Some(new), "writer"),
            ("PUT", of("/legal"), Some(json!({})), "publisher"),
            ("POST", of("/activate"), None, "publisher"),
            ("POST", of("/pause"), Some(json!({"reason": "other"})), "publisher"),
            (
                "PUT",
                format!("/promotions/units/{org}/programs/{program}"),
                Some(json!({"enabled": true})),
                "publisher",
            ),
            ("POST", of("/end"), Some(json!({"reason": "other"})), "publisher"),
            ("POST", "/promotions/codes".to_owned(), Some(code), "coder"),
            ("POST", "/promotions/codes/search".to_owned(), Some(json!({"code": "ABC"})), "coder"),
            ("GET", "/promotions/codes".to_owned(), None, "coder"),
            (
                "POST",
                "/promotions/code-batches".to_owned(),
                Some(json!({"program_id": program, "key": "k", "quantity": 1})),
                "coder",
            ),
            ("PUT", format!("/promotions/settings/{org}"), Some(json!({})), "boss"),
            ("GET", "/promotions/programs".to_owned(), None, "reader"),
            ("GET", "/promotions/uses".to_owned(), None, "reader"),
            ("GET", "/promotions/code-batches".to_owned(), None, "reader"),
            ("GET", format!("/promotions/settings/{org}"), None, "reader"),
        ];
        for (verb, uri, body, allowed) in commands {
            let (status, _) = call(&store, "", verb, &uri, body.clone()).await;
            assert_eq!(status.as_u16(), 401, "{verb} {uri}");
            for who in ["nobody", "reader", "writer", "publisher", "coder"] {
                if who == allowed || (allowed == "reader" && who != "nobody") {
                    continue;
                }
                let (status, answer) = call(&store, who, verb, &uri, body.clone()).await;
                assert_eq!(
                    (status.as_u16(), &answer["code"]),
                    (403, &json!("permission_denied")),
                    "{who} {verb} {uri}"
                );
            }
            let (status, answer) = call(&store, allowed, verb, &uri, body).await;
            assert!(status.is_success(), "{allowed} {verb} {uri}: {answer}");
        }
    })
    .await
    .unwrap();
}
