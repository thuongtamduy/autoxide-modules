//! Một lần giữ lấy hàng ở hai kho: đi hết, hoàn lại, giao từng phần, và database của bản đầu tiên chỉ có một trạng thái chung cho cả hai kho.

use autoxide_kernel::access::{Grant, Principal, Scope};
use autoxide_kernel::time::{Duration, Timestamp};

use super::*;
use crate::api::{HoldStatus, ReturnRequest};
use crate::entity::Reservation;

const BIG: &str = "orders:lon";

/// Kho của nhánh 3 cái, kho tổng 4 cái; `orders:lon` giữ 5: 3 ở nhánh, 2 ở kho tổng.
struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
    branch: String,
    top: String,
    pan: String,
    start: Timestamp,
}

impl World {
    async fn new(test: &TestDatabase) -> World {
        let app = app(test).await;
        let acme = app.default_tenant();
        let tree = Tree::planned().plant(&acme).await;
        let house = |org: OrgId, priority: i32| json!({"org_id": org.as_uuid(), "serves": "everyone", "priority": priority});
        let branch = warehouse(&app, "NHANH", house(tree.a, 1)).await;
        let top = warehouse(&app, "GOC", house(tree.root, 2)).await;
        let pan = goods(&app, "CHAO").await;
        post(&app, receipt(&branch, &pan, 3)).await;
        post(&app, receipt(&top, &pan, 4)).await;
        let world = World { app, acme, tree, branch, top, pan, start: Timestamp::now() };
        let lines = [of(&world.pan, 5)];
        let until = world.start + Duration::from_hours(24 * 25);
        let request = HoldRequest::new(named(BIG), world.tree.a, &lines).until(until);
        let held = orders(&world.app).hold(&world.acme, Actor::system(), request).await.unwrap();
        assert!(matches!(held, Held::Held(_)), "{held:?}");
        assert_eq!(world.both().await, [(3, 3), (4, 2)]);
        world
    }

    /// (có sẵn, đang giữ) ở kho nhánh và kho tổng.
    async fn both(&self) -> [(i64, i64); 2] {
        let branch = numbers(&self.app, &self.branch, &self.pan).await;
        let top = numbers(&self.app, &self.top, &self.pan).await;
        [(branch.0, branch.1), (top.0, top.1)]
    }

    async fn part(&self, key: &str, quantity: i64) -> Hold {
        let lines = [of(&self.pan, quantity)];
        let orders = orders(&self.app);
        let part = orders.commit_part(&self.acme, Actor::system(), named(BIG), key, &lines);
        part.await.unwrap()
    }

    async fn commit(&self) -> Hold {
        orders(&self.app).commit(&self.acme, Actor::system(), named(BIG)).await.unwrap()
    }
}

#[tokio::test]
async fn di_het_roi_hoan_het() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let gone = world.commit().await;
        assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Committed, false));
        assert_eq!(world.both().await, [(0, 0), (2, 0)]);
        let lines = [of(&world.pan, 5)];
        let request = ReturnRequest::new("r1", named(BIG), &lines);
        orders(&world.app).take_back(&world.acme, Actor::system(), request).await.unwrap();
        assert_eq!(world.both().await, [(3, 0), (4, 0)]);
        audit(&world.app).await;
    })
    .await
    .unwrap();
}

/// Gọi lại lệnh giao một phần thì không trừ thêm ở kho nào, kể cả sau khi đơn đã đổi; phần còn lại vẫn đổi và giao được.
#[tokio::test]
async fn giao_mot_phan_goi_lai_roi_doi() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        world.part("p1", 2).await;
        let after = world.both().await;
        assert_eq!(after.iter().map(|house| house.1).sum::<i64>(), 3);
        world.part("p1", 2).await;
        assert_eq!(world.both().await, after);
        let gone = world.part("p2", 1).await;
        assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Held, false));
        let four = [of(&world.pan, 4)];
        let request = HoldRequest::new(named(BIG), world.tree.a, &four);
        let changed = orders(&world.app).change(&world.acme, Actor::system(), request).await;
        assert!(matches!(changed.unwrap(), Held::Held(_)));
        let before = world.both().await;
        world.part("p1", 2).await;
        assert_eq!(world.both().await, before);
        let gone = world.commit().await;
        assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Committed, false));
        assert_eq!(world.both().await.iter().map(|house| house.0).sum::<i64>(), 3);
        audit(&world.app).await;
    })
    .await
    .unwrap();
}

