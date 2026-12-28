//! Cách ly: khách thuê này không thấy, không chạm được gì của khách thuê kia; trong một khách thuê, người của nhánh này không thấy của nhánh kia. Cả
//! lệnh ghi, lệnh đọc qua `POST` và tool MCP.

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::{OrgId, OrgTree};
use autoxide_testkit::{branch_leak_check, cursor_leak_check, leak_check, tool};

use super::*;

const SECRET: &str = "BIMATCUAA";

/// Đủ mọi loại dữ liệu mang chữ [`SECRET`], do `who` tạo.
struct Seeded {
    customer: String,
    address: String,
    note: String,
    group: String,
    label: String,
}

async fn seed(app: &TestApp, who: &str) -> Seeded {
    let body = json!({"name": SECRET, "email": "bimatcuaa@example.com", "phone": "0912345678"});
    let customer = customer(app, who, body).await;
    let made =
        async |uri: String, body: Value| text(&ok(app, "POST", &uri, who, Some(body)).await["id"]);
    let address = made(format!("/{customer}/addresses"), address(SECRET)).await;
    let note = made(format!("/{customer}/notes"), json!({ "body": SECRET })).await;
    let group = made("/groups".to_owned(), json!({ "name": SECRET })).await;
    let label = made("/labels".to_owned(), json!({ "name": SECRET })).await;
    for record in [format!("/groups/{group}"), format!("/labels/{label}")] {
        ok(app, "POST", &format!("{record}/members"), who, Some(json!({"add": [customer]}))).await;
    }
    Seeded { customer, address, note, group, label }
}

