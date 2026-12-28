//! Tài khoản bị xoá ở khách KHÁC (khách cha, nơi người đó đăng nhập): với `auth` và `privacy` thật, lượt dọn mỗi đêm phải tìm ra dấu của họ ở mọi module nghiệp vụ của khách này, bỏ đi, và không đụng tới người
//! còn tài khoản.

// Cả file dưới `tests/` là mã test: hỏng thì dừng ngay và nói rõ chỗ, như `cli.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_address::api::testing::FakeAdministrativeUnits;
use autoxide_auth::api::{Accounts, NewAccount};
use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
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
    points(app, who, &buyer).await;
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

/// Bộ quy tắc điểm của `who`, và việc họ làm cho hội viên `buyer`: cho vào, cộng điểm, đặt hạng.
async fn points(app: &TestApp, who: &str, buyer: &str) {
    // Mỗi ngày bắt đầu chỉ có một bộ: người đầu soạn bộ của hôm nay (giờ Việt Nam), người sau soạn bộ còn chờ.
    let known = call(app, who, "GET", "/customers/loyalty/versions", Value::Null).await;
    let today = json!((app.clock().now() + Duration::from_hours(7)).date_utc());
    let first = known.as_array().unwrap().is_empty();
    let starts = if first { today } else { json!("2099-01-01") };
    let rules = json!({"starts_on": starts, "ends_on": "2999-12-31", "name": "Hội bạn", "terms": "Mua hàng thì có điểm.",
        "seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ", "seller_phone": "0912 000 000", "area": "Toàn quốc",
        "earn_points": 1, "earn_per_minor": 10_000, "point_value_minor": 100, "worse_reason": "Cơ quan nhà nước yêu cầu",
        "tiers": [{"name": "Bạc", "threshold": 1_000_000}]});
    call(app, who, "POST", "/customers/loyalty/versions", rules).await;
    let joins =
        json!({"agreed": true, "birth_date": "1990-01-01", "identity_number": "001090000123"});
    call(app, who, "POST", &format!("/customers/{buyer}/membership"), joins.clone()).await;
    let gift = json!({"key": who, "points": 5, "reason": "goodwill", "note": "x"});
    call(app, who, "POST", &format!("/customers/{buyer}/points"), gift).await;
    let seen = call(app, who, "GET", "/customers/public/loyalty", Value::Null).await;
    let until = (app.clock().now() + Duration::from_days(300)).date_utc();
    let tier = json!({"tier_id": seen["tiers"][0]["tier_id"], "until": until, "note": "x"});
    call(app, who, "PUT", &format!("/customers/{buyer}/tier"), tier).await;
    // Và chính họ là hội viên.
    call(app, who, "PATCH", "/customers/me", json!({"name": "Ada"})).await;
    call(app, who, "POST", "/customers/me/membership", joins).await;
}

