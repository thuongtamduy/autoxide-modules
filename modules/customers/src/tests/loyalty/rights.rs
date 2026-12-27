//! Quyền và cách ly của chương trình: chi nhánh kia, khách thuê kia, người thiếu quyền, AI agent.

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::tenancy::OrgTree;
use autoxide_testkit::{branch_leak_check, leak_check, tool};

use super::*;

const SECRET: &str = "BIMATHOIVIEN";

/// Hội viên của người khác, đủ mọi thứ mang chữ [`SECRET`].
async fn seed(club: &Club, who: &str) -> Uuid {
    let id =
        customer(club, who, json!({"name": SECRET, "email": "bimathoivien@example.com"})).await;
    let body = |extra: Value| Some(extra);
    ok(club, "POST", &format!("/{id}/membership"), who, body(json!({"agreed": true}))).await;
    let points = json!({"key": SECRET, "points": 77_123, "reason": "other", "note": SECRET});
    ok(club, "POST", &format!("/{id}/points"), who, body(points)).await;
    uuid(&id)
}

/// `who` không làm được gì với hội viên `id`, và không câu trả lời nào nói người đó có thật.
async fn untouchable(club: &Club, who: &str, id: Uuid) {
    let points = json!({"key": "k", "points": 5, "reason": "other", "note": "x"});
    for (method, uri, body) in [
        ("GET", format!("/{id}/membership"), None),
        ("POST", format!("/{id}/membership"), Some(json!({"agreed": true}))),
        ("DELETE", format!("/{id}/membership"), None),
        ("GET", format!("/{id}/points"), None),
        ("POST", format!("/{id}/points"), Some(points.clone())),
        ("PUT", format!("/{id}/tier"), Some(json!({"tier_id": null, "note": "x"}))),
        ("GET", format!("/{id}/tier-changes"), None),
    ] {
        let answer = refused(club, method, &uri, who, body).await;
        assert_eq!(
            (answer.0, answer.1.as_str()),
            (404, "customers.customer_not_found"),
            "{method} {uri}"
        );
    }
    assert!(!ok(club, "GET", "/members", who, None).await.to_string().contains("77123"));
    for name in [id.to_string(), "bimathoivien@example.com".to_owned()] {
        let body = json!({"csv": format!("customer,points\n{name},5"), "key": "k", "note": "x", "enrol": true});
        let found = refused(club, "POST", "/points/import", who, Some(body)).await;
        assert_eq!(found.2, ["lines.2.customer:not_found"], "{name}");
    }
    let client = club.mcp(who).await.unwrap();
    for (name, args) in [
        ("get_customer_membership", json!({ "id": id })),
        ("enrol_customer", json!({"id": id, "agreed": true})),
        ("end_customer_membership", json!({ "id": id })),
        ("list_customer_points", json!({ "customer_id": id })),
        (
            "adjust_customer_points",
            json!({"id": id, "key": "k", "points": 5, "reason": "other", "note": "x"}),
        ),
        ("set_customer_tier", json!({"id": id, "tier_id": null, "note": "x"})),
        ("list_customer_tier_changes", json!({ "customer_id": id })),
    ] {
        let answer = client.call_tool(tool(&format!("customers.{name}"), args)).await.unwrap();
        assert_eq!(answer.is_error, Some(true), "{name}");
        assert!(!serde_json::to_string(&answer).unwrap().contains(SECRET), "{name}");
    }
    let answer = client.call_tool(tool("customers.list_members", json!({}))).await.unwrap();
    assert!(!serde_json::to_string(&answer).unwrap().contains("77123"));
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn hai_khach_thue() {
    TestDatabase::run(async |test| {
        test.clock().set(at(OPENING));
        let app = builder(test).tenant("a").tenant_dedicated("b").tenant("c");
        let app = app.user_in("a", "admin-a", 1, &ALL).user_in("b", "admin-b", 1, &ALL);
        let mut club = Club::over(app.user_in("c", "admin-c", 1, &ALL).build().await.unwrap());
        club.clock().set(at(OPENING));
        let mut shops = Vec::new();
        for (slug, who) in [("a", "admin-a"), ("b", "admin-b"), ("c", "admin-c")] {
            let name = if slug == "a" { SECRET } else { "Hội" };
            ok(&club, "POST", "/loyalty/versions", who, Some(rules(json!({ "name": name })))).await;
            shops.push((club.app.tenant(slug).await.unwrap(), who));
        }
        let ada = seed(&club, "admin-a").await;
        for (tenant, who) in &shops[1..] {
            let ids = [("id", ada.to_string())];
            assert_eq!(leak_check(&club, who, SECRET, &ids).await.unwrap(), Vec::<String>::new());
            untouchable(&club, who, ada).await;
            let versions = ok(&club, "GET", "/loyalty/versions", who, None).await;
            assert_eq!(names(&versions), ["Hội"]);
            // Module khác hỏi thay: khách thuê kia không trả được bằng điểm của Ada.
            club.go(tenant, who);
            assert_eq!(club.price(ada, 5, &[goods(100_000)], true).await.unwrap(), None);
            assert!(club.places(ada, &[goods(100_000)], 5).await.is_err());
        }
        club.go(&shops[0].0, "admin-a");
        assert_eq!(club.points(ada).await, 77_123);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Chi nhánh kia không thấy; chương trình là của cả khách thuê nên quyền ở một chi nhánh không sửa được quy tắc, không xem được con số chung.
#[tokio::test]
async fn hai_chi_nhanh() {
    TestDatabase::run(async |test| {
        test.clock().set(at(OPENING));
        let units = [OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7())];
        let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = builder(test).user("boss", 1, &ALL).member("north", 2, units[0], &all);
        let club = Club::over(app.member("south", 3, units[1], &all).build().await.unwrap());
        club.clock().set(at(OPENING));
        let tenant = club.default_tenant();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        for unit in units {
            OrgTree::insert(&write, tenant.id(), unit, root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
        let ada = seed(&club, "north").await;
        let ids = [("id", ada.to_string())];
        assert_eq!(
            branch_leak_check(&club, "south", SECRET, &ids).await.unwrap(),
            Vec::<String>::new()
        );
        untouchable(&club, "south", ada).await;
        let next = Some(rules(json!({"starts_on": "2026-09-01"})));
        for (method, uri, body) in [
            ("POST", "/loyalty/versions".to_owned(), next),
            ("GET", "/loyalty/report".to_owned(), None),
        ] {
            let found = refused(&club, method, &uri, "north", body).await;
            assert_eq!((found.0, found.1.as_str()), (403, "org_out_of_scope"), "{method} {uri}");
        }
        assert_eq!(ok(&club, "GET", "/members", "north", None).await[0]["points"], 77_123);
        assert_eq!(ok(&club, "GET", "/members", "boss", None).await.as_array().unwrap().len(), 1);
        club.audit().await;
    })
    .await
    .unwrap();
}

/// Mỗi lệnh đòi đúng quyền của nó; có mọi quyền khác cũng không thay được.
#[tokio::test]
async fn dung_quyen() {
    TestDatabase::run(async |test| {
        test.clock().set(at(OPENING));
        let without =
            |gone: &str| ALL.iter().copied().filter(|name| *name != gone).collect::<Vec<_>>();
        let mut app = builder(test).user("boss", 1, &ALL);
        for (at, name) in [
            "customers.read",
            "customers.write",
            "customers.loyalty.adjust",
            "customers.loyalty.manage",
        ]
        .into_iter()
        .enumerate()
        {
            app = app.user(name, 0x100 + u128::try_from(at).unwrap(), &without(name));
        }
        let club = Club::over(app.build().await.unwrap());
        club.clock().set(at(OPENING));
        let version = ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 10).await;
        let points = json!({"key": "k", "points": 5, "reason": "other", "note": "x"});
        let file = json!({"csv": format!("customer,points\n{ada},5"), "key": "k", "note": "x"});
        let next = rules(json!({"starts_on": "2026-09-01"}));
        for (who, method, uri, body) in [
            ("customers.read", "GET", "/members".to_owned(), None),
            ("customers.read", "GET", format!("/{ada}/membership"), None),
            ("customers.read", "GET", format!("/{ada}/points"), None),
            ("customers.read", "GET", format!("/{ada}/tier-changes"), None),
            (
                "customers.read",
                "PUT",
                format!("/{ada}/tier"),
                Some(json!({"tier_id": null, "note": "x"})),
            ),
            (
                "customers.write",
                "POST",
                format!("/{ada}/membership"),
                Some(json!({"agreed": true})),
            ),
            ("customers.loyalty.adjust", "DELETE", format!("/{ada}/membership"), None),
            ("customers.loyalty.adjust", "POST", format!("/{ada}/points"), Some(points)),
            (
                "customers.loyalty.adjust",
                "PUT",
                format!("/{ada}/tier"),
                Some(json!({"tier_id": null, "note": "x"})),
            ),
            ("customers.loyalty.adjust", "POST", "/points/import".to_owned(), Some(file)),
            ("customers.loyalty.manage", "POST", "/loyalty/versions".to_owned(), Some(next)),
            ("customers.loyalty.manage", "GET", "/loyalty/report".to_owned(), None),
            (
                "customers.loyalty.manage",
                "DELETE",
                format!("/loyalty/versions/{}", text(&version["id"])),
                None,
            ),
        ] {
            let (status, answer) = call_at(&club, method, &uri, who, body, Some("x")).await;
            assert_eq!(
                (status.as_u16(), &answer["code"]),
                (403, &json!("permission_denied")),
                "{who}: {method} {uri}"
            );
        }
        assert_eq!(club.points(ada).await, 10);
    })
    .await
    .unwrap();
}

/// AI agent có mọi quyền: điểm, hạng, quy tắc, cho rời chương trình đều chờ người; cả file số dư thì không gửi được.
#[tokio::test]
async fn agent_cho_nguoi_duyet() {
    TestDatabase::run(async |test| {
        test.clock().set(at(OPENING));
        let agent = Principal::new(Uuid::from_u128(0xa1), ALL.map(str::to_owned));
        let agent = agent.with_actor_kind(ActorKind::Agent);
        let app = builder(test).user("boss", 1, &ALL).principal("agent", agent);
        let club = Club::over(app.build().await.unwrap());
        club.clock().set(at(OPENING));
        ok(&club, "POST", "/loyalty/versions", "boss", Some(rules(json!({})))).await;
        let ada = club.member("Ada").await;
        club.gives(ada, 10).await;
        let shown = ok(&club, "GET", "/public/loyalty", "", None).await;
        let points = json!({"key": "k", "points": 5, "reason": "other", "note": "x"});
        let gold =
            json!({"tier_id": shown["tiers"][1]["tier_id"], "until": "2026-12-31", "note": "x"});
        let next = rules(json!({"starts_on": "2026-09-01"}));
        let file = json!({"csv": format!("customer,points\n{ada},5"), "key": "k", "note": "x"});
        for (method, uri, body) in [
            ("POST", format!("/{ada}/points"), Some(points.clone())),
            ("PUT", format!("/{ada}/tier"), Some(gold.clone())),
            ("DELETE", format!("/{ada}/membership"), None),
            ("POST", "/loyalty/versions".to_owned(), Some(next.clone())),
            ("POST", "/points/import".to_owned(), Some(file)),
        ] {
            let (status, answer) = call(&club, method, &uri, "agent", body).await;
            let done = status.is_success() && status.as_u16() != 202;
            assert!(!done, "{method} {uri}: {status:?} {answer}");
        }
        let client = club.mcp("agent").await.unwrap();
        let with_id = |mut body: Value| {
            body["id"] = json!(ada);
            body
        };
        for (name, args) in [
            ("adjust_customer_points", with_id(points)),
            ("set_customer_tier", with_id(gold)),
            ("end_customer_membership", json!({ "id": ada })),
            ("create_loyalty_version", next),
        ] {
            client.call_tool(tool(&format!("customers.{name}"), args)).await.unwrap();
        }
        // Đọc thì được.
        let read =
            client.call_tool(tool("customers.get_customer_membership", json!({ "id": ada })));
        assert_ne!(read.await.unwrap().is_error, Some(true));
        client.cancel().await.unwrap();
        let seen = club.seen(ada).await;
        assert_eq!((&seen["points"], &seen["tier"]), (&json!(10), &Value::Null));
        assert_eq!(
            ok(&club, "GET", "/loyalty/versions", "boss", None).await.as_array().unwrap().len(),
            1
        );
    })
    .await
    .unwrap();
}
