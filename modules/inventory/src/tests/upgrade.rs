//! Nâng database có dữ liệu của phần 1 (`m0001`–`m0003`) lên bản hiện tại, lùi, rồi nâng lại: hàng cũ chưa có giá vốn, bán tới ngày cuối như trước, phiếu chuyển
//! cũ không mở ra thành "chờ giải quyết".

use std::cell::Cell;

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::*;
use crate::entity::Reservation;

/// Lô như bảng lúc `m0001`.
#[derive(Record, Clone, Debug)]
#[record(table = "inventory_lot", scope = tenant)]
struct OldLot {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    stock_id: Uuid,
    warehouse_id: Uuid,
    variant_id: Uuid,
    code: String,
    expires_on: Option<Date>,
    on_hand: i64,
    reserved: i64,
    promise: bool,
    corrected: i64,
    told: i32,
    search_text: String,
    created_at: Timestamp,
}

/// Dòng tồn như bảng lúc `m0001`.
#[derive(Record, Clone, Debug)]
#[record(table = "inventory_stock", scope = tenant)]
struct OldStock {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    warehouse_id: Uuid,
    variant_id: Uuid,
    on_hand: i64,
    reserved: i64,
    sequence: i64,
    level: String,
    level_at: Timestamp,
    settings_at: Timestamp,
    updated_at: Timestamp,
}

/// Phiếu chuyển như bảng lúc `m0001`.
#[derive(Record, Clone, Debug)]
#[record(table = "inventory_transfer", scope = tenant)]
struct OldTransfer {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    from_warehouse_id: Uuid,
    to_warehouse_id: Uuid,
    to_org_id: Uuid,
    status: String,
    created_by_kind: String,
    sent_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "inventory_transfer_line", scope = tenant)]
struct OldTransferLine {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    transfer_id: Uuid,
    to_warehouse_id: Uuid,
    variant_id: Uuid,
    lot_id: Uuid,
    lot_code: String,
    quantity: i64,
    received: Option<i64>,
    open: bool,
}

#[tokio::test]
async fn nang_tu_phan_mot() {
    let released = ["m0001_base", "m0002_hold_parts", "m0003_replay"];
    let day = Date::new(2099, 5, 6).unwrap();
    let seed = async |database: &Database| {
        let now = Timestamp::now();
        let org = Uuid::from_u128(1);
        let tenant_id = TenantKey::new(TenantId::from_uuid(org));
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        let stock = OldStock {
            id: Uuid::from_u128(5),
            tenant_id,
            org_id: org,
            warehouse_id: Uuid::from_u128(3),
            variant_id: Uuid::from_u128(4),
            on_hand: 7,
            reserved: 0,
            sequence: 1,
            level: "in_stock".to_owned(),
            level_at: now,
            settings_at: now,
            updated_at: now,
        };
        write.insert(stock).exec().await.unwrap();
        for (n, expires_on) in [(10, Some(day)), (11, None)] {
            let lot = OldLot {
                id: Uuid::from_u128(n),
                tenant_id,
                org_id: org,
                stock_id: Uuid::from_u128(5),
                warehouse_id: Uuid::from_u128(3),
                variant_id: Uuid::from_u128(4),
                code: format!("L{n}"),
                expires_on,
                on_hand: 3,
                reserved: 0,
                promise: false,
                corrected: 0,
                told: 0,
                search_text: String::new(),
                created_at: now,
            };
            write.insert(lot).exec().await.unwrap();
        }
        for (n, status, received, open) in [
            (20, "in_transit", None, true),
            (21, "received", Some(9), false),
            (22, "received", Some(4), false),
            (23, "cancelled", None, false),
        ] {
            let paper = OldTransfer {
                id: Uuid::from_u128(n),
                tenant_id,
                org_id: org,
                from_warehouse_id: Uuid::from_u128(3),
                to_warehouse_id: Uuid::from_u128(6),
                to_org_id: org,
                status: status.to_owned(),
                created_by_kind: "user".to_owned(),
                sent_at: now,
                updated_at: now,
            };
            write.insert(paper).exec().await.unwrap();
            let line = OldTransferLine {
                id: Uuid::from_u128(n + 100),
                tenant_id,
                transfer_id: Uuid::from_u128(n),
                to_warehouse_id: Uuid::from_u128(6),
                variant_id: Uuid::from_u128(4),
                lot_id: Uuid::from_u128(10),
                lot_code: "L10".to_owned(),
                quantity: 9,
                received,
                open,
            };
            write.insert(line).exec().await.unwrap();
        }
        write.commit().await.unwrap();
    };
    let check = async |database: &Database, (): &()| {
        let read = autoxide_testkit::all_tenants(database).read();
        let lots: Vec<Lot> = read.find().order_asc(Lot::ID).all().await.unwrap();
        let days: Vec<_> = lots.iter().map(|lot| lot.sell_until).collect();
        assert_eq!(days, [Some(day), None]);
        assert!(lots.iter().all(|lot| (lot.costed, lot.serials, lot.on_hand) == (0, 0, 3)));
        assert!(lots.iter().all(|lot| lot.cost_currency.is_none()));
        let papers: Vec<Transfer> = read.find().all().await.unwrap();
        assert!(papers.len() == 4 && papers.iter().all(|paper| !paper.discrepancy));
        let lines: Vec<TransferLine> = read.find().order_asc(TransferLine::ID).all().await.unwrap();
        let parts: Vec<_> = lines
            .iter()
            .map(|line| (line.received, line.returned, line.lost, line.missing(), line.open))
            .collect();
        assert_eq!(
            parts,
            [
                (None, 0, 0, 9, true),
                (Some(9), 0, 0, 0, false),
                (Some(4), 0, 5, 0, false),
                (None, 9, 0, 0, false),
            ]
        );
    };
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}

