//! Phản ví dụ của lượt kiểm lại phần sửa: tách, gộp khách thuê khi đơn đang giữ hàng.

use super::splitting::{boss, entered, force, row, stock_in, world};
use super::*;

pub(super) async fn warehouse(app: &TestApp, who: &str, code: &str, at: OrgId) -> String {
    let body = json!({"code": code, "name": code, "org_id": at.as_uuid()});
    id(&ok(app, who, "POST", "/inventory/warehouses", Some(body)).await)
}

pub(super) async fn moves(
    app: &TestApp,
    who: &str,
    house: &str,
    kind: &str,
    variant: &str,
    count: i64,
) {
    let reason = if kind == "receipt" { "purchase" } else { "damage" };
    let body = json!({"warehouse_id": house, "kind": kind, "reason": reason, "lines": [{"variant_id": variant, "quantity": count}]});
    ok(app, who, "POST", "/inventory/movements", Some(body)).await;
}

pub(super) async fn all_holds(app: &TestApp, tenant: &TenantContext, order: &Value) -> Vec<String> {
    let inventory = app.api::<dyn Inventory>().unwrap();
    let mut found = Vec::new();
    for attempt in 1..=4 {
        let key = format!("{}:{attempt}", id(order));
        if let Some(hold) = inventory.find_hold(tenant, HoldKey::new("orders", &key)).await.unwrap()
        {
            let count: i64 = hold.lines.iter().map(|line| line.quantity).sum();
            found.push(format!("{attempt}:{:?}:{count}", hold.status));
        }
    }
    found
}

/// Hàng chung của gốc (đang bán ở mọi nút): `at_branch` cái ở kho nhánh, `at_root` cái ở kho tổng. Trả (biến thể, kho tổng).
pub(super) async fn shared_goods(
    world: &super::splitting::World,
    at_branch: i64,
    at_root: i64,
) -> (String, String) {
    let pan = goods_at(&world.app, "CHUNG", 100_000, None, None, "physical").await;
    let central = warehouse(world, "boss", "TONG", world.tree.root).await;
    if at_branch > 0 {
        moves(world, "boss", &world.house, "receipt", &pan, at_branch).await;
    }
    if at_root > 0 {
        moves(world, "boss", &central, "receipt", &pan, at_root).await;
    }
    (pan, central)
}

/// Đơn 5 cái đã nhận: 3 ở kho nhánh, 2 ở kho tổng. Tách nhánh: kho tổng ở lại.
#[tokio::test]
async fn hang_giu_o_hai_kho() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        let (pan, central) = shared_goods(&world, 6, 9).await;
        let make = async |key: &str| {
            let five = json!({"lines": [{"variant_id": pan, "quantity": 5}]});
            let order = ok(&world, "boss", "POST", "/orders", Some(entered(key, a, &pan, five))).await;
            ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
            order
        };
        // Mỗi đơn lấy ở cả hai kho: để dành trước cho kho nhánh chỉ còn 3.
        let mut orders = Vec::new();
        for key in ["held", "back", "returned"] {
            let left = stock_in(&world, "boss", &world.house, &pan).await.2;
            moves(&world, "boss", &world.house, if left > 3 { "issue" } else { "receipt" }, &pan, (left - 3).abs()).await;
            let left = stock_in(&world, "boss", &central, &pan).await.2;
            moves(&world, "boss", &central, if left > 4 { "issue" } else { "receipt" }, &pan, (left - 4).abs()).await;
            orders.push(make(key).await);
        }
        let [held, back, returned] = &orders[..] else { panic!() };
        for (order, steps) in [(back, &["ship"][..]), (returned, &["ship", "deliver"])] {
            for step in steps {
                ok(&world, "boss", "POST", &format!("/orders/{}/{step}", id(order)), Some(json!({}))).await;
            }
        }
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        // Bấm giao trước cả khi job hỏi lại kho: không trừ một phần.
        let uri = format!("/orders/{}/ship", id(held));
        refused(&world, "north", "POST", &uri, Some(json!({})), (409, "orders.goods_not_held")).await;
        assert_eq!(row(&north, held).await.unwrap().stock, "short");
        // Hàng đã xuất ở hai kho mà quay về: khách này không nhập lại được cả lần, nhân viên nhập tay; đơn không kẹt.
        ok(&world, "north", "POST", &format!("/orders/{}/undeliver", id(back)), Some(json!({"restock": true}))).await;
        let part = ok(&world, "north", "GET", &format!("/orders/{}", id(returned)), None).await["lines"][0]["parts"][0]["id"].clone();
        let ask = json!({"order_id": returned["id"], "key": "1", "reason": "defective", "lines": [{"part_id": part, "quantity": 5}]});
        let one = ok(&world, "north", "POST", "/orders/returns", Some(ask)).await;
        ok(&world, "north", "POST", &format!("/orders/returns/{}/receive", id(&one)), Some(json!({}))).await;
        pass(&world, Duration::from_mins(20)).await;
        assert_eq!(row(&north, back).await.unwrap().stock, "committed");
        let one = north.db().read_latest().find::<Return>().one().await.unwrap().unwrap();
        assert_eq!((one.status.as_str(), one.stock.as_str()), ("received", "none"));
        // Gộp về: hàng ở kho tổng lại dùng được, đơn tự giữ lại đủ.
        world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
        for _ in 0..2 {
            pass(&world, Duration::from_mins(20)).await;
        }
        let now = row(&world.acme, held).await.unwrap();
        assert_eq!(now.stock, "held", "{:?}", all_holds(&world, &world.acme, held).await);
        ok(&world, "boss", "POST", &format!("/orders/{}/ship", id(held)), Some(json!({}))).await;
    })
    .await
    .unwrap();
}