/// Thêm: bài sửa rồi hẹn đăng, bản tin, thùng rác, chuyển kho, kiểm kê; và chính `who` là người mua, có giỏ, đơn, trả hàng, tiền thu hộ, mã giảm giá, lệnh ẩn theo luật.
async fn more(app: &TestApp, who: &str, org: Uuid) {
    let post = call(
        app,
        who,
        "POST",
        "/content/entries",
        json!({"kind": "post", "locale": "vi", "title": "Hai"}),
    )
    .await;
    let post = id(&post);
    call(app, who, "PATCH", &format!("/content/entries/{post}"), json!({"title": "Hai sửa"})).await;
    call(app, who, "POST", &format!("/content/entries/{post}/request-review"), json!({})).await;
    call(
        app,
        who,
        "POST",
        &format!("/content/entries/{post}/schedules"),
        json!({"action": "publish", "run_at": app.clock().now() + Duration::from_days(60)}),
    )
    .await;
    let up = call(
        app,
        who,
        "POST",
        "/content/entries",
        json!({"kind": "post", "locale": "vi", "title": "Đăng"}),
    )
    .await;
    let up = id(&up);
    call(app, who, "POST", &format!("/content/entries/{up}/publish"), json!({})).await;
    call(app, who, "POST", "/content/authors", json!({"name": format!("Tác giả {who}")})).await;
    let list = json!({"key": format!("l-{who}"), "name": "Tin", "locale": "vi", "public": true, "consent_text": "Tôi đồng ý nhận tin."});
    let list = call(app, who, "POST", "/engage/newsletter/lists", list).await;
    call(
        app,
        who,
        "POST",
        "/engage/newsletter/blocked",
        json!({"email": format!("chan-{who}@example.com")}),
    )
    .await;
    call(
        app,
        who,
        "POST",
        "/engage/newsletter/campaigns",
        json!({"list_id": list["id"], "subject": "Tin", "body_text": "Chào"}),
    )
    .await;

    let goods = json!({"kind": "physical", "org_id": org, "tax_category": "vat.standard_reducible",
        "translations": [{"locale": "vi", "name": "Bỏ đi", "unit": "cái"}],
        "variants": [{"sku": format!("BO-{who}"), "price": {"amount_minor": 100_000}, "weight_grams": 500}]});
    let trashed = id(&call(app, who, "POST", "/catalog/products", goods.clone()).await);
    call(app, who, "DELETE", &format!("/catalog/products/{trashed}"), Value::Null).await;
    let mut other = goods;
    other["variants"][0]["sku"] = json!(format!("CON-{who}"));
    let other = call(app, who, "POST", "/catalog/products", other).await;
    let (product, variant) = (id(&other), id(&other["variants"][0]));
    call(app, who, "POST", &format!("/catalog/products/{product}/put-on-sale"), Value::Null).await;
    let house = async |code: &str| {
        let body =
            json!({"code": format!("{code}{}", who.to_uppercase()), "name": "Kho", "org_id": org});
        id(&call(app, who, "POST", "/inventory/warehouses", body).await)
    };
    let (from, to) = (house("F").await, house("T").await);
    let lines = json!([{"variant_id": variant, "quantity": 5}]);
    call(
        app,
        who,
        "POST",
        "/inventory/movements",
        json!({"warehouse_id": from, "kind": "receipt", "reason": "purchase", "lines": lines}),
    )
    .await;
    let one = json!([{"variant_id": variant, "quantity": 1}]);
    call(
        app,
        who,
        "POST",
        "/inventory/holds",
        json!({"key": format!("h-{who}"), "org_id": org, "lines": one}),
    )
    .await;
    let sent = call(
        app,
        who,
        "POST",
        "/inventory/transfers",
        json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": one}),
    )
    .await;
    call(app, who, "POST", &format!("/inventory/transfers/{}/cancel", id(&sent)), json!({})).await;
    let count =
        id(&call(app, who, "POST", "/inventory/counts", json!({"warehouse_id": from})).await);
    call(
        app,
        who,
        "PUT",
        &format!("/inventory/counts/{count}/lines"),
        json!({"lines": [{"variant_id": variant, "counted": 4}]}),
    )
    .await;
    call(app, who, "POST", &format!("/inventory/counts/{count}/post"), json!({})).await;

    // Chính người này là người mua: hồ sơ, địa chỉ, giỏ, đơn, trả hàng.
    call(app, who, "PATCH", "/customers/me", json!({"name": "Ada", "phone": "0912345679"})).await;
    let service = call(app, who, "GET", "/shipping/services", Value::Null).await;
    let service = format!("shipping:{}", id(&service[0]));
    let address = json!({"province_code": "01", "commune_code": "00004", "line": "1"});
    let line = json!({"variant_id": variant, "quantity": 1});
    for (at, code) in ["placed", "cancelled"].into_iter().enumerate() {
        call(app, who, "POST", "/orders/cart/lines", line.clone()).await;
        let quote = call(app, who, "POST", "/orders/checkout/quote", json!({"shipping_method": service, "address": address, "discount_codes": [format!("SAI{at}")]})).await;
        let order = json!({"checkout_key": format!("{who}-{code}"), "expected_total_minor": quote["total_minor"], "name": "Ada", "phone": "0912345678",
            "email": "ada@example.com", "address": address, "shipping_method": service, "payment_method": "cod"});
        let order = id(&call(app, who, "POST", "/orders/checkout", order).await["order"]);
        if code == "cancelled" {
            call(
                app,
                who,
                "POST",
                &format!("/orders/me/{order}/cancel"),
                json!({"reason": "changed_mind"}),
            )
            .await;
            continue;
        }
        call(
            app,
            who,
            "POST",
            &format!("/orders/{order}/payments"),
            json!({"key": "p", "method": "cod", "amount_minor": 1_000}),
        )
        .await;
        call(app, who, "POST", &format!("/orders/{order}/confirm"), Value::Null).await;
        let parcel =
            id(&call(app, who, "POST", "/shipping/parcels", json!({"order_id": order})).await);
        for status in ["picked_up", "delivered"] {
            call(
                app,
                who,
                "POST",
                &format!("/shipping/parcels/{parcel}/status"),
                if status == "delivered" {
                    json!({"status": status, "collected_minor": 1_000})
                } else {
                    json!({"status": status})
                },
            )
            .await;
        }
        let cash = call(app, who, "GET", "/shipping/collections", Value::Null).await;
        let cash = id(&cash[0]);
        call(
            app,
            who,
            "POST",
            &format!("/shipping/collections/{cash}/record"),
            json!({"collected_minor": 1_000}),
        )
        .await;
        call(
            app,
            who,
            "POST",
            &format!("/shipping/collections/{cash}/check"),
            json!({"note": "ổn"}),
        )
        .await;
        let seen = call(app, who, "GET", &format!("/orders/{order}"), Value::Null).await;
        let part = &seen["lines"][0]["parts"][0]["id"];
        let ask = json!({"order_id": order, "key": "r", "reason": "damaged", "lines": [{"part_id": part, "quantity": 1}]});
        let ask = id(&call(app, who, "POST", "/orders/returns", ask).await);
        call(app, who, "POST", &format!("/orders/returns/{ask}/approve"), json!({})).await;
    }
    call(app, who, "POST", "/orders/cart/lines", line).await;

    let program = json!({"org_id": org, "program": {"name": "Mã", "title": "Mã", "trigger": "code",
        "benefit": {"kind": "percent", "percent": "10"}, "starts_at": "2099-01-01T00:00:00Z", "ends_at": "2099-01-02T00:00:00Z"}});
    let program = id(&call(app, who, "POST", "/promotions/programs", program).await);
    call(
        app,
        who,
        "POST",
        "/promotions/codes",
        json!({"program_id": program, "code": format!("MA{}", who.to_uppercase()), "terms": {}}),
    )
    .await;
    let law = json!({"source": "complaint", "reason": "intellectual_property", "basis": "x"});
    call(app, who, "POST", &format!("/catalog/products/{product}/restrictions"), law.clone()).await;
    call(app, who, "POST", &format!("/content/entries/{up}/restrictions"), law).await;
    call(
        app,
        who,
        "POST",
        "/promotions/code-batches",
        json!({"program_id": program, "key": "k", "quantity": 1}),
    )
    .await;
}