/// Lùi rồi nâng lại `m0004` khi có phiếu `handed_over` của bản cũ, phiếu huỷ nửa chừng, và phiếu còn đi đường.
#[tokio::test]
async fn lui_roi_nang_lai() {
    let released = ["m0001_base", "m0002_hold_parts", "m0003_replay"];
    let times = Cell::new(0);
    let check = async |database: &autoxide_kernel::database::Database, (): &()| {
        times.set(times.get() + 1);
        let org = Uuid::from_u128(1);
        let tenant_id = TenantKey::new(TenantId::from_uuid(org));
        let now = Timestamp::now();
        if times.get() == 1 {
            let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
            for (n, status, received, returned, lost) in [
                (1_u128, "handed_over", 2, 0, 3),
                (2, "received", 2, 3, 0),
                (3, "in_transit", 2, 0, 0),
                // Về lại hết: lùi thì bỏ, không thì nâng lại nó thành hàng mất.
                (4, "received", 0, 5, 0),
                // Về bao nhiêu, mất bấy nhiêu: phần mất còn đó.
                (5, "received", 0, 2, 3),
                (6, "received", 1, 2, 2),
            ] {
                write
                    .insert(Transfer {
                        id: Uuid::from_u128(n),
                        tenant_id,
                        org_id: org,
                        from_warehouse_id: Uuid::from_u128(3),
                        to_warehouse_id: Uuid::from_u128(6),
                        to_org_id: org,
                        status: status.to_owned(),
                        reference: None,
                        note: None,
                        created_by: None,
                        created_by_kind: "user".to_owned(),
                        sent_at: now,
                        closed_at: None,
                        closed_by: None,
                        discrepancy: false,
                        settled_at: None,
                        settled_by: None,
                        updated_at: now,
                    })
                    .exec()
                    .await
                    .unwrap();
                write
                    .insert(TransferLine {
                        id: Uuid::from_u128(n + 100),
                        tenant_id,
                        transfer_id: Uuid::from_u128(n),
                        to_warehouse_id: Uuid::from_u128(6),
                        variant_id: Uuid::from_u128(4),
                        lot_id: Uuid::from_u128(10),
                        lot_code: String::new(),
                        manufactured_on: None,
                        expires_on: None,
                        quantity: 5,
                        received: Some(received),
                        extra: 0,
                        returned,
                        lost,
                        sent_costed: 0,
                        sent_cost_minor: 0,
                        sent_cost_currency: None,
                        costed: 0,
                        cost_minor: 0,
                        cost_currency: None,
                        open: status == "in_transit",
                    })
                    .exec()
                    .await
                    .unwrap();
            }
            write.commit().await.unwrap();
            return;
        }
        let read = autoxide_testkit::all_tenants(database).read();
        let lines: Vec<TransferLine> = read.find().order_asc(TransferLine::ID).all().await.unwrap();
        let parts: Vec<_> = lines
            .iter()
            .map(|line| {
                (line.quantity, line.received, line.returned, line.lost, line.missing(), line.open)
            })
            .collect();
        // (gửi, nhận, về, mất, còn thiếu, mở): phiếu còn trên đường chỉ còn phần chưa nhận.
        assert_eq!(
            parts,
            [
                (5, Some(2), 3, 0, 0, false),
                (2, Some(2), 0, 0, 0, false),
                (3, None, 0, 0, 3, true),
                (3, Some(0), 0, 3, 0, false),
                (3, Some(1), 0, 2, 0, false)
            ]
        );
    };
    TestDatabase::run_upgrade(crate::module(), &released, async |_| (), check).await.unwrap();
}

