//! Tách một nhánh thành khách riêng rồi gộp về, THẬT, khi đang có đơn dở: chương trình đi theo nút của nó cùng mã và lượt; đơn đi theo nút bán; số đếm ở bên nào cũng khớp.

use autoxide_kernel::access::Principal;
use autoxide_testkit::relocation_violations;

use super::*;

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(BOSS), everything().into_iter().map(str::to_owned))
}

struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
    /// Dịch vụ của nút A (đi theo nhánh) và của nút B: bán được không cần kho.
    of_a: String,
    of_b: String,
}

async fn world(test: &TestDatabase) -> World {
    let app = builder(test)
        .tenant("acme")
        .placement("spare")
        .principal_in("acme", "boss", boss())
        .publish_users()
        .build()
        .await
        .unwrap();
    app.clock().set(at(OPENING));
    let acme = app.tenant("acme").await.unwrap();
    let tree = Tree::planned().plant(&acme).await;
    settle_in(&app, tree.root.as_uuid(), json!({})).await;
    settle_in(&app, tree.a.as_uuid(), json!({"max_codes": 3})).await;
    let service = json!({"kind": "service"});
    let (_, of_a) = goods_at(&app, "DVA", 100_000, Some(tree.a), service.clone()).await;
    let (_, of_b) = goods_at(&app, "DVB", 100_000, Some(tree.b), service).await;
    World { app, acme, tree, of_a, of_b }
}

impl World {
    /// Đơn nhân viên nhập ở nút `org`, gõ `codes`; trả đơn.
    async fn sells(&self, who: &str, key: &str, org: OrgId, codes: &[&str], total: i64) -> Value {
        let goods = if org == self.tree.b { &self.of_b } else { &self.of_a };
        let body = json!({"key": key, "org_id": org.as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": goods, "quantity": 1}], "payment_method": "cod", "discount_codes": codes, "expected_total_minor": total});
        ok(&self.app, who, "POST", "/orders", Some(body)).await
    }

    async fn cancels(&self, who: &str, order: &Value) {
        let uri = format!("/orders/{}/cancel", id(order));
        ok(&self.app, who, "POST", &uri, Some(json!({"reason": "other"}))).await;
        drain(&self.app).await;
    }

    async fn count(&self, who: &str, program: &str) -> (i64, i64) {
        let seen =
            ok(&self.app, who, "GET", &format!("/promotions/programs/{program}"), None).await;
        (minor(&seen, "used_count"), minor(&seen, "used_minor"))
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

    /// Chương trình mở bằng mã `code`, ở nút `org`.
    async fn coded(&self, org: OrgId, code: &str, change: Value) -> String {
        let mut own = json!({"trigger": "code"});
        merge(&mut own, change);
        let program = runs_at(&self.app, org.as_uuid(), own).await;
        let body = json!({"program_id": program, "code": code, "terms": {}});
        ok(&self.app, "boss", "POST", "/promotions/codes", Some(body)).await;
        program
    }
}

#[tokio::test]
async fn khai_dung_luat_tach_gop() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        assert_eq!(relocation_violations(&app).await.unwrap(), Vec::<String>::new());
    })
    .await
    .unwrap();
}