/// Hàng chung ở kho tổng: tách thì đơn thiếu; gộp về trong vòng 30 ngày: kho tổng vẫn đang giữ hàng cho chính đơn đó. `press`: người bán bấm "giữ lại".
async fn there_and_back(test: &TestDatabase, press: bool) {
    let world = world(test, false).await;
    let a = world.tree.a.as_uuid();
    let (pan, central) = shared_goods(&world, 0, 5).await;
    let mut orders = Vec::new();
    for n in 0..3 {
        let order = ok(
            &world,
            "boss",
            "POST",
            "/orders",
            Some(entered(&format!("{n}"), a, &pan, json!({}))),
        )
        .await;
        ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
        orders.push(order);
    }
    drain(&world).await;
    let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
    world.users().set("north", boss().in_tenant(north.id()));
    for _ in 0..3 {
        pass(&world, Duration::from_mins(20)).await;
    }
    world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
    for _ in 0..3 {
        pass(&world, Duration::from_mins(20)).await;
    }
    if press {
        for order in &orders {
            // Đơn đã tự giữ lại được: bấm thêm không giữ thêm.
            let uri = format!("/orders/{}/hold-goods", id(order));
            refused(&world, "boss", "POST", &uri, None, (409, "orders.wrong_status")).await;
        }
    }
    let now = stock_in(&world, "boss", &central, &pan).await;
    let (mut held, mut short) = (0, 0);
    for order in &orders {
        if row(&world.acme, order).await.unwrap().stock == "held" {
            held += 1;
        } else {
            short += 1;
        }
    }
    if press {
        for order in &orders {
            ok(
                &world,
                "boss",
                "POST",
                &format!("/orders/{}/cancel", id(order)),
                Some(json!({"reason": "other"})),
            )
            .await;
        }
    }
    pass(&world, Duration::from_days(32)).await;
    assert_eq!(
        (now.1, short),
        (held, 0),
        "kho giữ {} cho {held} đơn đang giữ, {short} đơn báo thiếu",
        now.1
    );
}

#[tokio::test]
async fn tach_roi_gop_ve_bam_giu_lai() {
    TestDatabase::run(async |test| there_and_back(test, true).await).await.unwrap();
}

#[tokio::test]
async fn tach_roi_gop_ve_de_yen() {
    TestDatabase::run(async |test| there_and_back(test, false).await).await.unwrap();
}

/// Tài khoản ở lại khách cũ: người đó nêu email và số điện thoại để xoá ở khách mới. Còn lại gì.
#[tokio::test]
async fn xoa_du_lieu_o_khach_moi() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        ok(&world, "boss", "PUT", "/kernel/settings/content.sites", Some(json!({"value": json!({"a": {"org_id": a}}).to_string()}))).await;
        ok(&world, "lan", "POST", "/orders/cart/lines?site=a", Some(json!({"variant_id": world.service, "quantity": 1}))).await;
        let body = json!({"checkout_key": "1", "expected_total_minor": 100_000, "name": "Lan", "phone": "0912345678", "email": "lan@example.com", "note": "GHICHU", "payment_method": "cod"});
        let order = ok(&world, "lan", "POST", "/orders/checkout?site=a", Some(body)).await["order"].clone();
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        world.api::<Unknown>().unwrap().0.lock().unwrap().push((north.id(), Uuid::from_u128(LAN)));
        drain(&world).await;
        let mailer = world.api::<FakeMailer>().unwrap();
        mailer.clear();
        ok(&world, "north", "POST", &format!("/orders/{}/cancel", id(&order)), Some(json!({"reason": "other"}))).await;
        drain(&world).await;
        // Xoá ở khách cũ không tới đây.
        super::other_buyers::user_deleted(&world, LAN).await;
        let subjects = world.modules();
        for one in [autoxide_kernel::privacy::Subject::Email("lan@example.com".into()), autoxide_kernel::privacy::Subject::Phone("+84912345678".into())] {
            subjects.personal_data().subjects().erase(&north, &one).await.unwrap();
        }
        let now = row(&north, &order).await.unwrap();
        assert_eq!(now.note, None, "ghi chú của người đã đòi xoá còn nguyên");
    })
    .await
    .unwrap();
}