/// Lần giữ như bảng lúc `m0004`.
#[derive(Record, Clone, Debug)]
#[record(table = "inventory_reservation", scope = tenant)]
struct OldHold {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    key: String,
    owner: String,
    space: Uuid,
    status: String,
    asked: String,
    quantity: i64,
    expires_at: Option<Timestamp>,
    created_by_kind: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "inventory_reservation_line", scope = tenant)]
struct OldHoldLine {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    reservation_id: Uuid,
    stock_id: Uuid,
    warehouse_id: Uuid,
    variant_id: Uuid,
    lot_id: Uuid,
    quantity: i64,
    returned: i64,
    sequence: i64,
    status: String,
    expires_at: Option<Timestamp>,
}

/// `m0005`: bỏ hai cột của lần giữ mà không đổi lần giữ nào, và phiếu `handed_over` đọc được như phiếu đã nhận. Lùi thì hai cột có lại đúng số.
#[tokio::test]
async fn bo_cot_cua_lan_giu_nhieu_khach() {
    let released = ["m0001_base", "m0002_hold_parts", "m0003_replay", "m0004_costs_and_papers"];
    let org = Uuid::from_u128(1);
    let until = Timestamp::parse_rfc3339("2099-05-06T00:00:00Z").unwrap();
    let seed = async |database: &Database| {
        let now = Timestamp::now();
        let tenant_id = TenantKey::new(TenantId::from_uuid(org));
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        let hold = OldHold {
            id: Uuid::from_u128(7),
            tenant_id,
            org_id: org,
            key: "1".to_owned(),
            owner: "orders".to_owned(),
            space: Uuid::nil(),
            status: "held".to_owned(),
            asked: "[]".to_owned(),
            quantity: 5,
            expires_at: Some(until),
            created_by_kind: "system".to_owned(),
            created_at: now,
            updated_at: now,
        };
        write.insert(hold).exec().await.unwrap();
        for (n, quantity) in [(8_u128, 3), (9, 2)] {
            let line = OldHoldLine {
                id: Uuid::from_u128(n),
                tenant_id,
                org_id: org,
                reservation_id: Uuid::from_u128(7),
                stock_id: Uuid::from_u128(n + 10),
                warehouse_id: Uuid::from_u128(n + 20),
                variant_id: Uuid::from_u128(4),
                lot_id: Uuid::from_u128(n + 30),
                quantity,
                returned: 0,
                sequence: 1,
                status: "held".to_owned(),
                expires_at: Some(until),
            };
            write.insert(line).exec().await.unwrap();
        }
        for (n, status) in [(20_u128, "handed_over"), (21, "cancelled"), (22, "in_transit")] {
            let paper = OldTransfer {
                id: Uuid::from_u128(n),
                tenant_id,
                org_id: org,
                from_warehouse_id: Uuid::from_u128(3),
                to_warehouse_id: Uuid::from_u128(6),
                to_org_id: org,
                status: status.to_owned(),
                created_by_kind: "user".to_owned(),
                sent_at: now,
                updated_at: now,
            };
            write.insert(paper).exec().await.unwrap();
        }
        write.commit().await.unwrap();
    };
    let check = async |database: &Database, (): &()| {
        let read = autoxide_testkit::all_tenants(database).read();
        let hold = read.find::<Reservation>().one().await.unwrap().unwrap();
        assert_eq!((hold.status.as_str(), hold.expires_at), ("held", Some(until)));
        let lines = read.find::<ReservationLine>().order_asc(ReservationLine::ID);
        let lines: Vec<_> = lines.all().await.unwrap();
        let lines: Vec<_> =
            lines.iter().map(|line| (line.quantity, line.status.as_str())).collect();
        assert_eq!(lines, [(3, "held"), (2, "held")]);
        let papers = read.find::<Transfer>().order_asc(Transfer::ID).all().await.unwrap();
        let papers: Vec<_> = papers.iter().map(|paper| paper.status.as_str()).collect();
        assert_eq!(papers, ["received", "cancelled", "in_transit"]);
    };
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}

