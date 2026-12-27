//! Tách, gộp, dời khách khi đang có đơn dở, ở những chỗ khó: tách lồng nhau, giới hạn đặt ở nút trên, hồ sơ khách đổi trong lúc tách.
use autoxide_kernel::access::Principal;

use super::*;
use crate::people::People;
use autoxide_kernel::privacy::{Subject, SubjectData as _};

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
    of_a: String,
}

async fn world(test: &TestDatabase) -> World {
    let app = builder(test)
        .tenant("acme")
        .placement("spare")
        .placement("spare2")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at(OPENING));
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned().plant(&acme).await;
    settle_in(&app, tree.root.as_uuid(), json!({"max_codes": 5})).await;
    let service = json!({"kind": "service"});
    let (_, of_a) = goods_at(&app, "DVA", 100_000, Some(tree.a), service).await;
    World { app, acme, tree, of_a }
}

impl World {
    async fn sells(&self, who: &str, key: &str, org: OrgId, change: Value) -> (u16, Value) {
        let mut body = json!({"key": key, "org_id": org.as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": self.of_a, "quantity": 1}], "payment_method": "cod"});
        merge(&mut body, change);
        let (status, answer) = call(&self.app, who, "POST", "/orders", Some(body)).await;
        let answer = if status.is_success() {
            ok(&self.app, who, "GET", &format!("/orders/{}", id(&answer["data"])), None).await
        } else {
            answer
        };
        (status.as_u16(), answer)
    }
    async fn split(&self) -> TenantContext {
        let north = self.app.split_tenant("acme", self.tree.a, "acme-a", "spare").await.unwrap();
        self.app.users().set("north", boss().in_tenant(north.id()));
        drain(&self.app).await;
        north
    }
    async fn join(&self) {
        self.app.merge_tenant("acme-a", "acme", self.tree.root).await.unwrap();
        drain(&self.app).await;
    }
    async fn coded(&self, org: OrgId, code: &str, change: Value) -> String {
        let mut own = json!({"trigger": "code"});
        merge(&mut own, change);
        let program = runs_at(&self.app, org.as_uuid(), own).await;
        let body = json!({"program_id": program, "code": code, "terms": {}});
        ok(&self.app, "boss", "POST", "/promotions/codes", Some(body)).await;
        program
    }
}

/// Trần `max_percent` và thương nhân đặt ở gốc: tách nhánh thì chương trình đang chạy của nhánh cho nhiều hơn, và mất tên thương nhân.
#[tokio::test]
async fn cai_dat_nut_tren_di_cung_khi_tach() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        settle_in(app, tree.root.as_uuid(), json!({"max_percent": "5"})).await;
        let program = runs_at(app, tree.a.as_uuid(), json!({"listed": true})).await;
        let before = world.sells("boss", "1", tree.a, json!({})).await.1;
        world.split().await;
        let after = world.sells("north", "2", tree.a, json!({})).await.1;
        let settings =
            ok(app, "north", "GET", &format!("/promotions/settings/{}", tree.a.as_uuid()), None)
                .await;
        let check =
            ok(app, "north", "GET", &format!("/promotions/programs/{program}/check"), None).await;
        let status = ok(app, "north", "GET", &format!("/promotions/programs/{program}"), None)
            .await["phase"]
            .clone();
        assert_eq!(
            (minor(&before["amounts"], "discount_minor"), true),
            (
                minor(&after["amounts"], "discount_minor"),
                settings["effective"]["seller_name"].is_string()
            ),
            "phase {status}; settings {settings}; check {check}"
        );
    })
    .await
    .unwrap();
}