/// `bảng.cột` của MỌI cột còn chứa `user`, dạng ID hay chữ.
async fn everywhere(tenant: &TenantContext, user: Uuid) -> Vec<String> {
    let ours = |name: &str| {
        [
            "catalog_",
            "content_",
            "customers_",
            "engage_",
            "inventory_",
            "menus_",
            "orders_",
            "promotions_",
            "shipping_",
            "moderation_",
        ]
        .iter()
        .any(|own| name.starts_with(own))
            && !["_events", "_event_deliveries", "_jobs", "_migrations"]
                .iter()
                .any(|end| name.ends_with(end))
    };
    let snapshot = autoxide_testkit::schema_snapshot_where(tenant.database(), ours).await.unwrap();
    let everyone = autoxide_testkit::all_tenants(tenant.database());
    let mut found = Vec::new();
    for table in snapshot.tables {
        for column in &table.columns {
            let read = everyone.read_latest();
            let (table, name) = (&table.name, &column.name);
            let rows: Vec<(i64,)> = if column.kind.contains("uuid") {
                read.sql(&format!("SELECT count(*) AS total FROM {table} WHERE {name} = :user")).bind("user", user).all().await
            } else {
                read.sql(&format!("SELECT count(*) AS total FROM {table} WHERE lower(CAST({name} AS TEXT)) LIKE :one OR lower(CAST({name} AS TEXT)) LIKE :two"))
                    .bind("one", format!("%{user}%")).bind("two", format!("%{}%", user.simple())).all().await
            }
            .unwrap_or_else(|error| panic!("{table}.{name}: {error}"));
            if rows[0].0 > 0 {
                found.push(format!("{table}.{name} ({})", rows[0].0));
            }
        }
    }
    found
}

/// Số lần khách này được báo một tài khoản đã bị xoá.
async fn told(tenant: &TenantContext) -> i64 {
    let everyone = autoxide_testkit::all_tenants(tenant.database());
    let read = everyone.read_latest();
    let rows: Vec<(i64,)> = read
        .sql("SELECT count(*) AS total FROM auth_events WHERE name = :name")
        .bind("name", "auth.user_deleted".to_owned())
        .all()
        .await
        .unwrap();
    rows[0].0
}