/// `m0005`: lần giữ còn mở mà một phần ở khách khác thì dừng nâng cấp và nêu nó; lần đã xong, đủ hàng ở đây (kể cả khi một phần đã đi), không
/// có hàng nào, hay không còn dòng nào đang giữ thì không.
#[tokio::test]
async fn lan_giu_thieu_mot_phan_thi_dung() {
    let released = ["m0001_base", "m0002_hold_parts", "m0003_replay", "m0004_costs_and_papers"];
    let org = Uuid::from_u128(1);
    let seed = async |database: &Database| {
        let now = Timestamp::now();
        let tenant_id = TenantKey::new(TenantId::from_uuid(org));
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        // Trạng thái, số đã giữ, các dòng ở đây.
        type Lines = &'static [(&'static str, i64)];
        let holds: [(&str, i64, Lines); 7] = [
            ("held", 5, &[("held", 5)]),
            ("held", 5, &[("held", 2)]),
            ("committed", 5, &[("committed", 2)]),
            ("held", 5, &[]),
            ("held", 5, &[("committed", 2), ("held", 3)]),
            ("held", 0, &[]),
            ("held", 5, &[("committed", 2)]),
        ];
        for (n, (status, quantity, lines)) in (1_u128..).zip(holds) {
            let id = Uuid::from_u128(n + 100);
            let hold = OldHold {
                id,
                tenant_id,
                org_id: org,
                key: format!("don-{n}"),
                owner: "orders".to_owned(),
                space: Uuid::nil(),
                status: status.to_owned(),
                asked: "[]".to_owned(),
                quantity,
                expires_at: None,
                created_by_kind: "system".to_owned(),
                created_at: now,
                updated_at: now,
            };
            write.insert(hold).exec().await.unwrap();
            for (at, (status, quantity)) in (0_u128..).zip(lines) {
                let place = n * 10 + at;
                let line = OldHoldLine {
                    id: Uuid::from_u128(place + 200),
                    tenant_id,
                    org_id: org,
                    reservation_id: id,
                    stock_id: Uuid::from_u128(place + 300),
                    warehouse_id: Uuid::from_u128(3),
                    variant_id: Uuid::from_u128(4),
                    lot_id: Uuid::from_u128(place + 400),
                    quantity: *quantity,
                    returned: 0,
                    sequence: 1,
                    status: (*status).to_owned(),
                    expires_at: None,
                };
                write.insert(line).exec().await.unwrap();
            }
        }
        write.commit().await.unwrap();
    };
    let done =
        TestDatabase::run_upgrade(crate::module(), &released, seed, async |_, (): &()| ()).await;
    let error = format!("{:?}", done.unwrap_err());
    let named: Vec<i32> = (1..=7).filter(|n| error.contains(&format!("`don-{n}`"))).collect();
    assert_eq!(named, [2, 4], "{error}");
}