/// Cài đặt của nút trên chép xuống khi tách không ở lại khi gộp về; thứ khách mới tự đặt thì về cùng.
#[tokio::test]
async fn cai_dat_chep_xuong_roi_gop_ve() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        settle_in(app, tree.root.as_uuid(), json!({"max_percent": "20", "max_codes": 5})).await;
        let own = |more: Value| Some(more);
        let uri = |org: OrgId| format!("/promotions/settings/{}", org.as_uuid());
        ok(app, "boss", "PUT", &uri(tree.a), own(json!({"max_codes": 3}))).await;
        world.split().await;
        // Nút gốc mới: phần của chính nó thắng, chỗ trống lấy bản chép.
        let seen = ok(app, "north", "GET", &uri(tree.a), None).await;
        assert_eq!(
            (&seen["effective"]["max_percent"], &seen["effective"]["max_codes"]),
            (&json!("20"), &json!(3)),
            "{seen}"
        );
        // Tách tiếp A1: mang phần của cả hai tầng trên, tầng gần thắng.
        let inner = app.split_tenant("acme-a", tree.a1, "acme-a1", "spare2").await.unwrap();
        app.users().set("inner", boss().in_tenant(inner.id()));
        drain(app).await;
        let seen = ok(app, "inner", "GET", &uri(tree.a1), None).await;
        assert_eq!(
            (&seen["effective"]["max_percent"], &seen["effective"]["max_codes"]),
            (&json!("20"), &json!(3)),
            "{seen}"
        );
        // A1 tự đặt lại, rồi gộp ngược từng bước: phần nó đặt về cùng, bản chép thì không.
        ok(app, "inner", "PUT", &uri(tree.a1), own(json!({"max_codes": 7}))).await;
        app.merge_tenant("acme-a1", "acme-a", tree.a).await.unwrap();
        drain(app).await;
        world.join().await;
        ok(app, "boss", "PUT", &uri(tree.root), own(json!({"max_percent": "50"}))).await;
        for (org, percent, codes) in [(tree.a, "50", 3), (tree.a1, "50", 7), (tree.b, "50", 1)] {
            let seen = ok(app, "boss", "GET", &uri(org), None).await;
            assert_eq!(
                (&seen["effective"]["max_percent"], &seen["effective"]["max_codes"]),
                (&json!(percent), &json!(codes)),
                "{seen}"
            );
        }
    })
    .await
    .unwrap();
}

/// Hồ sơ gộp ở khách mới trong lúc tách: gộp về thì lượt cũ (ở lại khách cũ) vẫn mang hồ sơ đã gộp, nên người đó được thêm lượt.
#[tokio::test]
async fn ho_so_gop_luc_dang_tach() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = runs_at(app, tree.root.as_uuid(), json!({"max_uses_per_buyer": 1})).await;
        let customer = async |name: &str| {
            let body = json!({"org_id": tree.a.as_uuid(), "name": name, "email": format!("{name}@example.com")});
            id(&ok(app, "boss", "POST", "/customers", Some(body)).await)
        };
        let (one, two) = (customer("mot").await, customer("hai").await);
        let gone = customer("ba").await;
        let sold = world.sells("boss", "1", tree.a, json!({"customer_id": one})).await.1;
        assert_eq!(minor(&sold["amounts"], "discount_minor"), 10_000);
        let sold = world.sells("boss", "3", tree.a, json!({"customer_id": gone})).await.1;
        assert_eq!(minor(&sold["amounts"], "discount_minor"), 10_000);
        drain(app).await;
        let north = world.split().await;
        let merge = json!({"source_id": one, "source_version": "*"});
        ok(app, "north", "POST", &format!("/customers/{two}/merge"), Some(merge)).await;
        // Người thứ ba huỷ đơn rồi đòi xoá dữ liệu ở khách mới.
        ok(app, "north", "POST", &format!("/orders/{}/cancel", id(&sold)), Some(json!({"reason": "other"}))).await;
        People.erase(&north, &Subject::Contact(uuid(&gone))).await.unwrap();
        app.modules().personal_data().subjects().erase(&north, &Subject::Contact(uuid(&gone))).await.unwrap();
        drain(app).await;
        world.join().await;
        pass(app, Duration::from_days(1)).await;
        crate::jobs::check_all(&service(app), &world.acme).await.unwrap();
        let read = world.acme.db().read_latest();
        let left = read.find::<Use>().filter(Use::CUSTOMER_ID.eq(Some(uuid(&gone)))).count().await.unwrap();
        let again = world.sells("boss", "2", tree.a, json!({"customer_id": two})).await.1;
        let seen = ok(app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await;
        assert_eq!(
            (minor(&again["amounts"], "discount_minor"), left),
            (0, 0),
            "người mua giới hạn 1 lượt nay có 2; used {}", seen["used_count"]
        );
    })
    .await
    .unwrap();
}