/// Các chỗ còn chứa `user`, trừ hai thứ cố ý giữ: dấu "đã quên" 30 ngày của `engage` (để bình luận đang gửi dở lúc xoá không sống lại), và người ký lệnh ẩn theo luật.
async fn traces(tenant: &TenantContext, user: Uuid) -> Vec<String> {
    let mut found = everywhere(tenant, user).await;
    found.retain(|place| {
        !place.starts_with("engage_comment_account.") && !place.contains("_restriction.")
    });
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
        let org = root_of(child.id()).as_uuid();
        works(&app, name, org).await;
        more(&app, name, org).await;
        users.push(user);
    }
    let [leaves, stays] = users.try_into().unwrap();

    // Tài khoản còn thì không ai bị dọn, và chỉ có hai người được nêu: không ID hồ sơ khách, không ID nào khác.
    two_days_later(&app).await;
    let mut both = vec![leaves, stays];
    both.sort_unstable();
    assert_eq!(app.people_with_data(&child).await.unwrap(), both);
    let before = traces(&child, leaves).await;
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
    for place in ["customers_points_entry", "customers_tier_change", "customers_loyalty_version"] {
        let column = format!("{place}.created_by ");
        assert!(before.iter().any(|place| place.starts_with(&column)), "{column}: {before:?}");
    }

    call(&app, "owner", "DELETE", &format!("/auth/users/{leaves}"), Value::Null).await;
    two_days_later(&app).await;
    assert_eq!(app.people_with_data(&child).await.unwrap(), [stays]);
    assert_eq!(traces(&child, leaves).await, Vec::<String>::new());
    // Ai còn được nêu sau khi đã dọn thì mỗi đêm lại bị báo xoá một lần nữa.
    let (once, same) = (told(&child).await, traces(&child, stays).await);
    for _ in 0..2 {
        two_days_later(&app).await;
    }
    assert_eq!(told(&child).await, once, "báo lại người đã dọn");
    assert_eq!(traces(&child, stays).await, same, "người còn tài khoản không mất gì");
    assert!(same.len() >= 20, "{same:?}");
}

#[tokio::test]
async fn khach_con_chung_database() {
    TestDatabase::run(async |test| check(test, false).await).await.unwrap();
}

#[tokio::test]
async fn khach_con_database_rieng() {
    TestDatabase::run(async |test| check(test, true).await).await.unwrap();
}

async fn raw(app: &TestApp, who: &str, method: &str, uri: &str, body: Value) -> (u16, Value) {
    let method = Method::from_name(method).unwrap();
    let mut request = app.request(method, &format!("/api/v1{uri}")).token(who);
    request = request.header("if-match", "*");
    if !body.is_null() {
        request = request.json(body);
    }
    let answer = request.send().await.unwrap();
    let json = if answer.body().is_empty() { Value::Null } else { answer.json() };
    (answer.status_code().as_u16(), json)
}

