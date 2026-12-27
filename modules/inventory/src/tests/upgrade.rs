//! Nâng database có dữ liệu của phần 1 (`m0001`–`m0003`) lên bản hiện tại, lùi, rồi nâng lại: hàng cũ chưa có giá vốn, bán tới ngày cuối như trước, phiếu chuyển
//! cũ không mở ra thành "chờ giải quyết".

use std::cell::Cell;

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, Record, TenantKey};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::*;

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

/// Lùi rồi nâng lại `m0004` khi có phiếu đã giao cho khách khác sau khi nhận một phần, phiếu huỷ nửa chừng, và phiếu còn đi đường.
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