/// Đơn CÒN hạn (chờ trả lời) ở khách nhận khi gộp: hỏi lại kho không đổi hạn; đơn quá hạn thì huỷ đúng.
#[tokio::test]
async fn gop_khong_lam_hong_don_cua_khach_nhan() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        let beta = world.tenant("beta").await.unwrap();
        let write = autoxide_testkit::all_tenants(beta.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, beta.id()).await.unwrap();
        write.commit().await.unwrap();
        let mut orders = Vec::new();
        for n in 0..6 {
            let order = ok(
                &world,
                "boss",
                "POST",
                "/orders",
                Some(entered(&format!("{n}"), a, &world.pan, json!({}))),
            )
            .await;
            if n % 2 == 0 {
                ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(&order)), None).await;
            }
            orders.push(order);
        }
        world.merge_tenant("beta", "acme", world.tree.b).await.unwrap();
        for _ in 0..10 {
            if world.deliver_events().await.unwrap() == 0 {
                break;
            }
        }
        // Trong lúc chờ job: mọi lệnh vẫn chạy.
        for (n, what) in [(0, "ship"), (1, "confirm"), (2, "cancel"), (3, "cancel")] {
            let body = if what == "cancel" { json!({"reason": "other"}) } else { json!({}) };
            ok(&world, "boss", "POST", &format!("/orders/{}/{what}", id(&orders[n])), Some(body))
                .await;
        }
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        audit_tenant(&world, &world.acme).await;
        pass(&world, Duration::from_days(4)).await;
        let states: Vec<_> = {
            let mut all = Vec::new();
            for order in &orders {
                let now = row(&world.acme, order).await.unwrap();
                all.push((now.status, now.stock));
            }
            all
        };
        assert_eq!(states[5].0, "cancelled");
        assert_eq!(stock_in(&world, "boss", &world.house, &world.pan).await, (49, 2, 47));
        audit_tenant(&world, &world.acme).await;
    })
    .await
    .unwrap();
}

/// Chiều ngược lại: kho của nhánh bán cho cả khách (`everyone`), đơn của nút KHÁC giữ hàng ở đó. Tách nhánh thì kho đi, đơn ở lại.
#[tokio::test]
async fn kho_di_don_o_lai() {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let b = world.tree.b.as_uuid();
        let pan = goods_at(&world.app, "CHUNG", 100_000, None, None, "physical").await;
        let house = json!({"code": "CH", "name": "Cửa hàng", "org_id": world.tree.a.as_uuid(), "serves": "everyone"});
        let house = id(&ok(&world, "boss", "POST", "/inventory/warehouses", Some(house)).await);
        moves(&world, "boss", &house, "receipt", &pan, 5).await;
        let order = &ok(&world, "boss", "POST", "/orders", Some(entered("1", b, &pan, json!({})))).await;
        ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(order)), None).await;
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        // Lượt gia hạn chạy một lần mỗi ngày và cần đủ bảy ngày: đi dư, để không phụ thuộc giờ chạy test.
        for _ in 0..10 {
            for _ in 0..2 { pass(&world, Duration::from_mins(20)).await; }
            pass(&world, Duration::from_hours(20)).await;
        }
        let soon = row(&world.acme, order).await.unwrap().stock;
        pass(&world, Duration::from_days(30)).await;
        assert_eq!(soon, "short");
    })
    .await
    .unwrap();
}

