//! Trả bằng điểm thưởng, với `customers` THẬT: giá, thuế, hạn mức của luật, lấy và trả điểm, tích điểm, trả từng món, đảo tiền, tranh nhau, ai được tiêu điểm của ai, tách và gộp khách thuê.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_testkit::tool;

use super::splitting::{entered, goods_shared, row, world};
use super::*;

/// Quyền của chương trình khách hàng thường xuyên, ngoài [`everything`].
const LOYAL: [&str; 4] = [
    "customers.points.redeem",
    "customers.loyalty.adjust",
    "customers.loyalty.manage",
    "customers.merge",
];

fn host() -> Vec<&'static str> {
    everything().into_iter().chain(LOYAL).collect()
}

/// 1 điểm mỗi 10.000 đ, 1 điểm bớt 100 đ.
fn rules(day: &str) -> Value {
    json!({
        "starts_on": day, "name": "Hội bạn Ada", "terms": "Mua hàng thì có điểm.", "seller_name": "Cửa hàng Ví Dụ", "seller_address": "1 Đường Ví Dụ",
        "seller_phone": "0912 000 000", "area": "Toàn quốc", "ends_on": "2035-12-31", "earn_points": 1, "earn_per_minor": 10_000, "point_value_minor": 100, "expiry_months": 12,
        "tiers": [],
    })
}

/// Cửa hàng có chương trình; `host` là người quản lý nó.
async fn club(test: &TestDatabase) -> Store {
    let app = people(builder(test)).user("host", 0x4057, &host()).build().await.unwrap();
    let store = stock_up(app).await;
    ok(&store, "host", "POST", "/customers/loyalty/versions", Some(rules("2026-12-20"))).await;
    store
}

/// Người mua `who` có hồ sơ, tham gia, và có `points` điểm. Trả ID khách.
async fn joins(store: &Store, who: &str, points: i64) -> String {
    let made = ok(store, who, "PATCH", "/customers/me", Some(json!({"name": "Lan"}))).await;
    ok(
        store,
        who,
        "POST",
        "/customers/me/membership",
        Some(
            json!({"agreed": true, "birth_date": "1990-01-01", "identity_number": "001090000123"}),
        ),
    )
    .await;
    if points > 0 {
        gives(store, "host", &id(&made), points).await;
    }
    id(&made)
}

async fn gives(app: &TestApp, who: &str, customer: &str, points: i64) {
    let body = json!({"key": Uuid::now_v7(), "points": points, "reason": "goodwill", "note": "x"});
    ok(app, who, "POST", &format!("/customers/{customer}/points"), Some(body)).await;
}

async fn points(app: &TestApp, who: &str, customer: &str) -> i64 {
    minor(&ok(app, who, "GET", &format!("/customers/{customer}/membership"), None).await, "points")
}

async fn fills(store: &Store, who: &str, lines: &[(&str, i64)]) {
    for (variant, quantity) in lines {
        let body = json!({"variant_id": variant, "quantity": quantity});
        ok(store, who, "POST", "/orders/cart/lines", Some(body)).await;
    }
}

async fn quote(store: &Store, who: &str, points: i64) -> Value {
    let body = json!({"address": store.order("x", 0)["address"], "shipping_method": store.delivery, "points": points});
    ok(store, who, "POST", "/orders/checkout/quote", Some(body)).await
}

/// `who` mua `lines` và trả bằng `points` điểm.
async fn buys(store: &Store, who: &str, lines: &[(&str, i64)], points: i64) -> Value {
    fills(store, who, lines).await;
    let seen = quote(store, who, points).await;
    assert_eq!(seen["points"]["used"], points, "{seen}");
    let mut body = store.order(&format!("k-{}", Uuid::now_v7()), minor(&seen, "total_minor"));
    body["points"] = json!(points);
    ok(store, who, "POST", "/orders/checkout", Some(body)).await["order"].clone()
}

async fn owed(store: &Store, order: &Value) -> i64 {
    minor(&store.seen(order).await["amounts"], "due_minor")
}