/// Đối chứng: gộp hồ sơ mà không tách thì không thêm lượt (test `ho_so_khach` đã có). Ở đây: hai bên cùng có một mã của chương trình ĐÃ TỪNG CHẠY thì không còn cách nào gộp qua API.
#[tokio::test]
async fn trung_ma_da_chay_thi_bo_ma_roi_gop() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let there = world.coded(tree.b, "TET", json!({})).await;
        world.split().await;
        let body = json!({"org_id": tree.a.as_uuid(), "program": plan(json!({"trigger": "code"}))});
        settle_in_as(app, "north", tree.a.as_uuid()).await;
        let program = id(&ok(app, "north", "POST", "/promotions/programs", Some(body)).await);
        let code = json!({"program_id": program, "code": "TET", "terms": {}});
        let code = id(&ok(app, "north", "POST", "/promotions/codes", Some(code)).await);
        ok(app, "north", "POST", &format!("/promotions/programs/{program}/activate"), None).await;
        // Làm mọi thứ API cho: đóng hẳn, tắt mã, xoá, ở cả hai bên.
        let mut tried = Vec::new();
        for (who, program) in [("north", &program), ("boss", &there)] {
            let reason = Some(json!({"reason": "other"}));
            ok(app, who, "POST", &format!("/promotions/programs/{program}/end"), reason).await;
            tried.push(
                call(app, who, "DELETE", &format!("/promotions/programs/{program}"), None).await.1
                    ["code"]
                    .clone(),
            );
        }
        ok(
            app,
            "north",
            "PUT",
            &format!("/promotions/codes/{code}"),
            Some(json!({"terms": {"active": false}})),
        )
        .await;
        let (status, _) =
            call(app, "north", "DELETE", &format!("/promotions/codes/{code}"), None).await;
        tried.push(json!(status.as_u16()));
        drain(app).await;
        let merged = app
            .merge_tenant("acme-a", "acme", tree.root)
            .await
            .map(drop)
            .map_err(|e| e.to_string());
        assert_eq!(merged, Ok(()), "đã thử: {tried:?}");
    })
    .await
    .unwrap();
}

async fn settle_in_as(app: &TestApp, who: &str, org: Uuid) {
    let own = json!({"seller_name": "X", "seller_address": "1", "seller_phone": "+842800000000", "area": "VN"});
    ok(app, who, "PUT", &format!("/promotions/settings/{org}"), Some(own)).await;
}