/// Mọi thứ `who` làm được với dữ liệu của người khác: không gì cả, và không câu trả lời nào nói nó tồn tại.
async fn untouchable(app: &TestApp, who: &str, them: &Seeded) {
    let own = customer(app, who, json!({"name": "Của tôi"})).await;
    let my_group = text(&ok(app, "POST", "/groups", who, Some(json!({"name": "G"}))).await["id"]);
    let Seeded { customer: id, address: place, note, group, label } = them;
    let (name, add) = (json!({"name": "Chiếm"}), json!({"add": [own]}));
    let merge = |source: &str| {
        Some(json!({"source_id": source, "source_version": "*", "account_verified": true}))
    };
    for (method, uri, body) in [
        ("GET", format!("/{id}"), None),
        ("PATCH", format!("/{id}"), Some(name.clone())),
        ("DELETE", format!("/{id}"), None),
        ("DELETE", format!("/{id}?lose_loyalty=true"), None),
        ("DELETE", format!("/{id}/account"), None),
        ("GET", format!("/{id}/duplicates"), None),
        ("GET", format!("/{id}/addresses"), None),
        ("GET", format!("/{id}/addresses/{place}"), None),
        ("POST", format!("/{id}/addresses"), Some(super::address("x"))),
        ("PATCH", format!("/{id}/addresses/{place}"), Some(json!({"recipient_name": "x"}))),
        ("DELETE", format!("/{id}/addresses/{place}"), None),
        ("GET", format!("/{own}/addresses/{place}"), None),
        ("GET", format!("/{id}/notes"), None),
        ("POST", format!("/{id}/notes"), Some(json!({"body": "x"}))),
        ("PATCH", format!("/{id}/notes/{note}"), Some(json!({"body": "x"}))),
        ("DELETE", format!("/{own}/notes/{note}"), None),
        ("GET", format!("/groups/{group}"), None),
        ("PATCH", format!("/groups/{group}"), Some(name.clone())),
        ("DELETE", format!("/groups/{group}"), None),
        ("POST", format!("/groups/{group}/members"), Some(add.clone())),
        ("GET", format!("/labels/{label}"), None),
        ("PATCH", format!("/labels/{label}"), Some(name.clone())),
        ("DELETE", format!("/labels/{label}"), None),
        ("POST", format!("/labels/{label}/members"), Some(add.clone())),
    ] {
        let answer = refused(app, method, &uri, who, body).await;
        assert_eq!(answer.0, 404, "{method} {uri}: {answer:?}");
    }
    for (kept, source) in [(id, &own), (&own, id)] {
        let request = app.post(&format!("{API}/{kept}/merge")).token(who).header("if-match", "*");
        let answer = request.json(merge(source).unwrap()).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND, "{}", answer.text());
    }
    let taken = json!({ "add": [id] });
    let answer =
        refused(app, "POST", &format!("/groups/{my_group}/members"), who, Some(taken)).await;
    assert_eq!(answer.2, ["add[0]:not_found"]);
    for q in [SECRET, "bimatcuaa@example.com", "0912345678"] {
        assert_eq!(
            ok(app, "POST", "/search", who, Some(json!({ "q": q }))).await,
            json!([]),
            "{q}"
        );
    }
    for filter in [format!("group_id={group}"), format!("label_id={label}")] {
        assert_eq!(ok(app, "GET", &format!("?{filter}"), who, None).await, json!([]));
    }
    let file = app.get(&format!("{API}/export")).token(who).send().await.unwrap();
    assert!(file.status_code().is_success() && !file.text().contains(SECRET));

    let client = app.mcp(who).await.unwrap();
    for (name, args) in [
        ("get_customer", json!({ "id": id })),
        ("update_customer", json!({"id": id, "version": "*", "name": "Chiếm"})),
        ("delete_customer", json!({"id": id, "version": "*"})),
        ("delete_customer", json!({"id": id, "version": "*", "lose_loyalty": true})),
        ("detach_account", json!({"id": id, "version": "*"})),
        ("list_duplicates", json!({ "customer_id": id })),
        (
            "merge_customers",
            json!({"id": own, "version": "*", "source_id": id, "source_version": "*"}),
        ),
        ("list_addresses", json!({ "customer_id": id })),
        ("get_address", json!({"customer_id": id, "id": place})),
        ("get_address", json!({"customer_id": own, "id": place})),
        (
            "update_address",
            json!({"customer_id": id, "id": place, "version": "*", "recipient_name": "x"}),
        ),
        ("delete_address", json!({"customer_id": id, "id": place, "version": "*"})),
        ("list_notes", json!({ "customer_id": id })),
        ("create_note", json!({"customer_id": id, "body": "x"})),
        ("update_note", json!({"customer_id": id, "id": note, "version": "*", "body": "x"})),
        ("delete_note", json!({"customer_id": id, "id": note, "version": "*"})),
        ("get_group", json!({ "id": group })),
        ("update_group", json!({"id": group, "version": "*", "name": "x"})),
        ("delete_group", json!({"id": group, "version": "*"})),
        ("change_group_members", json!({"id": group, "add": [own]})),
        ("change_group_members", json!({"id": my_group, "add": [id]})),
        ("get_label", json!({ "id": label })),
        ("update_label", json!({"id": label, "version": "*", "name": "x"})),
        ("delete_label", json!({"id": label, "version": "*"})),
        ("change_label_members", json!({"id": label, "add": [own]})),
    ] {
        let answer = client.call_tool(tool(&format!("customers.{name}"), args)).await.unwrap();
        assert_eq!(answer.is_error, Some(true), "{name}");
        assert!(!serde_json::to_string(&answer).unwrap().contains(SECRET), "{name}");
    }
    for (name, args) in [
        ("list_customers", json!({})),
        ("search_customers", json!({ "q": SECRET })),
        ("list_groups", json!({})),
        ("list_labels", json!({})),
    ] {
        let answer = client.call_tool(tool(&format!("customers.{name}"), args)).await.unwrap();
        assert_ne!(answer.is_error, Some(true), "{name}");
        let data = serde_json::to_string(&answer.structured_content).unwrap();
        assert!(!data.contains(SECRET), "{name}");
    }
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn khach_thue_nay_khong_thay_cua_khach_thue_kia() {
    TestDatabase::run(async |test| {
        let app = builder(test)
            .tenant("a")
            .tenant("c")
            .tenant_dedicated("b")
            .user_in("a", "admin-a", 1, &ALL)
            .user_in("b", "admin-b", 1, &ALL)
            .user_in("c", "admin-c", 1, &ALL)
            .build()
            .await
            .unwrap();
        let them = seed(&app, "admin-a").await;
        ok(&app, "PATCH", "/me", "admin-a", Some(json!({"name": SECRET, "phone": "0911111111"})))
            .await;
        ok(&app, "POST", "/me/addresses", "admin-a", Some(address(SECRET))).await;
        let ids = [("id", them.customer.clone()), ("address_id", them.address.clone())];
        for other in ["admin-b", "admin-c"] {
            let leaks = leak_check(&app, other, SECRET, &ids).await.unwrap();
            assert_eq!(leaks, Vec::<String>::new());
            let leaks = cursor_leak_check(&app, "admin-a", other, SECRET, &ids).await.unwrap();
            assert_eq!(leaks.0, Vec::<String>::new());
            untouchable(&app, other, &them).await;
            // Cùng một tài khoản (cùng ID) ở khách thuê khác: chưa có hồ sơ ở đây.
            assert_eq!(refused(&app, "GET", "/me", other, None).await.0, 404);
            // Email đã có ở khách thuê kia vẫn dùng được: chống trùng chỉ trong một khách thuê.
            customer(
                &app,
                other,
                json!({"name": "X", "email": "bimatcuaa@example.com", "phone": "0912345678"}),
            )
            .await;
        }
        assert_eq!(
            ok(&app, "GET", &format!("/{}", them.customer), "admin-a", None).await["name"],
            SECRET
        );
    })
    .await
    .unwrap();
}