/// Giao ở khách mới rồi gộp về: lần giữ cũ của kho tổng tự về, không chắn lần giữ của đơn khác.
async fn merged_then_due(count: i64, step: &'static str) {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        let (pan, central) = shared_goods(&world, 3, 4).await;
        let five = json!({"lines": [{"variant_id": pan, "quantity": count}]});
        let order = &ok(&world, "boss", "POST", "/orders", Some(entered("1", a, &pan, five))).await;
        ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(order)), None).await;
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        for _ in 0..2 {
            pass(&world, Duration::from_mins(20)).await;
        }
        let uri = format!("/orders/{}/{step}", id(order));
        let body = if step == "cancel" { json!({"reason": "other"}) } else { json!({}) };
        // Phần ở kho tổng không theo sang, và hàng chung ở lại khách cũ: không giao được cho tới khi gộp về.
        let waits = count > 3 && step == "ship";
        if waits {
            let error = (409, "orders.goods_not_held");
            refused(&world, "north", "POST", &uri, Some(body.clone()), error).await;
        } else {
            ok(&world, "north", "POST", &uri, Some(body.clone())).await;
        }
        world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
        for _ in 0..2 {
            pass(&world, Duration::from_mins(20)).await;
        }
        if waits {
            ok(&world, "boss", "POST", &uri, Some(body)).await;
            assert_eq!(stock_in(&world, "boss", &world.house, &pan).await.0, 0);
            assert_eq!(stock_in(&world, "boss", &central, &pan).await, (2, 0, 2));
        }
        // Lần giữ khác, không liên quan, hết hạn sau.
        let inventory = world.api::<dyn Inventory>().unwrap();
        pass(&world, Duration::from_days(1)).await;
        let lines = [inventory::api::Quantity { variant_id: uuid(&pan), quantity: 1 }];
        let request =
            inventory::api::HoldRequest::new(HoldKey::new("khac", "1"), world.tree.root, &lines)
                .until(Timestamp::now() + Duration::from_days(35));
        let held = inventory.hold(&world.acme, Actor::system(), request).await.unwrap();
        assert!(matches!(held, inventory::api::Held::Held(_)));
        for _ in 0..12 {
            world.clock().advance(Duration::from_days(5));
            for _ in 0..60 {
                let jobs = world.run_jobs().await.unwrap();
                if jobs + world.deliver_events().await.unwrap() == 0 {
                    break;
                }
            }
        }
        let other =
            inventory.find_hold(&world.acme, HoldKey::new("khac", "1")).await.unwrap().unwrap();
        assert_eq!(other.status, HoldStatus::Expired);
        assert_eq!(stock_in(&world, "boss", &central, &pan).await.1, 0, "kho giữ mãi");
    })
    .await
    .unwrap();
}

/// Cả lần giữ ở một kho.
#[tokio::test]
async fn gop_ve_het_han_mot_kho() {
    merged_then_due(2, "ship").await;
}

/// Giữ ở hai kho, một kho ở lại khách cũ.
#[tokio::test]
async fn gop_ve_het_han_da_giao() {
    merged_then_due(5, "ship").await;
}

#[tokio::test]
async fn gop_ve_het_han_da_huy() {
    merged_then_due(5, "cancel").await;
}

