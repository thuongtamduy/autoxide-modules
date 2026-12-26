//! Tách nhánh, đổi ở một hay cả hai bên, rồi gộp về: lần giữ lấy hàng ở hai bên phải nói đúng phần nào còn giữ, phần nào đã đi, phần nào đã nhả.
//! [`audit_tenant`] so lại số giữ với các dòng giữ sau mỗi bước.

use autoxide_kernel::access::Principal;
use autoxide_kernel::time::{Duration, Timestamp};

use super::*;
use crate::api::{HoldStatus, ReturnRequest};
use crate::entity::Reservation;
use crate::standing::{lines_of, standing};

/// Gốc có kho tổng 4 cái, nhánh A có kho 3 cái; `orders:lon` giữ 5: 3 ở nhánh, 2 ở gốc.
struct World {
    app: TestApp,
    acme: TenantContext,
    tree: Tree,
    /// Kho của nhánh, kho tổng.
    branch: String,
    top: String,
    pan: String,
    start: Timestamp,
}

const BIG: &str = "orders:lon";

fn boss() -> Principal {
    Principal::new(Uuid::from_u128(ADA), everything().into_iter().map(str::to_owned))
}

impl World {
    async fn new(test: &TestDatabase) -> World {
        let app = TestApp::builder(test)
            .setting("APP_CATALOG_LAW_PACK", "none")
            .tenant("acme")
            .placement("spare")
            .principal_in("acme", "ada", boss())
            .publish_users()
            .module(content::module())
            .module(::catalog::module())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let tree = Tree::planned().plant(&acme).await;
        let house = |org: OrgId, priority: i32| json!({"org_id": org.as_uuid(), "serves": "everyone", "priority": priority});
        let branch = warehouse(&app, "NHANH", house(tree.a, 1)).await;
        let top = warehouse(&app, "GOC", house(tree.root, 2)).await;
        let pan = goods_at(&app, "CHAO", None, json!({})).await;
        post(&app, receipt(&branch, &pan, 3)).await;
        post(&app, receipt(&top, &pan, 4)).await;
        let world = World { app, acme, tree, branch, top, pan, start: Timestamp::now() };
        world.hold(&world.acme, BIG, 5, Duration::from_hours(24 * 25)).await;
        world
    }

    async fn hold(&self, tenant: &TenantContext, key: &str, quantity: i64, until: Duration) {
        let lines = [of(&self.pan, quantity)];
        let request = HoldRequest::new(named(key), self.tree.a, &lines).until(self.start + until);
        let held = orders(&self.app).hold(tenant, Actor::system(), request).await.unwrap();
        assert!(matches!(held, Held::Held(_)), "{held:?}");
    }

    async fn split(&self) -> TenantContext {
        let north = self.app.split_tenant("acme", self.tree.a, "acme-a", "spare").await.unwrap();
        self.app.users().set("north", boss().in_tenant(north.id()));
        audit_tenant(&self.acme).await;
        audit_tenant(&north).await;
        north
    }

    async fn merge(&self) {
        self.app.merge_tenant("acme-a", "acme", self.tree.root).await.unwrap();
        drain(&self.app).await;
        audit_tenant(&self.acme).await;
        // Tóm tắt nào cũng đã khớp với các dòng: lọc theo trạng thái ra đúng.
        let read = self.acme.db().read_latest();
        for row in read.find::<Reservation>().all().await.unwrap() {
            let lines = lines_of(&read, row.id).await.unwrap();
            assert_eq!(standing(row.clone(), &lines), row);
        }
    }

    async fn commit(&self, tenant: &TenantContext) -> Result<Hold, String> {
        let answer = orders(&self.app).commit(tenant, Actor::system(), named(BIG)).await;
        answer.map_err(|error| error.code().to_owned())
    }

    async fn release(&self, tenant: &TenantContext) -> Result<Hold, String> {
        let answer = orders(&self.app).release(tenant, Actor::system(), named(BIG)).await;
        answer.map_err(|error| error.code().to_owned())
    }