/// Giao xong, trả đủ, hoàn tất.
async fn finishes(store: &Store, order: &Value) {
    store.steps(order, &["confirm", "ship", "deliver"]).await;
    store.pays(order, owed(store, order).await).await;
    store.step(order, "complete").await;
    drain(store).await;
}

/// Trả `count` cái ở dòng `line`, hàng đã về.
async fn returns(store: &Store, order: &Value, line: usize, count: i64) {
    let part = store.seen(order).await["lines"][line]["parts"][0]["id"].clone();
    let body = json!({"order_id": order["id"], "key": Uuid::now_v7(), "reason": "defective", "lines": [{"part_id": part, "quantity": count}]});
    let back = ok(store, "boss", "POST", "/orders/returns", Some(body)).await;
    ok(store, "boss", "POST", &format!("/orders/returns/{}/receive", id(&back)), Some(json!({})))
        .await;
    drain(store).await;
}

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`): khối `mod … {}` ngay trong file là dạng luật `unstable-feature` nhận là mã test.
#[cfg(test)]
mod kit {
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_kernel::unstable::db::SqlQueries as _;

    /// Đổi tên một bảng của `customers`: mọi việc về điểm lỗi cho tới khi đổi lại.
    pub(super) async fn renames(tenant: &TenantContext, from: &str, to: &str) {
        let tenants = autoxide_testkit::all_tenants(tenant.database());
        let write = tenants.begin_write().await.unwrap();
        write.sql(&format!("ALTER TABLE {from} RENAME TO {to}")).execute().await.unwrap();
        write.commit().await.unwrap();
    }
}

/// Phần điểm hỏng thì người mua vẫn nhận thư báo đơn, và điểm tới sau khi nó chạy lại.
#[tokio::test]
async fn diem_hong_khong_chan_thu_bao_don() {
    TestDatabase::run(async |test| {
        let store = club(test).await;
        let lan = joins(&store, "lan", 0).await;
        let pan = store.goods("CHAO", 500_000, 9).await;
        drain(&store).await;
        let mailer = store.api::<FakeMailer>().unwrap();
        mailer.clear();
        let order = buys(&store, "lan", &[(&pan, 1)], 0).await;
        kit::renames(&store.default_tenant(), "customers_points_order", "away").await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        store.pays(&order, owed(&store, &order).await).await;
        store.step(&order, "complete").await;
        drain(&store).await;
        let told = store.api::<FakeNotifier>().unwrap().sent().len();
        assert!(told >= 4, "{told}");
        kit::renames(&store.default_tenant(), "away", "customers_points_order").await;
        store.clock().advance(Duration::from_hours(1));
        drain(&store).await;
        assert_eq!(points(&store, "host", &lan).await, 50);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Dùng thêm một điểm không làm mất miễn phí giao: mức đó xét tiền hàng trước khi trừ điểm.
#[tokio::test]
async fn diem_khong_lam_mat_mien_phi_giao() {
    TestDatabase::run(async |test| {
        let store = club(test).await;
        let pan = store.goods("CHAO", 210_000, 9).await;
        let method = json!({"method": {"name": "Nội thành", "fee_minor": 30_000, "free_from_minor": 200_000, "position": 1}, "org_id": root(&store).as_uuid()});
        let method = ok(&store, "boss", "POST", "/orders/shipping-methods", Some(method)).await;
        joins(&store, "lan", 1_000).await;
        fills(&store, "lan", &[(&pan, 1)]).await;
        for (points, total) in [(0, 210_000), (100, 200_000), (1_000, 110_000), (101, 199_900)] {
            let mut body = store.order(&format!("k-{points}"), total);
            (body["shipping_method"], body["points"]) = (method["id"].clone(), json!(points));
            let ask = json!({"address": body["address"], "shipping_method": method["id"], "points": points});
            let seen = ok(&store, "lan", "POST", "/orders/checkout/quote", Some(ask)).await;
            let found = (minor(&seen, "shipping_minor"), minor(&seen, "total_minor"));
            assert_eq!(found, (0, total), "{points} points");
            if points == 101 {
                let order = ok(&store, "lan", "POST", "/orders/checkout", Some(body)).await;
                assert_eq!(owed(&store, &order["order"]).await, total);
            }
        }
        audit(&store).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_diem_tich_diem_tra_tung_mon() {
    TestDatabase::run(async |test| {
        let store = club(test).await;
        let (pan, cup) =
            (store.goods("CHAO", 100_000, 9).await, store.goods("COC", 54_000, 9).await);
        let lan = joins(&store, "lan", 1_000).await;
        fills(&store, "lan", &[(&pan, 2), (&cup, 1)]).await;
        // Muốn nhiều hơn mức được thì lấy đúng mức: nửa giá mỗi món.
        let most = quote(&store, "lan", 100_000).await;
        assert_eq!(
            (&most["points"]["balance"], &most["points"]["used"], &most["points"]["used_minor"]),
            (&json!(1_000), &json!(1_000), &json!(100_000))
        );
        let seen = quote(&store, "lan", 300).await;
        assert_eq!(
            (minor(&seen, "discount_minor"), minor(&seen, "shipping_minor")),
            (30_000, 30_000),
            "{seen}"
        );
        assert_eq!(minor(&seen, "total_minor"), 254_000);
        let off = &seen["discounts"][0];
        assert_eq!(
            (&off["label"], &off["explanation"], &off["amount_minor"]),
            (&json!("Hội bạn Ada"), &json!("Dùng 300 điểm"), &json!(30_000))
        );
        assert_eq!(points(&store, "host", &lan).await, 1_000, "a quote takes nothing");
        let mut body = store.order("p1", 254_000);
        body["points"] = json!(300);
        let order =
            ok(&store, "lan", "POST", "/orders/checkout", Some(body.clone())).await["order"]
                .clone();
        // Gửi lại đúng lệnh ấy: vẫn đơn ấy, điểm không bị lấy hai lần.
        assert_eq!(
            ok(&store, "lan", "POST", "/orders/checkout", Some(body)).await["order"]["id"],
            order["id"]
        );
        assert_eq!(points(&store, "host", &lan).await, 700);
        // Thuế tính trên giá sau khi trừ điểm: 224.000 + 30.000 phí giao, đã gồm 8%.
        let shown = store.seen(&order).await;
        let tax = (minor(&shown["amounts"], "tax_minor"), minor(&shown["amounts"], "net_minor"));
        assert_eq!((tax.0 + tax.1, tax.0), (254_000, 18_815), "{shown}");
        finishes(&store, &order).await;
        assert_eq!(
            points(&store, "host", &lan).await,
            722,
            "224.000 đ hàng: 22 điểm, phí giao không tính"
        );
        returns(&store, &order, 0, 1).await;
        // 23.622 đ điểm của hai chảo, trả một: 118 điểm về; còn 135.811 đ: 13 điểm.
        assert_eq!(points(&store, "host", &lan).await, 700 + 13 + 118);
        returns(&store, &order, 0, 1).await;
        assert_eq!(points(&store, "host", &lan).await, 700 + 4 + 236);
        returns(&store, &order, 1, 1).await;
        assert_eq!(points(&store, "host", &lan).await, 1_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Huỷ, quá hạn trả tiền, đảo khoản đã ghi: điểm về đúng, tích đúng.
#[tokio::test]
async fn huy_het_han_dao_tien() {
    TestDatabase::run(async |test| {
        let store = club(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let lan = joins(&store, "lan", 500).await;
        let first = buys(&store, "lan", &[(&pan, 1)], 200).await;
        let second = buys(&store, "lan", &[(&pan, 1)], 100).await;
        assert_eq!(points(&store, "host", &lan).await, 200);
        ok(
            &store,
            "lan",
            "POST",
            &format!("/orders/me/{}/cancel", id(&first)),
            Some(json!({"reason": "changed_mind"})),
        )
        .await;
        drain(&store).await;
        assert_eq!(points(&store, "host", &lan).await, 400);
        // Đơn COD không ai xác nhận: tự huỷ.
        pass(&store, Duration::from_days(20)).await;
        assert_eq!(store.seen(&second).await["status"], "cancelled");
        assert_eq!(points(&store, "host", &lan).await, 500);
        let third = buys(&store, "lan", &[(&pan, 1)], 0).await;
        finishes(&store, &third).await;
        assert_eq!(points(&store, "host", &lan).await, 510);
        let payment = store.seen(&third).await["payments"][0]["id"].clone();
        let uri = format!("/orders/{}/payments/{}/reverse", id(&third), text(&payment));
        ok(&store, "boss", "POST", &uri, Some(json!({"note": "Ghi nhầm"}))).await;
        drain(&store).await;
        assert_eq!(points(&store, "host", &lan).await, 500);
        store.pays(&third, owed(&store, &third).await).await;
        drain(&store).await;
        assert_eq!(points(&store, "host", &lan).await, 510);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giảm tay 40% rồi mới tới điểm: hai khoản cộng lại không quá nửa giá món hàng. Không ai vượt được bằng cách gọi thẳng lệnh đặt.
#[tokio::test]
async fn chung_mot_han_muc_voi_giam_gia_khac() {
    TestDatabase::run(async |test| {
        let store = club(test).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let lan = joins(&store, "lan", 5_000).await;
        let body = |points: i64| {
            json!({"key": format!("s-{points}"), "org_id": root(&store).as_uuid(), "customer_id": lan, "name": "Lan", "phone": "0912 000 333",
                "lines": [{"variant_id": pan, "quantity": 2}], "address": {"province_code": "01", "commune_code": "00004", "line": "5"},
                "shipping_method": store.delivery, "payment_method": "cod", "points": points, "discount": {"percent": "40", "label": "Quen"}})
        };
        refused(&store, "host", "POST", "/orders", Some(body(201)), (409, "customers.points_not_usable")).await;
        assert_eq!(points(&store, "host", &lan).await, 5_000);
        let made = ok(&store, "host", "POST", "/orders", Some(body(200))).await;
        // 200.000 − 80.000 − 20.000 + 30.000.
        assert_eq!(minor(&made, "total_minor"), 130_000);
        let seen = store.seen(&made).await;
        let sources: Vec<_> = seen["discounts"].as_array().unwrap().iter().map(|one| text(&one["source"])).collect();
        assert_eq!(sources, ["manual", "points"]);
        assert_eq!(points(&store, "host", &lan).await, 4_800);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Điểm của ai người nấy tiêu: khách vãng lai, người không tham gia, nhân viên thiếu quyền, AI agent.
#[tokio::test]
async fn ai_duoc_tieu_diem() {
    TestDatabase::run(async |test| {
        let agent = Principal::new(Uuid::from_u128(0xa1), host().into_iter().map(str::to_owned));
        let app = people(builder(test)).user("host", 0x4057, &host());
        let app = app.principal("agent", agent.with_actor_kind(ActorKind::Agent));
        let store = stock_up(app.build().await.unwrap()).await;
        ok(&store, "host", "POST", "/customers/loyalty/versions", Some(rules("2026-12-20"))).await;
        let pan = store.goods("CHAO", 100_000, 9).await;
        let lan = joins(&store, "lan", 500).await;
        // Khách vãng lai: xem giá thì không thấy điểm nào, đặt thì bị từ chối.
        let cart = store.guest_cart(&[(&pan, 1)]).await;
        let mut body = store.order("g", 130_000);
        merge(&mut body, json!({"cart_key": cart, "points": 5}));
        refused(&store, "", "POST", "/orders/checkout", Some(body), (409, "orders.no_points")).await;
        // `minh` chưa tham gia.
        ok(&store, "minh", "PATCH", "/customers/me", Some(json!({"name": "Minh"}))).await;
        fills(&store, "minh", &[(&pan, 1)]).await;
        assert_eq!(quote(&store, "minh", 5).await["points"], Value::Null);
        let mut body = store.order("m", 130_000);
        body["points"] = json!(5);
        refused(&store, "minh", "POST", "/orders/checkout", Some(body.clone()), (409, "customers.points_not_usable")).await;
        body["points"] = json!(-5);
        let wrong = refused(&store, "minh", "POST", "/orders/checkout", Some(body), (422, "validation_failed")).await;
        assert_eq!(problems(&wrong), ["points:range"]);
        let staff = json!({"key": "s", "org_id": root(&store).as_uuid(), "customer_id": lan, "name": "Lan", "phone": "0912 000 333", "payment_method": "cod",
            "lines": [{"variant_id": pan, "quantity": 1}], "address": {"province_code": "01", "commune_code": "00004", "line": "5"},
            "shipping_method": store.delivery, "points": 5});
        refused(&store, "boss", "POST", "/orders", Some(staff.clone()), (403, "permission_denied")).await;
        refused(&store, "agent", "POST", "/orders", Some(staff.clone()), (403, "orders.points_need_person")).await;
        let client = store.mcp("agent").await.unwrap();
        let answer = client.call_tool(tool("orders.create_order", staff.clone())).await.unwrap();
        assert_eq!(answer.is_error, Some(true), "{answer:?}");
        client.cancel().await.unwrap();
        assert_eq!(points(&store, "host", &lan).await, 500);
        ok(&store, "host", "POST", "/orders", Some(staff)).await;
        assert_eq!(points(&store, "host", &lan).await, 495);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Bộ sản phẩm: điểm chia xuống từng món trong bộ, trả một món thì phần của món đó quay về.
#[tokio::test]
async fn bo_san_pham() {
    TestDatabase::run(async |test| {
        let store = club(test).await;
        let (pan, cup) = (store.goods("CHAO", 60_000, 9).await, store.goods("COC", 20_000, 9).await);
        let body = json!({"kind": "bundle", "translations": [{"locale": "vi", "name": "Bộ"}], "variants": [{"sku": "BO", "price": {"amount_minor": 100_000}}]});
        let made = ok(&store, "boss", "POST", "/catalog/products", Some(body)).await;
        let (uri, set) = (format!("/catalog/products/{}", id(&made)), id(&made["variants"][0]));
        let inside = json!({"components": [{"variant_id": pan, "quantity": 1}, {"variant_id": cup, "quantity": 2}]});
        ok(&store, "boss", "PUT", &format!("{uri}/variants/{set}/components"), Some(inside)).await;
        ok(&store, "boss", "POST", &format!("{uri}/put-on-sale"), None).await;
        let lan = joins(&store, "lan", 400).await;
        let order = buys(&store, "lan", &[(&set, 1)], 400).await;
        finishes(&store, &order).await;
        assert_eq!(points(&store, "host", &lan).await, 6);
        // Chảo chiếm 60/100 bộ: 240 điểm về, còn 24.000 đ hàng: 2 điểm.
        returns(&store, &order, 0, 1).await;
        assert_eq!(points(&store, "host", &lan).await, 240 + 2);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Bốn lần đặt cùng lúc, cùng một số dư chỉ đủ một: một đơn thành, các lần khác không để lại gì, kể cả hàng đang giữ.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tranh_mot_so_du() {
    TestDatabase::run(async |test| {
        let store = Arc::new(club(test).await);
        let pan = store.goods("CHAO", 100_000, 9).await;
        let lan = joins(&store, "lan", 300).await;
        let body = |at: usize| {
            json!({"key": format!("r-{at}"), "org_id": root(&store).as_uuid(), "customer_id": lan, "name": "Lan", "phone": "0912 000 333",
                "lines": [{"variant_id": pan, "quantity": 1}], "address": {"province_code": "01", "commune_code": "00004", "line": "5"},
                "shipping_method": store.delivery, "payment_method": "cod", "points": 300})
        };
        let tasks: Vec<_> = (0..4)
            .map(|at| {
                let (store, clock, body) = (store.clone(), store.clock().clone(), body(at));
                tokio::spawn(async move { clock.run(call(&store, "host", "POST", "/orders", Some(body))).await })
            })
            .collect();
        let mut done = 0;
        for task in tasks {
            let (status, answer) = task.await.unwrap();
            if status.is_success() {
                done += 1;
                continue;
            }
            let code = answer["code"].as_str().unwrap();
            assert!(["customers.points_changed", "customers.points_not_usable"].contains(&code), "{answer}");
        }
        drain(&store).await;
        assert_eq!((done, points(&store, "host", &lan).await), (1, 0));
        assert_eq!(store.stock_of(&pan).await, (9, 1, 8));
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Tách nhánh bán hàng ra trong khi khách ở lại gốc, đơn hoàn tất và huỷ ở bên kia, rồi gộp về: không điểm nào nhân đôi, không điểm nào mất.
#[tokio::test]
async fn tach_gop_khi_don_con_do() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let (acme, a, b) = (&world.acme, world.tree.a.as_uuid(), world.tree.b.as_uuid());
        let host = Principal::new(Uuid::from_u128(BOSS), host().into_iter().map(str::to_owned));
        world.users().set("host", host.clone().in_tenant(acme.id()));
        let day = vietnam_day();
        ok(&world, "host", "POST", "/customers/loyalty/versions", Some(rules(&day))).await;
        let shared = goods_shared(&world).await;
        let mut people = Vec::new();
        // Ada ở gốc, Bob ở nhánh A sắp tách.
        for (name, org) in [("Ada", world.tree.root.as_uuid()), ("Bob", a)] {
            let who = ok(&world, "host", "POST", "/customers", Some(json!({"name": name, "org_id": org}))).await;
            ok(&world, "host", "POST", &format!("/customers/{}/membership", id(&who)), Some(json!({"agreed": true, "birth_date": "1990-01-01", "identity_number": "001090000123"}))).await;
            gives(&world, "host", &id(&who), 1_000).await;
            people.push(id(&who));
        }
        let buys = async |key: &str, org: Uuid, who: &str, goods: &str| {
            let change = json!({"customer_id": who, "points": 100});
            let mut body = entered(key, org, goods, change);
            if goods == shared {
                merge(&mut body, json!({"address": null, "shipping_fee_minor": null}));
            }
            ok(&world, "host", "POST", "/orders", Some(body)).await
        };
        // Mỗi khách hai đơn ở A, một đơn ở B; đơn đầu của A sẽ hoàn tất, đơn sau sẽ huỷ, đơn ở B sẽ huỷ.
        let mut orders = Vec::new();
        for (at, who) in people.iter().enumerate() {
            orders.push([
                buys(&format!("{at}-1"), a, who, &world.pan).await,
                buys(&format!("{at}-2"), a, who, &world.pan).await,
                buys(&format!("{at}-3"), b, who, &shared).await,
            ]);
        }
        drain(&world).await;
        for who in &people {
            assert_eq!(points(&world, "host", who).await, 700);
        }
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", host.in_tenant(north.id()));
        drain(&world).await;
        for [done, cancelled, elsewhere] in &orders {
            for step in ["confirm", "ship", "deliver"] {
                ok(&world, "north", "POST", &format!("/orders/{}/{step}", id(done)), Some(json!({}))).await;
            }
            let pay = json!({"key": Uuid::now_v7(), "method": "bank_transfer", "amount_minor": done["total_minor"], "reference": format!("GD{}", Uuid::now_v7().simple())});
            ok(&world, "north", "POST", &format!("/orders/{}/payments", id(done)), Some(pay)).await;
            ok(&world, "north", "POST", &format!("/orders/{}/complete", id(done)), None).await;
            let reason = || Some(json!({"reason": "other"}));
            ok(&world, "north", "POST", &format!("/orders/{}/cancel", id(cancelled)), reason()).await;
            ok(&world, "host", "POST", &format!("/orders/{}/cancel", id(elsewhere)), reason()).await;
        }
        pass(&world, Duration::from_days(1)).await;
        // Ada: đơn ở B đã huỷ, trả 100. Bob: đơn hoàn tất tích 9, đơn huỷ trả 100. Phần ở bên kia thì giữ lại.
        assert_eq!(points(&world, "host", &people[0]).await, 800);
        assert_eq!(points(&world, "north", &people[1]).await, 809);
        let acme = world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
        drain(&world).await;
        for who in &people {
            assert_eq!(points(&world, "host", who).await, 909);
        }
        pass(&world, Duration::from_days(1)).await;
        for who in &people {
            assert_eq!(points(&world, "host", who).await, 909);
        }
        assert_eq!(audit_tenant(&world, &acme).await, 6);
        assert_eq!(row(&acme, &orders[0][0]).await.unwrap().status, "completed");
    })
    .await
    .unwrap();
}

/// Hai loại điểm khác giá trị (cửa hàng đổi quy tắc), trả lại một món.
#[tokio::test]
async fn hai_loai_diem_tra_mot_mon() {
    TestDatabase::run(async |test| {
        let app = people(builder(test)).user("host", 0x4057, &host()).build().await.unwrap();
        let store = stock_up(app).await;
        let first = vietnam_day();
        let mut body = rules(&first);
        body["point_value_minor"] = json!(10);
        ok(&store, "host", "POST", "/customers/loyalty/versions", Some(body)).await;
        let (pan, cup) =
            (store.goods("CHAO", 200_000, 9).await, store.goods("COC", 200_000, 9).await);
        let lan = joins(&store, "lan", 1_000).await;
        let next = (Timestamp::now() + Duration::from_hours(7 + 24 * 20))
            .date_utc()
            .format("%Y-%m-%d")
            .to_string();
        let mut body = rules(&next);
        body["point_value_minor"] = json!(1_000);
        ok(&store, "host", "POST", "/customers/loyalty/versions", Some(body)).await;
        pass(&store, Duration::from_days(20)).await;
        gives(&store, "host", &lan, 100).await;
        let order = buys(&store, "lan", &[(&pan, 1), (&cup, 1)], 1_100).await;
        finishes(&store, &order).await;
        returns(&store, &order, 0, 1).await;
        let after = ok(&store, "host", "GET", &format!("/customers/{lan}/membership"), None).await;
        // Món trả lại đã được trả 55.000 đ bằng điểm; phần tích của món giữ lại ≤ 15 điểm × 1.000 đ.
        let worth = minor(&after, "worth_minor");
        assert!((55_000 - 1_000..=55_000 + 15_000).contains(&worth), "{worth}");
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Giao không được, và trả hàng trước khi hoàn tất, trả làm nhiều lần.
#[tokio::test]
async fn khong_giao_duoc_va_tra_truoc_khi_hoan_tat() {
    TestDatabase::run(async |test| {
        let store = club(test).await;
        let pan = store.goods("CHAO", 99_999, 30).await;
        let lan = joins(&store, "lan", 1_000).await;
        let lost = buys(&store, "lan", &[(&pan, 3)], 333).await;
        store.steps(&lost, &["confirm", "ship"]).await;
        ok(
            &store,
            "boss",
            "POST",
            &format!("/orders/{}/undeliver", id(&lost)),
            Some(json!({"restock": true})),
        )
        .await;
        drain(&store).await;
        assert_eq!(points(&store, "host", &lan).await, 1_000);
        let order = buys(&store, "lan", &[(&pan, 7)], 777).await;
        store.steps(&order, &["confirm", "ship", "deliver"]).await;
        returns(&store, &order, 0, 2).await;
        store.pays(&order, owed(&store, &order).await).await;
        store.step(&order, "complete").await;
        drain(&store).await;
        for _ in 0..5 {
            returns(&store, &order, 0, 1).await;
        }
        assert_eq!(points(&store, "host", &lan).await, 1_000);
        audit(&store).await;
    })
    .await
    .unwrap();
}

/// Hôm nay ở Việt Nam, theo đồng hồ của test.
fn vietnam_day() -> String {
    (Timestamp::now() + Duration::from_hours(7)).date_utc().format("%Y-%m-%d").to_string()
}

#[path = "points_apart.rs"]
mod apart;
#[path = "points_moving.rs"]
mod moving;
#[path = "points_plans.rs"]
mod plans;