/// Chương trình của nhánh: đi cùng mã, lượt, công tắc, cài đặt; đơn đang dở huỷ ở khách mới thì trả lượt ở khách mới.
#[tokio::test]
async fn chuong_trinh_cua_nhanh_di_cung() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = world.coded(tree.a, "NHANH", json!({"max_uses": 3})).await;
        let off = json!({"enabled": false, "reason": "other"});
        ok(app, "boss", "PUT", &format!("/promotions/units/{}/programs/{program}", tree.a1.as_uuid()), Some(off)).await;
        let one = world.sells("boss", "1", tree.a, &["NHANH"], 90_000).await;
        let two = world.sells("boss", "2", tree.a, &["NHANH"], 90_000).await;
        // Event của đơn thứ ba chưa giao lúc tách.
        drain(app).await;
        let three = world.sells("boss", "3", tree.a, &["NHANH"], 90_000).await;
        let north = world.split().await;
        assert_eq!((audit_tenant(&world.acme).await, audit_tenant(&north).await), (0, 3));
        refused(app, "boss", "GET", &format!("/promotions/programs/{program}"), None, (404, "promotions.program_not_found")).await;
        assert_eq!(world.count("north", &program).await, (3, 30_000));
        // Hết lượt ở khách mới thì vẫn là hết; huỷ một đơn thì đơn mới dùng được.
        let body = json!({"key": "4", "org_id": tree.a.as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": world.of_a, "quantity": 1}], "payment_method": "cod", "discount_codes": ["NHANH"]});
        refused(app, "north", "POST", "/orders", Some(body), (409, "promotions.code_not_usable")).await;
        world.cancels("north", &one).await;
        assert_eq!(world.count("north", &program).await, (2, 20_000));
        world.sells("north", "5", tree.a, &["NHANH"], 90_000).await;
        let units = call(app, "north", "GET", &format!("/promotions/programs/{program}/units"), None).await.1;
        assert_eq!(units["data"][0]["enabled"], json!(false));
        let settings = ok(app, "north", "GET", &format!("/promotions/settings/{}", tree.a.as_uuid()), None).await;
        assert_eq!(settings["own"]["max_codes"], json!(3));
        world.coded(tree.root, "GOC", json!({})).await;
        modules_common::people_check::parted(&crate::people::People, (&world.acme, &north), boss().user_id()).await.unwrap();
        // Gộp về: mọi thứ về cùng, đơn cũ vẫn huỷ và trả lượt được.
        world.join().await;
        assert_eq!(audit_tenant(&world.acme).await, 3);
        world.cancels("boss", &two).await;
        world.cancels("boss", &three).await;
        assert_eq!(world.count("boss", &program).await, (1, 10_000));
        assert_eq!(audit_tenant(&world.acme).await, 1);
        modules_common::people_check::joined(&crate::people::People, &world.acme, boss().user_id()).await.unwrap();
    })
    .await
    .unwrap();
}

/// Đơn của nhánh dùng chương trình của nút trên: tách thì đơn đi, lượt ở lại. Đơn giữ khoản giảm; đơn huỷ ở khách mới không làm sổ của khách cũ sai, và gộp về thì khớp lại.
#[tokio::test]
async fn don_cua_nhanh_dung_chuong_trinh_chung() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = world.coded(tree.root, "CHUNG", json!({"max_uses": 4})).await;
        let gone = world.sells("boss", "1", tree.a, &["CHUNG"], 90_000).await;
        let moved = world.sells("boss", "2", tree.a, &["CHUNG"], 90_000).await;
        let stays = world.sells("boss", "3", tree.b, &["CHUNG"], 90_000).await;
        drain(app).await;
        let north = world.split().await;
        assert_eq!((audit_tenant(&world.acme).await, audit_tenant(&north).await), (3, 0));
        let seen = ok(app, "north", "GET", &format!("/orders/{}", id(&gone)), None).await;
        assert_eq!(minor(&seen["amounts"], "discount_minor"), 10_000, "đơn giữ khoản giảm đã chép");
        // Mã của nút trên không còn ở khách mới.
        let body = json!({"key": "9", "org_id": tree.a.as_uuid(), "name": "Ada Example", "phone": "0912345678",
            "lines": [{"variant_id": world.of_a, "quantity": 1}], "payment_method": "cod", "discount_codes": ["CHUNG"]});
        refused(app, "north", "POST", "/orders", Some(body), (409, "promotions.code_not_usable")).await;
        world.cancels("north", &gone).await;
        // Ở khách cũ, lượt của đơn đã đi vẫn tính, kể cả sau nhiều lượt đối soát: thà đếm dư còn hơn cho dư.
        // Gọi thẳng: khách này lập ra khi đồng hồ test còn ở giờ thật nên lịch hằng ngày của nó chưa tới.
        for tenant in [&world.acme, &north] {
            crate::jobs::check_all(&service(app), tenant).await.unwrap();
        }
        assert_eq!(world.count("boss", &program).await, (3, 30_000));
        world.cancels("boss", &stays).await;
        assert_eq!(world.count("boss", &program).await, (2, 20_000));
        world.join().await;
        // Đơn đã huỷ ở khách kia nay về cùng chỗ với lượt của nó: lượt được trả.
        assert_eq!(world.count("boss", &program).await, (1, 10_000));
        assert_eq!(audit_tenant(&world.acme).await, 1);
        world.cancels("boss", &moved).await;
        assert_eq!(world.count("boss", &program).await, (0, 0));
        assert_eq!(audit_tenant(&world.acme).await, 0);
    })
    .await
    .unwrap();
}