/// Tách lồng: gốc, A, A1 đều có chương trình; tách A, rồi tách A1 khỏi A; huỷ, giao ở khắp nơi; gộp A1 thẳng về gốc trước, A sau; dời A1 sang B; số đếm cuối cùng phải bằng số đơn còn sống.
async fn nested(test: &TestDatabase, first_inner: bool) {
    let world = world(test).await;
    let (app, tree) = (&world.app, &world.tree);
    let ten = |title: &str| json!({"title": title, "benefit": {"kind": "amount", "percent": null, "amount_minor": 1_000}, "max_uses": 40});
    let mut programs = Vec::new();
    for (org, name) in [(tree.root, "GOC"), (tree.a, "NHANH"), (tree.a1, "TIEM")] {
        programs.push(world.coded(org, name, ten(name)).await);
    }
    let codes = json!({"discount_codes": ["GOC", "NHANH", "TIEM"]});
    let mut orders = Vec::new();
    for n in 0..8 {
        let (status, order) = world.sells("boss", &format!("n{n}"), tree.a1, codes.clone()).await;
        assert_eq!(status, 200 + u16::from(status == 201), "{order}");
        assert_eq!(minor(&order["amounts"], "discount_minor"), 3_000, "{order}");
        orders.push(id(&order));
    }
    let cancel = async |who: &str, n: usize| {
        let uri = format!("/orders/{}/cancel", orders[n]);
        ok(app, who, "POST", &uri, Some(json!({"reason": "other"}))).await;
    };
    let deliver = async |who: &str, n: usize| {
        for (step, body) in
            [("confirm", None), ("ship", Some(json!({}))), ("deliver", Some(json!({})))]
        {
            let (status, answer) =
                call(app, who, "POST", &format!("/orders/{}/{step}", orders[n]), body).await;
            assert!(status.is_success(), "{step} {answer}");
        }
    };
    cancel("boss", 0).await; // event chưa giao
    deliver("boss", 1).await;
    let north = world.split().await;
    for tenant in [&world.acme, &north] {
        audit_tenant(tenant).await;
    }
    for tenant in [&world.acme, &north] {
        audit_tenant(tenant).await;
    }
    cancel("north", 2).await;
    let inner = app.split_tenant("acme-a", tree.a1, "acme-a1", "spare2").await.unwrap();
    app.users().set("inner", boss().in_tenant(inner.id()));
    drain(app).await;
    for tenant in [&world.acme, &app.tenant("acme-a").await.unwrap(), &inner] {
        audit_tenant(tenant).await;
    }
    cancel("inner", 3).await;
    deliver("inner", 4).await;
    if first_inner {
        app.merge_tenant("acme-a1", "acme", tree.b).await.unwrap();
        drain(app).await;
        cancel("boss", 5).await;
        drain(app).await;
        pass(app, Duration::from_days(1)).await;
        audit_tenant(&world.acme).await;
        app.merge_tenant("acme-a", "acme", tree.root).await.unwrap();
    } else {
        app.merge_tenant("acme-a", "acme", tree.b).await.unwrap();
        drain(app).await;
        cancel("inner", 5).await;
        app.merge_tenant("acme-a1", "acme", tree.a).await.unwrap();
    }
    drain(app).await;
    cancel("boss", 6).await;
    drain(app).await;
    // Sống: 1, 4 (đã giao), 7 (đang giữ).
    for program in &programs {
        let report =
            ok(app, "boss", "GET", &format!("/promotions/programs/{program}/report"), None).await;
        let seen = ok(app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await;
        assert_eq!(
            (
                minor(&seen, "used_count"),
                minor(&seen, "used_minor"),
                minor(&report, "held"),
                minor(&report, "used")
            ),
            (3, 3_000, 1, 2),
            "{first_inner} {report}"
        );
    }
    assert_eq!(audit_tenant(&world.acme).await, 9);
}

#[tokio::test]
async fn tach_long_gop_trong_truoc() {
    TestDatabase::run(async |test| nested(test, true).await).await.unwrap();
}

#[tokio::test]
async fn tach_long_gop_ngoai_truoc() {
    TestDatabase::run(async |test| nested(test, false).await).await.unwrap();
}

/// Lần đặt đã lấy lượt của chương trình nút trên, chưa thành đơn, lúc tách.
#[tokio::test]
async fn dang_dat_luc_tach() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = world.coded(tree.root, "GOC", json!({"max_uses": 2})).await;
        let service = service(app);
        let (lost, late) = (Uuid::now_v7(), Uuid::now_v7());
        let applied = [::orders::api::AppliedDiscount::new(Some(program.clone()), 10_000, None)];
        let uses = || {
            ::orders::api::DiscountUse::new(
                tree.a,
                autoxide_kernel::currency::Currency::VND,
                90_000,
                &applied,
            )
        };
        service.take_uses(&world.acme, lost, uses()).await.unwrap();
        // Dấu trả trước khi lấy.
        service.release_uses(&world.acme, late).await.unwrap();
        let north = world.split().await;
        // Khách cũ nhận lệnh trả muộn của đúng lần đặt đã đi.
        service.release_uses(&world.acme, lost).await.unwrap();
        for tenant in [&world.acme, &north] {
            crate::jobs::check_all(&service, tenant).await.unwrap();
        }
        // Lần đặt đã sang khách mới và có thể thành ở đó: khách cũ để nguyên lượt, đếm dư chứ không cho dư. Gộp về thì hết dư.
        let seen = ok(app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await;
        assert_eq!(seen["used_count"], json!(1));
        let merged = app
            .merge_tenant("acme-a", "acme", tree.root)
            .await
            .map(drop)
            .map_err(|e| e.to_string());
        assert_eq!(merged, Ok(()));
        drain(app).await;
        // Quá một giờ mà `orders` không biết nó: lần đặt đã bị bỏ, lượt được trả.
        app.clock().advance(Duration::from_hours(2));
        crate::jobs::check_all(&service, &world.acme).await.unwrap();
        assert_eq!(audit_tenant(&world.acme).await, 0);
    })
    .await
    .unwrap();
}