    async fn keep(&self, tenant: &TenantContext, until: Option<Timestamp>) -> Result<Hold, String> {
        let answer = orders(&self.app).keep(tenant, Actor::system(), named(BIG), until).await;
        answer.map_err(|error| error.code().to_owned())
    }

    async fn find(&self, tenant: &TenantContext, key: &str) -> Hold {
        orders(&self.app).find_hold(tenant, named(key)).await.unwrap().unwrap()
    }

    /// (có sẵn, đang giữ) ở kho nhánh và kho tổng, hỏi ở khách cũ.
    async fn both(&self) -> [(i64, i64); 2] {
        let (branch, top) = (
            numbers(&self.app, &self.branch, &self.pan).await,
            numbers(&self.app, &self.top, &self.pan).await,
        );
        [(branch.0, branch.1), (top.0, top.1)]
    }

    async fn days_later(&self, days: i64) {
        self.app.clock().set(self.start + Duration::from_hours(24 * days));
        drain(&self.app).await;
        audit_tenant(&self.acme).await;
    }
}

/// Ca đã báo: ở khách mới lần giữ được trừ hay được nhả, gộp về, để 60 ngày. Phần còn lại phải tự nhả, và không chặn lần giữ quá hạn khác.
#[tokio::test]
async fn phan_con_lai_van_tu_nha() {
    for sold in [true, false] {
        TestDatabase::run(async |test| {
            let world = World::new(test).await;
            world.hold(&world.acme, "orders:khac", 1, Duration::from_hours(24 * 25)).await;
            let north = world.split().await;
            let gone = if sold { world.commit(&north).await } else { world.release(&north).await };
            assert_eq!(gone.unwrap().lines.len(), 1);
            world.merge().await;
            assert_eq!(world.both().await, [(if sold { 0 } else { 3 }, 0), (4, 3)]);
            world.days_later(60).await;
            assert_eq!(world.both().await, [(if sold { 0 } else { 3 }, 0), (4, 0)]);
            assert_eq!(world.find(&world.acme, "orders:khac").await.status, HoldStatus::Expired);
            let status = world.find(&world.acme, BIG).await.status;
            assert_eq!(status == HoldStatus::Committed, sold, "{status:?}");
        })
        .await
        .unwrap();
    }
}

fn code<T>(code: &str) -> Result<T, String> {
    Err(code.to_owned())
}

/// Trạng thái các phần, kho nhánh trước.
fn parts(world: &World, hold: &Hold) -> Vec<(i64, HoldStatus)> {
    let mut lines: Vec<_> = hold.lines.iter().collect();
    lines.sort_by_key(|line| line.warehouse_id != uuid(&world.branch));
    lines.iter().map(|line| (line.quantity, line.status)).collect()
}

