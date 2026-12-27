//! Tài khoản bị xoá ở khách KHÁC (khách cha, nơi người đó đăng nhập): với `auth` và `privacy` thật, lượt dọn mỗi đêm phải tìm ra dấu của họ ở mọi module nghiệp vụ của khách này, bỏ đi, và không đụng tới người
//! còn tài khoản.

// Cả file dưới `tests/` là mã test: hỏng thì dừng ngay và nói rõ chỗ, như `cli.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_address::api::testing::FakeAdministrativeUnits;
use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::AllTenants;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::Method;
use autoxide_testkit::{ColumnSnapshot, TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

async fn app(test: &TestDatabase, apart: bool) -> TestApp {
    let mails = std::env::temp_dir().join(format!("axm-gone-{}", Uuid::now_v7()));
    TestApp::builder(test)
        .setting("AUTOXIDE_MAIL_FILE_DIR", &mails.display().to_string())
        .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
        // Chỉ dùng trong test.
        .setting("AUTOXIDE_SECRET_KEY", "khoa-chi-dung-trong-test-0123456789-abcdef")
        .setting("APP_CATALOG_LAW_PACK", "none")
        .tenant("parent")
        .child_tenant("child", "parent", apart)
        .principal_in("parent", "owner", Principal::with_all_permissions(Uuid::from_u128(0xd90)))
        .module(autoxide_mail::module())
        .module(autoxide_auth::module())
        .module(autoxide_privacy::module())
        .module(content::module())
        .module(menus::module())
        .module(engage::module())
        .module(catalog::module())
        .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::sample()))
        .module(customers::module())
        .module(inventory::module())
        .module(orders::module())
        .module(promotions::module())
        .module(shipping::module())
        .module(moderation::module())
        .build()
        .await
        .unwrap()
}

