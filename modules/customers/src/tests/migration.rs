//! Mọi migration lùi được, và nâng lại ra đúng schema cũ; dữ liệu của bản trước còn nguyên.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Date, Timestamp};

use super::*;
use crate::loyalty::entity::{PointsOrder, Version};

#[tokio::test]
async fn lui_roi_nang_lai() {
    TestDatabase::run(async |test| {
        let app = builder(test).build().await.unwrap();
        let schema = async || {
            let all = autoxide_testkit::schema_snapshot(app.database()).await.unwrap();
            format!("{all:?}")
        };
        let before = schema().await;
        kit::down_and_up(app.database()).await;
        assert_eq!(schema().await, before);
    })
    .await
    .unwrap();
}

/// Bảng như lúc `m0004`, chỉ những cột cần cho bài test.
#[derive(Record, Clone, Debug)]
#[record(table = "customers_loyalty_version", scope = tenant)]
struct OldVersion {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    program_id: Uuid,
    starts_on: Date,
    ends_on: Date,
    name: String,
    terms: String,
    seller_name: String,
    seller_address: String,
    seller_phone: String,
    area: String,
    currency: String,
    earn_points: i64,
    earn_per_minor: i64,
    point_value_minor: i64,
    min_redeem_points: i64,
    max_redeem_percent: i32,
    tier_basis: String,
    tier_months: i32,
    tier_keep_months: i32,
    created_by_kind: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Record, Clone, Debug)]
#[record(table = "customers_loyalty", scope = tenant)]
struct OldProgram {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    created_at: Timestamp,
}

/// Đơn trong sổ điểm, với mọi cột bắt buộc của bản trước.
#[derive(Record, Clone, Debug)]
#[record(table = "customers_points_order", scope = tenant)]
struct OldOrder {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    customer_id: Uuid,
    era: Uuid,
    line: Uuid,
    unit_id: Uuid,
    currency: String,
    status: String,
    placed: bool,
    earn_points: i64,
    earn_per_minor: i64,
    earn_percent: i32,
    point_value_minor: i64,
    excluded: String,
    spent: i64,
    spent_minor: i64,
    returned: i64,
    returned_minor: i64,
    counted_minor: i64,
    earned: i64,
    created_at: Timestamp,
    updated_at: Timestamp,
}

/// `m0005`: hai khách thuê, mỗi bên hai bộ quy tắc (một ngày trùng nhau) và một đơn; nâng, lùi, nâng lại thì không mất dòng nào.
#[tokio::test]
async fn quy_tac_va_don_con_nguyen() {
    let released = [
        "m0001_create_customer",
        "m0002_address_group_label_note",
        "m0003_loyalty",
        "m0004_unchecked_contacts",
    ];
    let id = |n: u128| Uuid::from_u128(0x1000 + n);
    let days = [Date::new(2026, 8, 20).unwrap(), Date::new(2026, 9, 1).unwrap()];
    let seed = async |database: &Database| {
        let now = Timestamp::parse_rfc3339("2026-08-20T03:00:00Z").unwrap();
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        for shop in [0, 10] {
            let tenant_id = TenantKey::new(TenantId::from_uuid(id(shop)));
            let program_id = id(shop + 1);
            let program = OldProgram { id: program_id, tenant_id, created_at: now };
            write.insert(program).exec().await.unwrap();
            for (n, starts_on) in (2..).zip(days) {
                let version = OldVersion {
                    id: id(shop + n),
                    tenant_id,
                    program_id,
                    starts_on,
                    ends_on: Date::new(2999, 12, 31).unwrap(),
                    name: "Hội bạn Ada".to_owned(),
                    terms: "Mua hàng thì có điểm.".to_owned(),
                    seller_name: "Cửa hàng Ví Dụ".to_owned(),
                    seller_address: "1 Đường Ví Dụ".to_owned(),
                    seller_phone: "+84912000000".to_owned(),
                    area: "Toàn quốc".to_owned(),
                    currency: "VND".to_owned(),
                    earn_points: 1,
                    earn_per_minor: 10_000,
                    point_value_minor: 100,
                    min_redeem_points: 0,
                    max_redeem_percent: 50,
                    tier_basis: "spend".to_owned(),
                    tier_months: 12,
                    tier_keep_months: 12,
                    created_by_kind: "user".to_owned(),
                    created_at: now,
                    updated_at: now,
                };
                write.insert(version).exec().await.unwrap();
            }
            let order = OldOrder {
                id: id(shop + 5),
                tenant_id,
                customer_id: id(shop + 6),
                era: id(shop + 7),
                line: id(shop + 6),
                unit_id: id(shop + 8),
                currency: "VND".to_owned(),
                status: "open".to_owned(),
                placed: true,
                earn_points: 1,
                earn_per_minor: 10_000,
                earn_percent: 100,
                point_value_minor: 100,
                excluded: "[]".to_owned(),
                spent: 30,
                spent_minor: 3_000,
                returned: 0,
                returned_minor: 0,
                counted_minor: 0,
                earned: 0,
                created_at: now,
                updated_at: now,
            };
            write.insert(order).exec().await.unwrap();
        }
        write.commit().await.unwrap();
    };
    let check = async |database: &Database, (): &()| {
        let read = autoxide_testkit::all_tenants(database).read();
        let versions: Vec<Version> =
            read.find::<Version>().order_asc(Version::ID).all().await.unwrap();
        let versions: Vec<_> = versions.iter().map(|one| (one.id, one.starts_on)).collect();
        let expected = [(2, days[0]), (3, days[1]), (12, days[0]), (13, days[1])];
        assert_eq!(versions, expected.map(|(n, day)| (id(n), day)));
        let orders: Vec<PointsOrder> =
            read.find::<PointsOrder>().order_asc(PointsOrder::ID).all().await.unwrap();
        let orders: Vec<_> = orders.iter().map(|one| (one.id, one.spent, one.placed)).collect();
        assert_eq!(orders, [(id(5), 30, true), (id(15), 30, true)]);
    };
    TestDatabase::run_upgrade(crate::module(), &released, seed, check).await.unwrap();
}

/// Chỗ test dùng phần thử nghiệm của core (`docs/DECISIONS.md`).
#[cfg(test)]
mod kit {
    use autoxide_kernel::database::Database;
    use autoxide_kernel::migration::ModuleMigrations;
    use autoxide_kernel::unstable::migration::Migrator;

    pub(super) async fn down_and_up(database: &Database) {
        let own = ModuleMigrations::new("customers", crate::migration::all());
        let migrator = Migrator::new(vec![own]).unwrap();
        let count = u32::try_from(crate::migration::all().len()).unwrap();
        migrator.down(database, "customers", count).await.unwrap();
        migrator.up(database).await.unwrap();
    }
}