/// Không bên nào đụng tới: gộp về thì y như chưa tách, trừ được cả 5, hoàn được cả 5.
#[tokio::test]
async fn gop_khi_con_nguyen() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        world.split().await;
        world.merge().await;
        assert_eq!(world.both().await, [(3, 3), (4, 2)]);
        let gone = world.commit(&world.acme).await.unwrap();
        assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Committed, false));
        assert_eq!(world.both().await, [(0, 0), (2, 0)]);
        let lines = [of(&world.pan, 5)];
        let request = ReturnRequest::new("r1", named(BIG), &lines);
        orders(&world.app).take_back(&world.acme, Actor::system(), request).await.unwrap();
        assert_eq!(world.both().await, [(3, 0), (4, 0)]);
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Bên tách đã trừ: gộp về thì trừ nốt đúng phần còn lại, hoàn được phần đã đi cả trước lẫn sau khi trừ nốt.
#[tokio::test]
async fn ben_tach_da_tru() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let north = world.split().await;
        world.commit(&north).await.unwrap();
        world.merge().await;
        let hold = world.find(&world.acme, BIG).await;
        assert_eq!(parts(&world, &hold), [(3, HoldStatus::Committed), (2, HoldStatus::Held)]);
        assert_eq!((hold.status, hold.is_incomplete()), (HoldStatus::Held, false));
        let back = async |key: &str, quantity: i64| {
            let lines = [of(&world.pan, quantity)];
            let request = ReturnRequest::new(key, named(BIG), &lines);
            let answer = orders(&world.app).take_back(&world.acme, Actor::system(), request).await;
            answer.map(drop).map_err(|error| error.code().to_owned())
        };
        assert_eq!(back("r1", 4).await, code("inventory.returned_too_much"));
        assert_eq!(back("r1", 1).await, Ok(()));
        for _ in 0..2 {
            let gone = world.commit(&world.acme).await.unwrap();
            assert_eq!(gone.status, HoldStatus::Committed);
            assert_eq!(world.both().await, [(1, 0), (2, 0)]);
        }
        assert_eq!(world.release(&world.acme).await, code("inventory.hold_committed"));
        assert_eq!(back("r2", 4).await, Ok(()));
        assert_eq!(world.both().await, [(3, 0), (4, 0)]);
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Bên tách đã nhả: không coi là còn đủ hàng cho đơn. Trừ, gia hạn, giữ lại cùng khoá đều báo; nhả nốt được, gọi lại cũng vậy.
#[tokio::test]
async fn ben_tach_da_nha() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let north = world.split().await;
        world.release(&north).await.unwrap();
        world.merge().await;
        let hold = world.find(&world.acme, BIG).await;
        assert_eq!(parts(&world, &hold), [(3, HoldStatus::Released), (2, HoldStatus::Held)]);
        assert!(hold.is_incomplete());
        let incomplete = code("inventory.hold_incomplete");
        assert_eq!(world.commit(&world.acme).await, incomplete);
        assert_eq!(world.keep(&world.acme, None).await, incomplete);
        let lines = [of(&world.pan, 5)];
        let request = HoldRequest::new(named(BIG), world.tree.a, &lines);
        let again = orders(&world.app).hold(&world.acme, Actor::system(), request).await;
        assert_eq!(again.unwrap_err().code(), "inventory.hold_incomplete");
        for _ in 0..2 {
            let gone = world.release(&world.acme).await.unwrap();
            assert_eq!((gone.status, gone.is_incomplete()), (HoldStatus::Released, false));
        }
        assert_eq!(world.commit(&world.acme).await, code("inventory.hold_closed"));
        assert_eq!(world.both().await, [(3, 0), (4, 0)]);
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Cả hai bên đều đổi: mọi cặp trừ / nhả. Hai bên cùng trừ thì là đã giao đủ; một bên nhả thì đơn thiếu và không ai được tưởng là đủ.
#[tokio::test]
async fn hai_ben_deu_doi() {
    for (north_sells, south_sells) in [(true, true), (true, false), (false, true), (false, false)] {
        TestDatabase::run(async |test| {
            let world = World::new(test).await;
            let north = world.split().await;
            for (tenant, sells) in [(&north, north_sells), (&world.acme, south_sells)] {
                let gone =
                    if sells { world.commit(tenant).await } else { world.release(tenant).await };
                gone.unwrap();
            }
            world.merge().await;
            let left = [(if north_sells { 0 } else { 3 }, 0), (if south_sells { 2 } else { 4 }, 0)];
            assert_eq!(world.both().await, left);
            let hold = world.find(&world.acme, BIG).await;
            let status = |sold| if sold { HoldStatus::Committed } else { HoldStatus::Released };
            assert_eq!(parts(&world, &hold), [(3, status(north_sells)), (2, status(south_sells))]);
            assert_eq!(hold.status, status(north_sells || south_sells));
            let commit = world.commit(&world.acme).await.map(|hold| hold.status);
            let release = world.release(&world.acme).await.map(|hold| hold.status);
            match (north_sells, south_sells) {
                (true, true) => {
                    assert_eq!(commit, Ok(HoldStatus::Committed));
                    assert_eq!(release, code("inventory.hold_committed"));
                }
                (false, false) => {
                    assert_eq!(commit, code("inventory.hold_closed"));
                    assert_eq!(release, Ok(HoldStatus::Released));
                }
                _ => {
                    assert_eq!(commit, code("inventory.hold_incomplete"));
                    assert_eq!(release, Ok(HoldStatus::Committed));
                }
            }
            world.days_later(60).await;
            assert_eq!(world.both().await, left);
        })
        .await
        .unwrap();
    }
}