/// Bản đầu tiên chỉ có trạng thái chung: nâng lên thì mỗi phần lấy trạng thái từ sổ kho, và lượt đầu ngày ghi lại lần giữ cho đúng. Tới hạn thì phần còn giữ
/// tự về kho.
#[tokio::test]
async fn nang_len_khi_moi_kho_mot_trang_thai() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        world.part("p1", 3).await;
        assert_eq!(world.both().await, [(0, 0), (4, 2)]);
        let write = world.acme.db().begin_write().await.unwrap();
        let wrong = write.update::<Reservation>().set(Reservation::STATUS, "committed".to_owned());
        wrong.exec().await.unwrap();
        write.commit().await.unwrap();
        tables::redo_since_base(&world.app).await;
        audit(&world.app).await;
        let hold = orders(&world.app).find_hold(&world.acme, named(BIG)).await.unwrap().unwrap();
        let mut parts: Vec<_> = hold
            .lines
            .iter()
            .map(|line| (line.warehouse_id == uuid(&world.top), line.quantity, line.status))
            .collect();
        parts.sort_by_key(|part| part.0);
        assert_eq!(parts, [(false, 3, HoldStatus::Committed), (true, 2, HoldStatus::Held)]);
        let day = (world.start + Duration::from_hours(48)).date_utc();
        let day = Timestamp::parse_rfc3339(&format!("{day}T17:10:00Z")).unwrap();
        daily::new_day(&world.app, day).await;
        let read = world.acme.db().read_latest();
        assert_eq!(read.find::<Reservation>().one().await.unwrap().unwrap().status, "held");
        world.app.clock().set(world.start + Duration::from_hours(24 * 60));
        drain(&world.app).await;
        assert_eq!(world.both().await, [(0, 0), (4, 0)]);
        audit(&world.app).await;
    })
    .await
    .unwrap();
}

/// Nút bán không còn ở khách này (dữ liệu của bản 0.9): người của các kho xem và nhả được, dù module nào giữ. Người chỉ có quyền đọc, hay chỉ có quyền ở một
/// trong hai kho, thì không nhả được.
#[tokio::test]
async fn nut_ban_khong_con_thi_nguoi_cua_kho_nha() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let hold = orders(app).find_hold(&world.acme, named(BIG)).await.unwrap().unwrap();
        let own = format!("/holds/{}", hold.id);
        let release = format!("{own}/release");
        refused(app, "ada", "POST", &release, None, (409, "inventory.hold_owned")).await;
        let write = world.acme.db().begin_write().await.unwrap();
        let update = write.update::<Reservation>().set(Reservation::ORG_ID, Uuid::from_u128(0xF0E));
        update.filter(Reservation::ID.eq(hold.id)).exec().await.unwrap();
        write.commit().await.unwrap();

        let person = |n: u128, permissions: &[&str], unit: OrgId| {
            let grants = permissions
                .iter()
                .map(move |one| ((*one).to_owned(), Grant::new(unit, Scope::Subtree)));
            Principal::with_grants(Uuid::from_u128(n), grants)
        };
        app.users().set("xem", person(0xB0B, &["inventory.read"], world.tree.root));
        let both = ["inventory.read", "inventory.write"];
        app.users().set("nhanh", person(0xB0C, &both, world.tree.a));
        app.users().set("khac", person(0xB0D, &both, world.tree.b));
        assert_eq!(ok(app, "nhanh", "GET", &own, None).await["status"], "held");
        let hidden = (404, "inventory.hold_not_found");
        refused(app, "khac", "GET", &own, None, hidden).await;
        refused(app, "khac", "POST", &release, None, hidden).await;
        refused(app, "xem", "POST", &release, None, (403, "permission_denied")).await;
        refused(app, "nhanh", "POST", &release, None, hidden).await;
        assert_eq!(world.both().await, [(3, 3), (4, 2)]);
        for _ in 0..2 {
            assert_eq!(ok(app, "ada", "POST", &release, None).await["status"], "released");
        }
        assert_eq!(world.both().await, [(3, 0), (4, 0)]);
    })
    .await
    .unwrap();
}