/// Dời A1 (đang có đơn dùng chương trình của A) sang B: huỷ vẫn trả lượt; chương trình của A thôi áp dụng ở A1; công tắc cũ của A1 không ảnh hưởng ai.
#[tokio::test]
async fn doi_nut() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let (_, goods) = goods_at(app, "DVG", 100_000, None, json!({"kind": "service"})).await;
        let line = json!([{"variant_id": goods, "quantity": 1}]);
        let program = world.coded(tree.a, "NHANH", json!({"max_uses": 2})).await;
        let codes = json!({"discount_codes": ["NHANH"], "lines": line});
        let one = world.sells("boss", "1", tree.a1, codes.clone()).await.1;
        let two = world.sells("boss", "2", tree.a1, codes.clone()).await.1;
        assert_eq!(minor(&two["amounts"], "discount_minor"), 10_000);
        let write =
            autoxide_testkit::all_tenants(world.acme.database()).begin_write().await.unwrap();
        OrgTree::move_subtree(&write, world.acme.id(), tree.a1, tree.b, 8).await.unwrap();
        write.commit().await.unwrap();
        ok(
            app,
            "boss",
            "POST",
            &format!("/orders/{}/cancel", id(&one)),
            Some(json!({"reason": "other"})),
        )
        .await;
        drain(app).await;
        assert_eq!(audit_tenant(&world.acme).await, 1);
        let (status, answer) = world.sells("boss", "3", tree.a1, codes.clone()).await;
        assert_eq!((status, &answer["code"]), (409, &json!("promotions.code_not_usable")));
        // Nay tách B (có A1): đơn 2 đi, lượt ở lại; huỷ bên kia, gộp về dưới A: khớp.
        let south = app.split_tenant("acme", tree.b, "acme-b", "spare").await.unwrap();
        app.users().set("south", boss().in_tenant(south.id()));
        drain(app).await;
        assert_eq!((audit_tenant(&world.acme).await, audit_tenant(&south).await), (1, 0));
        ok(
            app,
            "south",
            "POST",
            &format!("/orders/{}/cancel", id(&two)),
            Some(json!({"reason": "other"})),
        )
        .await;
        drain(app).await;
        let service = service(app);
        crate::jobs::check_all(&service, &world.acme).await.unwrap();
        crate::jobs::check_all(&service, &south).await.unwrap();
        assert_eq!(audit_tenant(&world.acme).await, 1, "khách cũ vẫn đếm lượt của đơn đã đi");
        app.merge_tenant("acme-b", "acme", tree.a).await.unwrap();
        drain(app).await;
        assert_eq!(audit_tenant(&world.acme).await, 0);
        let seen = ok(app, "boss", "GET", &format!("/promotions/programs/{program}"), None).await;
        assert_eq!(seen["used_count"], json!(0));
    })
    .await
    .unwrap();
}

/// Trang công khai của chương trình đang chạy, sau khi tách.
#[tokio::test]
async fn trang_cong_khai_sau_tach() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = runs_at(app, tree.a.as_uuid(), json!({"listed": true})).await;
        world.split().await;
        let answer = app
            .request(Method::GET, &format!("/api/v1/promotions/public/programs/{program}"))
            .header("autoxide-tenant", "acme-a")
            .send()
            .await
            .unwrap();
        let seen: Value = answer.json();
        assert!(
            seen["data"]["seller"]["name"].is_string(),
            "{} {}",
            answer.status_code(),
            seen["data"]["seller"]
        );
    })
    .await
    .unwrap();
}
