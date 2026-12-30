//! `m0003_one_tenant`: nâng database của bản trước, bản mà một kiện có thể đặt bằng tài khoản hãng của khách khác, lên bản mỗi khách một tài khoản.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Record, TenantKey};
use uuid::Uuid;

use super::*;
use crate::entity::{Parcel, Update};

const RELEASED: [&str; 2] = ["m0001_base", "m0002_known_when"];
const ME: u128 = 1;
const OTHER: u128 = 2;

/// Kiện như bảng của bản trước.
#[derive(Record, Clone, Debug)]
#[record(table = "shipping_parcel", scope = tenant)]
struct OldParcel {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    order_id: Uuid,
    position: i32,
    number: String,
    order_number: String,
    kind: String,
    service_name: String,
    carrier: Option<String>,
    tracking_code: Option<String>,
    tracking_key: Option<String>,
    booking: String,
    booked_in: Option<Uuid>,
    code_given: bool,
    code_lost: bool,
    booking_at: Timestamp,
    status: String,
    status_at: Timestamp,
    attempts: i64,
    settled: bool,
    problem: Option<String>,
    problem_at: Option<Timestamp>,
    weight_grams: i64,
    currency: String,
    goods_minor: i64,
    cash_minor: i64,
    asked_minor: Option<i64>,
    asks: i64,
    code_at: Option<Timestamp>,
    code_homes: Option<String>,
    created_by_kind: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

/// Tin như bảng của bản trước.
#[derive(Record, Clone, Debug)]
#[record(table = "shipping_update", scope = tenant)]
struct OldUpdate {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    homes: String,
    source: String,
    event_key: String,
    parcel_id: Option<Uuid>,
    tracking_key: String,
    status: Option<String>,
    happened_at: Timestamp,
    state: String,
    problem: Option<String>,
    created_by_kind: String,
    created_at: Timestamp,
    done_at: Option<Timestamp>,
}

/// Tài khoản như bảng của bản trước.
#[derive(Record, Clone, Debug)]
#[record(table = "shipping_account", scope = tenant)]
struct OldAccount {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    home: Uuid,
    created_at: Timestamp,
    joined_at: Option<Timestamp>,
}

fn me() -> TenantKey {
    TenantKey::new(TenantId::from_uuid(Uuid::from_u128(ME)))
}

/// Kiện thứ `n` của tôi, đặt bằng tài khoản của khách `home`, mang mã hãng trả `code`.
fn old_parcel(n: u128, home: u128, booking: &str, status: &str, code: Option<&str>) -> OldParcel {
    let now = at("2026-12-20T03:00:00Z");
    OldParcel {
        id: Uuid::from_u128(n),
        tenant_id: me(),
        org_id: Uuid::from_u128(ME),
        order_id: Uuid::from_u128(n + 1_000),
        position: 1,
        number: format!("DH{n}-1"),
        order_number: format!("DH{n}"),
        kind: "carrier".to_owned(),
        service_name: "Qua hãng".to_owned(),
        carrier: Some("fake".to_owned()),
        tracking_code: code.map(str::to_owned),
        tracking_key: code.map(str::to_owned),
        booking: booking.to_owned(),
        booked_in: Some(Uuid::from_u128(home)),
        code_given: code.is_some(),
        code_lost: false,
        booking_at: now,
        status: status.to_owned(),
        status_at: now,
        attempts: 0,
        settled: false,
        problem: None,
        problem_at: None,
        weight_grams: 500,
        currency: "VND".to_owned(),
        goods_minor: 100_000,
        cash_minor: 125_000,
        asked_minor: Some(125_000),
        asks: 1,
        code_at: code.map(|_| now),
        code_homes: None,
        created_by_kind: "user".to_owned(),
        created_at: now,
        updated_at: now,
    }
}

/// Tin thứ `n`, mà chữ ký của nó nói được về tài khoản của các khách `homes`.
fn old_update(n: u128, homes: &[u128], state: &str, problem: Option<&str>) -> OldUpdate {
    let now = at("2026-12-20T03:00:00Z");
    let plain = |home: &u128| Uuid::from_u128(*home).simple().to_string();
    OldUpdate {
        id: Uuid::from_u128(n),
        tenant_id: me(),
        org_id: Uuid::from_u128(ME),
        homes: homes.iter().map(plain).collect::<Vec<_>>().join(" "),
        source: "fake".to_owned(),
        event_key: format!("tin-{n}"),
        parcel_id: None,
        tracking_key: "X9".to_owned(),
        status: Some("in_transit".to_owned()),
        happened_at: now,
        state: state.to_owned(),
        problem: problem.map(str::to_owned),
        created_by_kind: "carrier".to_owned(),
        created_at: now,
        done_at: None,
    }
}

/// Vận đơn đặt bằng tài khoản của khách khác thành vận đơn người tự đặt và không nghe tin nữa, kể cả khi mã của nó trùng một mã của chính mình; vận đơn và tin
/// của chính mình không đổi gì.
#[tokio::test]
async fn van_don_o_tai_khoan_khac() {
    let seed = async |database: &Database| {
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        for (n, home) in [(900, ME), (901, OTHER)] {
            let now = at("2026-12-20T03:00:00Z");
            let (id, home) = (Uuid::from_u128(n), Uuid::from_u128(home));
            let org_id = Uuid::from_u128(ME);
            let row =
                OldAccount { id, tenant_id: me(), org_id, home, created_at: now, joined_at: None };
            write.insert(row).exec().await.unwrap();
        }
        let elsewhere = |mut row: OldParcel| {
            row.problem = Some("shipping.booked_elsewhere".to_owned());
            row.problem_at = Some(row.created_at);
            row
        };
        for row in [
            old_parcel(10, ME, "booked", "in_transit", Some("X1")),
            old_parcel(11, OTHER, "booked", "in_transit", Some("X1")),
            old_parcel(12, OTHER, "to_cancel", "waiting", Some("X2")),
            elsewhere(old_parcel(13, OTHER, "elsewhere", "cancelled", Some("X3"))),
            elsewhere(old_parcel(14, OTHER, "elsewhere", "returned", None)),
            old_parcel(15, ME, "to_book", "waiting", None),
            old_parcel(16, OTHER, "booked", "delivered", Some("X4")),
        ] {
            write.insert(row).exec().await.unwrap();
        }
        for row in [
            old_update(20, &[ME], "waiting", None),
            old_update(21, &[ME, OTHER], "waiting", None),
            old_update(22, &[OTHER], "waiting", None),
            old_update(23, &[OTHER], "refused", Some("shipping.update_handed_over")),
        ] {
            write.insert(row).exec().await.unwrap();
        }
        write.commit().await.unwrap();
    };
    let check = async |database: &Database, (): &()| {
        let read = autoxide_testkit::all_tenants(database).read();
        let rows = read.find::<Parcel>().order_asc(Parcel::ID).all().await.unwrap();
        let taken = Some("shipping.tracking_code_taken");
        let got: Vec<_> = rows
            .iter()
            .map(|row| {
                let hears = (row.code_given, row.code_lost);
                (row.booking.as_str(), hears, row.problem.as_deref())
            })
            .collect();
        assert_eq!(
            got,
            [
                ("booked", (true, false), None),
                // Còn đi mà không nghe tin nữa: người bán phải thấy nó để tự cập nhật.
                ("booked", (false, true), taken),
                ("booked", (false, true), taken),
                ("cancelled", (false, true), Some("shipping.carrier_disagrees")),
                ("refused", (false, false), Some("shipping.not_booked")),
                ("to_book", (false, false), None),
                ("booked", (false, true), None),
            ]
        );
        for row in &rows {
            assert_eq!(row.problem.is_some(), row.problem_at.is_some(), "{}", row.number);
        }
        let rows = read.find::<Update>().order_asc(Update::ID).all().await.unwrap();
        let got: Vec<_> = rows
            .iter()
            .map(|row| (row.state.as_str(), row.problem.as_deref(), row.done_at.is_some()))
            .collect();
        let undecided = Some("shipping.update_undecided");
        assert_eq!(
            got,
            [
                ("waiting", None, false),
                ("waiting", None, false),
                ("refused", undecided, true),
                ("refused", undecided, false),
            ]
        );
    };
    TestDatabase::run_upgrade(crate::module(), &RELEASED, seed, check).await.unwrap();
}

/// Kiện chưa đi, đã nhờ tài khoản của khách khác đặt mà chưa ai biết kết quả: dừng nâng cấp và nói rõ kiện nào, vì đặt lại là thành hai vận đơn.
#[tokio::test]
async fn chua_biet_da_dat_chua_thi_dung() {
    let seed = async |database: &Database| {
        let write = autoxide_testkit::all_tenants(database).begin_write().await.unwrap();
        write.insert(old_parcel(10, OTHER, "to_book", "waiting", None)).exec().await.unwrap();
        write.insert(old_parcel(11, ME, "to_book", "waiting", None)).exec().await.unwrap();
        write.commit().await.unwrap();
    };
    let done =
        TestDatabase::run_upgrade(crate::module(), &RELEASED, seed, async |_, (): &()| ()).await;
    let error = format!("{:?}", done.unwrap_err());
    assert!(error.contains("DH10-1") && !error.contains("DH11-1"), "{error}");
}