/// Bản 0.9 CHÉP lần giữ, cùng ID, sang khách tách ra; dòng thì theo kho của nó. Hai bản cộng lại là đủ nhưng bản nào cũng thiếu: mỗi khách xét riêng, kể cả khi
/// hai bản nằm ở hai lượt đọc.
#[tokio::test]
async fn lan_giu_chep_o_hai_khach_thi_dung() {
    let released = ["m0001_base", "m0002_hold_parts", "m0003_replay", "m0004_costs_and_papers"];
    for before in [0_u128, 499] {
        let seed = async |database: &Database| {
            let now = Timestamp::now();
            let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
            let mut holds = Vec::new();
            let mut lines = Vec::new();
            let mut add = |tenant: u128, id: u128, quantity: i64, status: &str, here: i64| {
                let tenant_id = TenantKey::new(TenantId::from_uuid(Uuid::from_u128(tenant)));
                holds.push(OldHold {
                    id: Uuid::from_u128(id),
                    tenant_id,
                    org_id: Uuid::from_u128(1),
                    key: format!("don-{id}"),
                    owner: "orders".to_owned(),
                    space: Uuid::nil(),
                    status: status.to_owned(),
                    asked: "[]".to_owned(),
                    quantity,
                    expires_at: None,
                    created_by_kind: "system".to_owned(),
                    created_at: now,
                    updated_at: now,
                });
                let line = Uuid::from_u128(id * 10 + tenant);
                lines.push(OldHoldLine {
                    id: line,
                    tenant_id,
                    org_id: Uuid::from_u128(1),
                    reservation_id: Uuid::from_u128(id),
                    stock_id: line,
                    warehouse_id: Uuid::from_u128(3),
                    variant_id: Uuid::from_u128(4),
                    lot_id: line,
                    quantity: here,
                    returned: 0,
                    sequence: 1,
                    status: status.to_owned(),
                    expires_at: None,
                });
            };
            for n in 0..before {
                add(1, 1_000 + n, 1, "held", 1);
            }
            add(1, 5_000, 5, "held", 2);
            add(2, 5_000, 5, "held", 3);
            // Một bên đã giao phần của mình: chỉ bên còn giữ mới giao thiếu được.
            add(1, 6_000, 5, "committed", 2);
            add(2, 6_000, 5, "held", 3);
            write.insert_many(holds).exec().await.unwrap();
            write.insert_many(lines).exec().await.unwrap();
            write.commit().await.unwrap();
        };
        let done =
            TestDatabase::run_upgrade(crate::module(), &released, seed, async |_, (): &()| ());
        let error = format!("{:?}", done.await.unwrap_err());
        let named = |id: u128, tenant: u128| {
            let tenant = Uuid::from_u128(tenant);
            error.contains(&format!("(`don-{id}` of `orders`, tenant `{tenant}`)"))
        };
        let named = [(5_000, 1), (5_000, 2), (6_000, 1), (6_000, 2)].map(|(id, at)| named(id, at));
        assert_eq!(named, [true, true, false, true], "{error}");
        assert!(!error.contains("don-1000"), "{error}");
    }
}

/// Lùi `m0005`: tổng đã giữ và hạn của từng dòng tính lại từ dữ liệu đang có.
#[tokio::test]
async fn lui_thi_hai_cot_dung_so() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let house = warehouse(&app, "K1", json!({})).await;
        let (pan, lid) = (goods(&app, "CHAO").await, goods(&app, "VUNG").await);
        for variant in [&pan, &lid] {
            post(&app, receipt(&house, variant, 9)).await;
        }
        let until = Timestamp::now() + autoxide_kernel::time::Duration::from_hours(48);
        let lines = [of(&pan, 3), of(&lid, 4)];
        let request = HoldRequest::new(named("orders:1"), root(&app), &lines).until(until);
        let held = orders(&app).hold(&app.default_tenant(), Actor::system(), request).await;
        assert!(matches!(held.unwrap(), Held::Held(_)));
        assert!(tables::down(&app).await);
        let tenant = app.default_tenant();
        let read = tenant.db().read_latest();
        let hold = read.find::<OldHold>().one().await.unwrap().unwrap();
        assert_eq!(hold.quantity, 7);
        let lines = read.find::<OldHoldLine>().all().await.unwrap();
        assert_eq!(lines.len(), 2);
        assert!(hold.expires_at.is_some());
        assert!(lines.iter().all(|line| line.expires_at == hold.expires_at));
        tables::up(&app).await;
        audit(&app).await;
    })
    .await
    .unwrap();
}