/// Hạn hai bên khác nhau: lần giữ sống tới hạn xa nhất. Bên nhận đã để phần của mình hết hạn thì phần kia không bị nhả theo hạn cũ.
#[tokio::test]
async fn han_xa_nhat_thang() {
    for expired in [false, true] {
        TestDatabase::run(async |test| {
            let world = World::new(test).await;
            let north = world.split().await;
            let later = world.start + Duration::from_hours(24 * 50);
            world.keep(&north, Some(later)).await.unwrap();
            if expired {
                world.days_later(30).await;
            }
            world.merge().await;
            let hold = world.find(&world.acme, BIG).await;
            // PostgreSQL giữ tới micro giây.
            let until = hold.until.unwrap().as_unix_seconds();
            assert_eq!((hold.status, until), (HoldStatus::Held, later.as_unix_seconds()));
            world.days_later(40).await;
            let south = if expired { (4, 0) } else { (4, 2) };
            assert_eq!(world.both().await, [(3, 3), south]);
            world.days_later(51).await;
            assert_eq!(world.both().await, [(3, 0), (4, 0)]);
            assert_eq!(world.find(&world.acme, BIG).await.status, HoldStatus::Expired);
        })
        .await
        .unwrap();
    }
}

/// Phiếu chuyển đang đi đường giữa hai bên: để nguyên thì gộp về nhận được; huỷ ở bên gửi thì hàng về đúng chỗ, gộp về không nhận thêm được.
#[tokio::test]
async fn chuyen_kho_dang_di() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        post(app, receipt(&world.branch, &world.pan, 10)).await;
        post(app, receipt(&world.top, &world.pan, 10)).await;
        let send = async |from: &str, to: &str, quantity: i64| {
            let body = json!({"from_warehouse_id": from, "to_warehouse_id": to, "lines": [{"variant_id": world.pan, "quantity": quantity}]});
            format!("/transfers/{}", id(&ok(app, "ada", "POST", "/transfers", Some(body)).await))
        };
        let (up, up_back) =
            (send(&world.branch, &world.top, 1).await, send(&world.branch, &world.top, 2).await);
        let (down, down_back) =
            (send(&world.top, &world.branch, 3).await, send(&world.top, &world.branch, 4).await);
        assert_eq!(world.both().await, [(10, 3), (7, 2)]);
        let north = world.split().await;
        ok(app, "north", "POST", &format!("{up_back}/cancel"), None).await;
        ok(app, "ada", "POST", &format!("{down_back}/cancel"), None).await;
        audit_tenant(&north).await;
        world.commit(&north).await.unwrap();
        world.merge().await;
        assert_eq!(world.both().await, [(9, 0), (11, 2)]);
        for closed in [&up_back, &down_back] {
            let uri = format!("{closed}/receive");
            let expected = (409, "inventory.transfer_closed");
            refused(app, "ada", "POST", &uri, Some(json!({})), expected).await;
        }
        for open in [&up, &down] {
            ok(app, "ada", "POST", &format!("{open}/receive"), Some(json!({}))).await;
        }
        assert_eq!(world.both().await, [(12, 0), (12, 2)]);
        world.commit(&world.acme).await.unwrap();
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Hai bên cùng nhận hàng hoàn bằng một khoá: lượt gộp không bị từ chối, và gọi lại lệnh của bên nào cũng không cộng thêm.
#[tokio::test]
async fn khoa_hoan_trung_o_hai_ben() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let north = world.split().await;
        let back = async |tenant: &TenantContext, quantity: i64| {
            let lines = [of(&world.pan, quantity)];
            let request = ReturnRequest::new("tra-1", named(BIG), &lines);
            let answer = orders(&world.app).take_back(tenant, Actor::system(), request).await;
            answer.map(drop).map_err(|error| error.code().to_owned())
        };
        for (tenant, quantity) in [(&north, 2), (&world.acme, 1)] {
            world.commit(tenant).await.unwrap();
            assert_eq!(back(tenant, quantity).await, Ok(()));
        }
        world.merge().await;
        assert_eq!(world.both().await, [(2, 0), (3, 0)]);
        assert_eq!(back(&world.acme, 2).await, Ok(()));
        assert_eq!(back(&world.acme, 1).await, Ok(()));
        assert_eq!(back(&world.acme, 3).await, code("inventory.return_key_reused"));
        assert_eq!(world.both().await, [(2, 0), (3, 0)]);
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Kiểm kê đang mở, lô hết hạn trong lúc tách: gộp về rồi chốt, trừ như thường.
#[tokio::test]
async fn kiem_ke_va_lo_qua_luot_tach() {
    TestDatabase::run(async |test| {
        let world = World::new(test).await;
        let app = &world.app;
        let count = json!({"warehouse_id": world.branch});
        let count =
            format!("/counts/{}", id(&ok(app, "ada", "POST", "/counts", Some(count)).await));
        let lines = json!({"lines": [{"variant_id": world.pan, "counted": 5}]});
        ok(app, "ada", "PUT", &format!("{count}/lines"), Some(lines)).await;
        let north = world.split().await;
        world.commit(&north).await.unwrap();
        world.merge().await;
        // Đếm được 5 khi sổ ghi 3: thừa 2, dù 3 cái đã bán ở khách kia.
        ok(app, "ada", "POST", &format!("{count}/post"), Some(json!({}))).await;
        assert_eq!(world.both().await, [(2, 0), (4, 2)]);
        world.commit(&world.acme).await.unwrap();
        assert_eq!(world.both().await, [(2, 0), (2, 0)]);
        audit_tenant(&world.acme).await;
    })
    .await
    .unwrap();
}