/// Lệnh của `who` ở khách của họ; phải thành công, trả `data`.
async fn call(app: &TestApp, who: &str, method: &str, uri: &str, body: Value) -> Value {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1{uri}")).token(who);
    request = request.header("if-match", "*");
    if !body.is_null() {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    assert!(answer.status_code().is_success(), "{who} {uri}: {}", answer.text());
    if answer.body().is_empty() { Value::Null } else { answer.json()["data"].clone() }
}

fn id(value: &Value) -> String {
    value["id"].as_str().unwrap_or_else(|| panic!("no id: {value}")).to_owned()
}

async fn two_days_later(app: &TestApp) {
    for _ in 0..8 {
        app.clock().advance(Duration::from_hours(6));
        while app.run_jobs().await.unwrap() > 0 || app.deliver_events().await.unwrap() > 0 {}
    }
}

/// `who` để lại dấu ở mọi module có ghi người làm.
async fn works(app: &TestApp, who: &str, org: Uuid) {
    let post = json!({"kind": "post", "locale": "vi", "title": format!("Bài của {who}")});
    call(app, who, "POST", "/content/entries", post).await;
    let fields = json!([{"key": "agree", "type": "consent", "required": true, "label": {"vi": "Tôi đồng ý cho xử lý thông tin."}}]);
    let form = json!({"key": who, "name": "Liên hệ", "org_id": org, "default_locale": "vi", "fields": fields,
        "success_message": {"vi": "Cảm ơn bạn!"}});
    call(app, who, "POST", "/engage/forms", form).await;
    let goods = json!({"kind": "physical", "org_id": org, "tax_category": "vat.standard_reducible",
        "translations": [{"locale": "vi", "name": format!("Hàng {who}"), "unit": "cái"}],
        "variants": [{"sku": format!("SP-{who}"), "price": {"amount_minor": 100_000}, "weight_grams": 500}]});
    let goods = call(app, who, "POST", "/catalog/products", goods).await;
    let variant = id(&goods["variants"][0]);
    call(app, who, "POST", &format!("/catalog/products/{}/put-on-sale", id(&goods)), Value::Null)
        .await;
    let house = json!({"code": who.to_uppercase(), "name": "Kho", "org_id": org});
    let house = id(&call(app, who, "POST", "/inventory/warehouses", house).await);
    let stock = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": variant, "quantity": 9}]});
    call(app, who, "POST", "/inventory/movements", stock).await;
    let buyer =
        json!({"name": "Ada Example", "email": format!("{who}-buyer@example.com"), "org_id": org});
    let buyer = id(&call(app, who, "POST", "/customers", buyer).await);
    call(app, who, "POST", &format!("/customers/{buyer}/notes"), json!({"body": "Gọi buổi sáng."}))
        .await;
    let service = json!({"org_id": org, "service": {"name": format!("Giao {who}"), "kind": "own"}});
    let service = id(&call(app, who, "POST", "/shipping/services", service).await);
    let fees = json!({"rates": [{"fee_minor": 30_000, "min_days": 1, "max_days": 3}]});
    call(app, who, "POST", &format!("/shipping/services/{service}/tariffs"), fees).await;
    let order = json!({"key": who, "org_id": org, "name": "Ada Example", "phone": "0912345678",
        "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "lines": [{"variant_id": variant, "quantity": 1}],
        "shipping_method": format!("shipping:{service}"), "payment_method": "cod"});
    let order = id(&call(app, who, "POST", "/orders", order).await);
    call(app, who, "POST", &format!("/orders/{order}/confirm"), Value::Null).await;
    call(app, who, "POST", "/shipping/parcels", json!({"order_id": order})).await;
    let program = json!({"org_id": org, "program": {"name": format!("Giảm {who}"), "title": "Giảm 10%",
        "benefit": {"kind": "percent", "percent": "10"}, "starts_at": "2099-01-01T00:00:00Z", "ends_at": "2099-01-02T00:00:00Z"}});
    call(app, who, "POST", "/promotions/programs", program).await;
}

/// Một bảng và các cột có thể mang ID người của nó; `true`: ID nằm trong một đoạn chữ.
type Table = (String, Vec<(String, bool)>);

/// Bảng nghiệp vụ nào còn giữ `user` ở một cột ID người, đọc thẳng lược đồ: không tin danh sách module tự nêu. Trả `bảng.cột`.
async fn traces(everyone: &AllTenants<'_>, schema: &[Table], user: Uuid) -> Vec<String> {
    let mut found = Vec::new();
    for (table, columns) in schema {
        for (column, text) in columns {
            // `engage` giữ ID vài ngày trong một dấu "đã quên", để bình luận đang gửi dở lúc xoá không sống lại.
            let marked = table == "engage_comment_account";
            let unless = if marked { " AND forgotten_at IS NULL" } else { "" };
            let count = format!("SELECT count(*) AS total FROM {table} WHERE {column}");
            let read = everyone.read_latest();
            // Người đặt lịch gửi bản tin nằm trong một bản chép quyền (chữ JSON), không phải trong cột kiểu ID.
            let rows = if *text {
                read.sql(&format!("{count} LIKE :user"))
                    .bind("user", format!("%{user}%"))
                    .all()
                    .await
            } else {
                read.sql(&format!("{count} = :user{unless}")).bind("user", user).all().await
            };
            let rows: Vec<(i64,)> = rows.unwrap();
            if rows[0].0 > 0 {
                found.push(format!("{table}.{column}"));
            }
        }
    }
    found
}

/// Mọi cột có thể mang ID người trong bảng của các module nghiệp vụ. Bảng event, job là sổ của core, có hạn riêng.
async fn person_columns(tenant: &TenantContext) -> Vec<Table> {
    const OURS: [&str; 9] = [
        "catalog_",
        "content_",
        "customers_",
        "engage_",
        "inventory_",
        "menus_",
        "orders_",
        "promotions_",
        "shipping_",
    ];
    let ours = |name: &str| {
        OURS.iter().any(|own| name.starts_with(own))
            && !["_events", "_event_deliveries", "_jobs", "_migrations"]
                .iter()
                .any(|end| name.ends_with(end))
    };
    let snapshot = autoxide_testkit::schema_snapshot_where(tenant.database(), ours).await.unwrap();
    let mut found = Vec::new();
    for table in snapshot.tables {
        let person = |name: &str| name.ends_with("_by") || name == "user_id" || name == "author_id";
        // `promised_by` là một ngày.
        let person =
            |column: &ColumnSnapshot| person(&column.name) && !column.kind.contains("date");
        let columns = table.columns.iter().filter(|column| person(column));
        let text =
            |kind: &str| !kind.contains("uuid") && (kind.contains("text") || kind.contains("char"));
        let columns = columns.map(|column| (column.name.clone(), text(&column.kind)));
        found.push((table.name.clone(), columns.collect()));
    }
    found
}

async fn check(test: &TestDatabase, apart: bool) {
    let app = app(test, apart).await;
    let (parent, child) = (app.tenant("parent").await.unwrap(), app.tenant("child").await.unwrap());
    let accounts = app.api::<dyn Accounts>().unwrap();
    let mut users = Vec::new();
    for name in ["leaves", "stays"] {
        let account = NewAccount::new(format!("{name}@example.com"), name);
        let user = accounts.create(&parent, account).await.unwrap().id;
        app.users().set(name, Principal::with_all_permissions(user).in_tenant(child.id()));
        works(&app, name, root_of(child.id()).as_uuid()).await;
        users.push(user);
    }
    let [leaves, stays] = users.try_into().unwrap();
    let everyone = autoxide_testkit::all_tenants(child.database());
    let schema = person_columns(&child).await;
    let before = traces(&everyone, &schema, leaves).await;
    for module in [
        "catalog_",
        "content_",
        "customers_",
        "engage_",
        "inventory_",
        "orders_",
        "promotions_",
        "shipping_",
    ] {
        assert!(before.iter().any(|place| place.starts_with(module)), "{module}: {before:?}");
    }
    let same = traces(&everyone, &schema, stays).await;

    // Tài khoản còn thì không ai bị dọn.
    two_days_later(&app).await;
    assert_eq!(traces(&everyone, &schema, leaves).await, before);
    call(&app, "owner", "DELETE", &format!("/auth/users/{leaves}"), Value::Null).await;
    two_days_later(&app).await;
    let people = app.people_with_data(&child).await.unwrap();
    assert!(!people.contains(&leaves) && people.contains(&stays), "{people:?}");
    assert_eq!(traces(&everyone, &schema, leaves).await, Vec::<String>::new());
    assert_eq!(traces(&everyone, &schema, stays).await, same, "người còn tài khoản không mất gì");
}

#[tokio::test]
async fn khach_con_chung_database() {
    TestDatabase::run(async |test| check(test, false).await).await.unwrap();
}

#[tokio::test]
async fn khach_con_database_rieng() {
    TestDatabase::run(async |test| check(test, true).await).await.unwrap();
}