/// Khách `acme`: gốc → Bắc, Nam; mỗi nhánh một người đủ quyền ở nhánh mình, một người ở gốc.
struct Branches {
    app: TestApp,
    north: Uuid,
    south: Uuid,
}

impl Branches {
    async fn new(test: &TestDatabase) -> Branches {
        let units = [OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7())];
        let all: Vec<(&str, Scope)> = ALL.iter().map(|name| (*name, Scope::Subtree)).collect();
        let app = builder(test)
            .user("boss", 1, &ALL)
            .member("north", 2, units[0], &all)
            .member("south", 3, units[1], &all)
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let write = autoxide_testkit::all_tenants(tenant.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
        for unit in units {
            OrgTree::insert(&write, tenant.id(), unit, root, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let [north, south] = units.map(|unit| unit.as_uuid());
        Branches { app, north, south }
    }
}

#[tokio::test]
async fn nhanh_nay_khong_thay_cua_nhanh_kia() {
    TestDatabase::run(async |test| {
        let Branches { app, north, south } = Branches::new(test).await;
        let them = seed(&app, "north").await;
        let ids = [("id", them.customer.clone()), ("address_id", them.address.clone())];
        let leaks = branch_leak_check(&app, "south", SECRET, &ids).await.unwrap();
        assert_eq!(leaks, Vec::<String>::new());
        untouchable(&app, "south", &them).await;
        // Khoá chống trùng là của cả khách thuê: nhân viên nhánh kia biết "đã có", không biết là ai.
        let same = json!({"name": "X", "email": "bimatcuaa@example.com"});
        let (status, answer) = call(&app, "POST", "", "south", Some(same)).await;
        assert_eq!((status.as_u16(), &answer["code"]), (409, &json!("customers.email_taken")));
        assert!(
            !answer.to_string().contains(&them.customer) && !answer.to_string().contains(SECRET),
            "{answer}"
        );
        // Tạo ở nhánh khác: từ chối. Người ở gốc thấy cả hai.
        let there = json!({"name": "X", "org_id": north});
        assert_eq!(refused(&app, "POST", "", "south", Some(there)).await.1, "org_out_of_scope");
        assert_eq!(
            ok(&app, "GET", &format!("/{}", them.customer), "boss", None).await["org_id"],
            json!(north)
        );
        assert_eq!(
            names(&ok(&app, "GET", &format!("?org_id={south}"), "boss", None).await),
            ["Của tôi"]
        );
    })
    .await
    .unwrap();
}

/// Nhóm của gốc dùng được cho khách mọi nhánh; nhóm của nhánh này không dùng cho khách nhánh kia, kể cả khi người gán thấy cả hai.
#[tokio::test]
async fn nhom_chi_dung_cho_nut_cua_no_va_nut_duoi() {
    TestDatabase::run(async |test| {
        let Branches { app, north, south } = Branches::new(test).await;
        let body = |name: &str, org: Uuid| Some(json!({"name": name, "org_id": org}));
        let root = app.default_tenant().id().as_uuid();
        let mut ids = Vec::new();
        for (org, name) in [(root, "Chung"), (north, "Bắc")] {
            ids.push(text(&ok(&app, "POST", "/groups", "boss", body(name, org)).await["id"]));
        }
        let customer = text(&ok(&app, "POST", "", "boss", body("Ada", south)).await["id"]);
        let add = Some(json!({ "add": [customer] }));
        ok(&app, "POST", &format!("/groups/{}/members", ids[0]), "boss", add.clone()).await;
        let wrong =
            refused(&app, "POST", &format!("/groups/{}/members", ids[1]), "boss", add.clone())
                .await;
        assert_eq!(wrong.2, ["add[0]:unit"]);
        // Người chỉ quản một nhánh không xếp ai vào nhóm của gốc: nhóm đó quyết giá cả chuỗi.
        assert_eq!(
            refused(&app, "POST", &format!("/groups/{}/members", ids[0]), "south", add).await.0,
            404
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bang_theo_dung_luat() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        let connection = test.connect().await.unwrap();
        let names = app.module_names();
        let ownership =
            autoxide_testkit::schema_ownership_violations(&connection, &names).await.unwrap();
        assert_eq!(ownership, Vec::<String>::new());
        let snapshot = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
        let tenancy =
            autoxide_testkit::schema_tenancy_violations(&snapshot, &app.control_plane_tables());
        assert_eq!(tenancy, Vec::<String>::new());
    })
    .await
    .unwrap();
}