/// Lần sinh mã còn dở, và lần đặt bỏ dở, lúc tách: khách mới làm nốt, không ai làm hai lần.
#[tokio::test]
async fn viec_do_dang_duoc_lam_not() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        let program = world.coded(tree.a, "NHANH", json!({"max_uses": 9})).await;
        let batch = json!({"program_id": program, "key": "k", "quantity": 1_200});
        let batch = id(&ok(app, "boss", "POST", "/promotions/code-batches", Some(batch)).await);
        // Lần đặt đã lấy lượt mà máy chủ dừng trước khi thành đơn.
        let service = service(app);
        let lost = Uuid::now_v7();
        let applied = [::orders::api::AppliedDiscount::new(Some(program.clone()), 10_000, None)];
        let uses = ::orders::api::DiscountUse::new(
            tree.a,
            autoxide_kernel::currency::Currency::VND,
            90_000,
            &applied,
        );
        service.take_uses(&world.acme, lost, uses).await.unwrap();
        let north = world.split().await;
        let seen =
            ok(app, "north", "GET", &format!("/promotions/code-batches/{batch}"), None).await;
        assert_eq!((&seen["status"], &seen["made"]), (&json!("done"), &json!(1_200)));
        let report =
            ok(app, "north", "GET", &format!("/promotions/programs/{program}/report"), None).await;
        assert_eq!((minor(&report, "codes"), minor(&report, "held")), (1_201, 1));
        pass(app, Duration::from_hours(2)).await;
        assert_eq!(world.count("north", &program).await, (0, 0));
        assert_eq!(audit_tenant(&north).await, 0);
    })
    .await
    .unwrap();
}

/// Hai khách cùng có một mã thì không gộp được cho tới khi một bên đổi: không bên nào mất mã, không mã nào mở hai chương trình.
#[tokio::test]
async fn trung_ma_thi_khong_gop() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (app, tree) = (&world.app, &world.tree);
        world.coded(tree.b, "TRUNG", json!({})).await;
        world.split().await;
        let body = json!({"org_id": tree.a.as_uuid(), "program": plan(json!({"trigger": "code"}))});
        let program = id(&ok(app, "north", "POST", "/promotions/programs", Some(body)).await);
        let code = json!({"program_id": program, "code": "TRUNG", "terms": {}});
        ok(app, "north", "POST", "/promotions/codes", Some(code)).await;
        let error = app.merge_tenant("acme-a", "acme", tree.root).await.unwrap_err().to_string();
        assert!(error.contains("promotions_code"), "{error}");
        // Xoá bản nháp giữ mã đó ở một bên thì gộp được.
        app.users().set("north", boss().in_tenant(app.tenant("acme-a").await.unwrap().id()));
        ok(app, "north", "DELETE", &format!("/promotions/programs/{program}"), None).await;
        world.join().await;
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}