/// Nhánh tách đúng lúc lệnh giao đang chạy: kho chỉ trừ phần ở nhánh. Không bao giờ coi là đã giao, và phần đã trừ quay về đúng một lần.
/// `merge`: gộp về rồi mới làm tiếp.
async fn half_taken_out(step: &'static str, merge: bool) {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        let (pan, central) = shared_goods(&world, 3, 4).await;
        let five = json!({"lines": [{"variant_id": pan, "quantity": 5}]});
        let order = &ok(&world, "boss", "POST", "/orders", Some(entered("1", a, &pan, five))).await;
        ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(order)), None).await;
        drain(&world).await;
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        let inventory = world.api::<dyn Inventory>().unwrap();
        let key = format!("{}:1", id(order));
        let out = inventory.commit(&north, Actor::system(), HoldKey::new("orders", &key)).await;
        assert!(out.unwrap().is_incomplete());
        assert_eq!(stock_in(&world, "north", &world.house, &pan).await, (0, 0, 0));
        let (who, tenant) = if merge { ("boss", &world.acme) } else { ("north", &north) };
        if merge {
            world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
        }
        let uri = format!("/orders/{}/{step}", id(order));
        if step == "cancel" {
            ok(&world, who, "POST", &uri, Some(json!({"reason": "other"}))).await;
        } else if merge {
            // Kho nhánh đã trừ 3, kho tổng còn giữ 2: đủ cả lần, trừ nốt.
            ok(&world, who, "POST", &uri, Some(json!({}))).await;
        } else {
            refused(&world, who, "POST", &uri, Some(json!({})), (409, "orders.goods_not_held"))
                .await;
        }
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        let now = row(tenant, order).await.unwrap();
        let house = stock_in(&world, who, &world.house, &pan).await;
        let rest = stock_in(&world, "boss", &central, &pan).await;
        match (step, merge) {
            ("ship", true) => {
                assert_eq!((now.status.as_str(), now.stock.as_str()), ("shipped", "committed"));
                assert_eq!((house, rest), ((0, 0, 0), (2, 0, 2)));
            }
            ("ship", false) => {
                assert_eq!((now.status.as_str(), now.stock.as_str()), ("confirmed", "short"));
                assert_eq!((house, rest), ((3, 0, 3), (4, 2, 2)));
            }
            (_, merge) => {
                assert_eq!(now.status, "cancelled");
                let kept = if merge { (4, 0, 4) } else { (4, 2, 2) };
                assert_eq!((house, rest), ((3, 0, 3), kept));
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tru_mot_phan_roi_bam_giao() {
    half_taken_out("ship", false).await;
}

#[tokio::test]
async fn tru_mot_phan_roi_huy() {
    half_taken_out("cancel", false).await;
}

#[tokio::test]
async fn tru_mot_phan_gop_ve_roi_giao() {
    half_taken_out("ship", true).await;
}

#[tokio::test]
async fn tru_mot_phan_gop_ve_roi_huy() {
    half_taken_out("cancel", true).await;
}

/// Kho trừ ĐỦ hai kho, máy chủ dừng trước khi đơn ghi, rồi nhánh tách. `back`: khách mới nhập lại phần của nó rồi lại dừng. Gộp về thì làm `step`.
/// Hàng có lúc nào rời cửa hàng đâu: huỷ thì đủ 7 cái, giao thì còn đúng 2.
async fn died_after_taking(back: bool, jobs: bool, step: &'static str) {
    TestDatabase::run(async |test| {
        let world = world(test, false).await;
        let a = world.tree.a.as_uuid();
        let (pan, central) = shared_goods(&world, 3, 4).await;
        let five = json!({"lines": [{"variant_id": pan, "quantity": 5}]});
        let order = &ok(&world, "boss", "POST", "/orders", Some(entered("1", a, &pan, five))).await;
        ok(&world, "boss", "POST", &format!("/orders/{}/confirm", id(order)), None).await;
        drain(&world).await;
        let inventory = world.api::<dyn Inventory>().unwrap();
        let key = format!("{}:1", id(order));
        let key = HoldKey::new("orders", &key);
        inventory.commit(&world.acme, Actor::system(), key).await.unwrap();
        force!(world.acme, order, STOCK = "to_commit".to_owned());
        let north = world.split_tenant("acme", world.tree.a, "acme-a", "spare").await.unwrap();
        world.users().set("north", boss().in_tenant(north.id()));
        if back {
            let three = [inventory::api::Quantity { variant_id: uuid(&pan), quantity: 3 }];
            let request = inventory::api::ReturnRequest::new("undelivered:0", key, &three);
            inventory.take_back(&north, Actor::system(), request).await.unwrap();
        }
        if jobs {
            for _ in 0..2 {
                pass(&world, Duration::from_mins(20)).await;
            }
            assert_eq!(row(&north, order).await.unwrap().status, "confirmed");
        }
        world.merge_tenant("acme-a", "acme", world.tree.root).await.unwrap();
        if jobs {
            for _ in 0..2 {
                pass(&world, Duration::from_mins(20)).await;
            }
        }
        let uri = format!("/orders/{}/{step}", id(order));
        if step == "cancel" && !jobs {
            // Đang giao dở: job làm nốt trước.
            refused(
                &world,
                "boss",
                "POST",
                &uri,
                Some(json!({"reason": "other"})),
                (409, "orders.being_shipped"),
            )
            .await;
        } else {
            let body = if step == "cancel" { json!({"reason": "other"}) } else { json!({}) };
            ok(&world, "boss", "POST", &uri, Some(body)).await;
        }
        for _ in 0..3 {
            pass(&world, Duration::from_mins(20)).await;
        }
        let now = row(&world.acme, order).await.unwrap();
        let (house, rest) = (
            stock_in(&world, "boss", &world.house, &pan).await,
            stock_in(&world, "boss", &central, &pan).await,
        );
        let left = if now.status == "cancelled" { 7 } else { 2 };
        assert_eq!((house.0 + rest.0, house.1 + rest.1), (left, 0), "{} {}", now.status, now.stock);
        assert_eq!(now.status, if step == "cancel" && jobs { "cancelled" } else { "shipped" });
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dut_sau_khi_tru_roi_tach_roi_huy() {
    died_after_taking(false, true, "cancel").await;
}

#[tokio::test]
async fn dut_sau_khi_tru_roi_tach_roi_giao() {
    died_after_taking(false, true, "ship").await;
}

#[tokio::test]
async fn dut_sau_khi_nhap_lai_roi_gop() {
    died_after_taking(true, false, "ship").await;
}