/// Database đã tách rồi gộp bằng bản TRƯỚC: lần giữ chỉ có một trạng thái chung, sai với một kho. Nâng lên thì mỗi phần lấy lại trạng thái từ sổ kho, và lượt
/// đầu ngày ghi lại lần giữ cho đúng.
#[tokio::test]
async fn du_lieu_da_lech_tu_chua() {
    for north_sells in [true, false] {
        TestDatabase::run(async |test| {
            let world = World::new(test).await;
            let north = world.split().await;
            // Bên tách đã trừ, bên nhận còn giữ; hay bên nhận đã nhả, bên tách còn giữ.
            let gone = if north_sells {
                world.commit(&north).await
            } else {
                world.release(&world.acme).await
            };
            gone.unwrap();
            world.merge().await;
            // Bản trước: lần giữ của khách nhận thắng cả cụm.
            let kept = if north_sells { "held" } else { "released" };
            let write = world.acme.db().begin_write().await.unwrap();
            let update = write.update::<Reservation>().set(Reservation::STATUS, kept.to_owned());
            update.exec().await.unwrap();
            write.commit().await.unwrap();
            tables::redo_last(&world.app).await;
            audit_tenant(&world.acme).await;
            let expected = if north_sells {
                [(3, HoldStatus::Committed), (2, HoldStatus::Held)]
            } else {
                [(3, HoldStatus::Held), (2, HoldStatus::Released)]
            };
            assert_eq!(parts(&world, &world.find(&world.acme, BIG).await), expected);
            let day = (world.start + Duration::from_hours(48)).date_utc();
            let day = Timestamp::parse_rfc3339(&format!("{day}T17:10:00Z")).unwrap();
            daily::new_day(&world.app, day).await;
            let read = world.acme.db().read_latest();
            let row = read.find::<Reservation>().one().await.unwrap().unwrap();
            assert_eq!(row.status, "held");
            world.days_later(60).await;
            assert_eq!(world.both().await, [(if north_sells { 0 } else { 3 }, 0), (4, 0)]);
        })
        .await
        .unwrap();
    }
}