/// Nhánh đã tách thành khách riêng, tài khoản của người mua ở lại khách cũ. Người đó xoá tài khoản ở khách cũ thì khách mới cũng dọn, như ghi ở `docs/DECISIONS.md`, mục "Vận hành"; chưa xoá thì không mất gì.
#[tokio::test]
async fn nguoi_mua_xoa_tai_khoan_o_khach_cu_sau_khi_tach() {
    TestDatabase::run(async |test| {
        let mails = std::env::temp_dir().join(format!("axm-split-{}", Uuid::now_v7()));
        let all = |id: u128| Principal::with_all_permissions(Uuid::from_u128(id));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_MAIL_FILE_DIR", &mails.display().to_string())
            .setting("AUTOXIDE_HTTP_PUBLIC_URL", "https://api.example.com")
            .setting("AUTOXIDE_SECRET_KEY", "khoa-chi-dung-trong-test-0123456789-abcdef")
            .setting("APP_CATALOG_LAW_PACK", "none")
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "boss", all(0xd90))
            .module(autoxide_mail::module())
            .module(autoxide_auth::module())
            .module(autoxide_privacy::module())
            .module(content::module())
            .module(catalog::module())
            .provide::<dyn AdministrativeUnits>(Arc::new(FakeAdministrativeUnits::sample()))
            .module(customers::module())
            .module(inventory::module())
            .module(orders::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let north = OrgId::from_uuid(Uuid::now_v7());
        let write = autoxide_testkit::all_tenants(acme.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, acme.id()).await.unwrap();
        OrgTree::insert(&write, acme.id(), north, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let north = north.as_uuid();

        let accounts = app.api::<dyn Accounts>().unwrap();
        let account = NewAccount::new("mua@example.com".to_owned(), "Lan Example");
        let buyer = accounts.create(&acme, account).await.unwrap().id;
        app.users().set("mua", Principal::with_all_permissions(buyer).in_tenant(acme.id()));

        let goods = json!({"kind": "physical", "org_id": north, "tax_category": "vat.standard_reducible",
            "translations": [{"locale": "vi", "name": "Chảo", "unit": "cái"}],
            "variants": [{"sku": "CHAO", "price": {"amount_minor": 100_000}}]});
        let goods = call(&app, "boss", "POST", "/catalog/products", goods).await;
        let variant = id(&goods["variants"][0]);
        call(&app, "boss", "POST", &format!("/catalog/products/{}/put-on-sale", id(&goods)), Value::Null).await;
        let house = json!({"code": "A", "name": "Kho", "org_id": north});
        let house = id(&call(&app, "boss", "POST", "/inventory/warehouses", house).await);
        let stock = json!({"warehouse_id": house, "kind": "receipt", "reason": "purchase", "lines": [{"variant_id": variant, "quantity": 9}]});
        call(&app, "boss", "POST", "/inventory/movements", stock).await;

        // Người mua tự lập hồ sơ; hồ sơ của nhánh nhận tài khoản đó (gộp hai hồ sơ của cùng một người).
        let me = json!({"name": "Lan Example", "phone": "0912345679", "email": "mua@example.com"});
        let own = id(&call(&app, "mua", "PATCH", "/customers/me", me).await);
        let card = json!({"name": "Lan Example", "org_id": north});
        let card = id(&call(&app, "boss", "POST", "/customers", card).await);
        let sell = async |who: &str, key: &str| {
            let order = json!({"key": key, "org_id": north, "customer_id": card, "name": "Lan Example", "phone": "0912345679",
                "address": {"province_code": "01", "commune_code": "00004", "line": "1"}, "shipping_fee_minor": 0,
                "lines": [{"variant_id": variant, "quantity": 1}], "payment_method": "cod"});
            let order = id(&call(&app, who, "POST", "/orders", order).await);
            for step in ["confirm", "ship", "deliver"] {
                call(&app, who, "POST", &format!("/orders/{order}/{step}"), json!({})).await;
            }
            order
        };
        // Nhân viên nhập đơn này khi hồ sơ CHƯA nối với tài khoản nào: đơn chỉ mang ID hồ sơ.
        let early = sell("boss", "0").await;
        let merge = json!({"source_id": own, "source_version": "*", "account_verified": true});
        call(&app, "boss", "POST", &format!("/customers/{card}/merge"), merge).await;
        let seen = call(&app, "boss", "GET", &format!("/customers/{card}"), Value::Null).await;
        assert_eq!(seen["user_id"], json!(buyer));

        let split = app.split_tenant("acme", OrgId::from_uuid(north), "acme-north", "spare").await.unwrap();
        app.users().set("north", all(0xd91).in_tenant(split.id()));
        // Đơn này ký với công ty MỚI, sau khi tách.
        let order = sell("north", "1").await;
        two_days_later(&app).await;
        let before = call(&app, "north", "GET", &format!("/orders/{order}"), Value::Null).await;
        let (known, _) = raw(&app, "north", "GET", &format!("/customers/{card}"), Value::Null).await;
        assert_eq!(known, 200);

        assert_eq!(before["buyer"]["email"], "mua@example.com");
        // Người đó xoá tài khoản ở công ty CŨ.
        call(&app, "boss", "DELETE", &format!("/auth/users/{buyer}"), Value::Null).await;
        two_days_later(&app).await;
        let after = call(&app, "north", "GET", &format!("/orders/{order}"), Value::Null).await;
        let (known, _) =
            raw(&app, "north", "GET", &format!("/customers/{card}"), Value::Null).await;
        assert_eq!(known, 404, "hồ sơ khách");
        let left = &after["buyer"];
        assert_eq!((&left["email"], &left["phone"]), (&Value::Null, &Value::Null), "{left}");
        // Đơn vẫn còn, với tên trên chứng từ.
        assert_eq!(left["name"], before["buyer"]["name"]);
        let early = call(&app, "north", "GET", &format!("/orders/{early}"), Value::Null).await;
        let left = &early["buyer"];
        assert_eq!(left["name"], "Lan Example");
        assert_eq!((&left["email"], &left["phone"]), (&Value::Null, &Value::Null), "đơn nhập trước khi nối: {left}");
    })
    .await
    .unwrap();
}
