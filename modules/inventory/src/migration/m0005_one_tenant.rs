//! Một lần giữ luôn nằm trọn ở một khách thuê: bỏ tổng số đã giữ (để biết khi một phần nằm ở khách khác) và hạn riêng của từng dòng (luôn bằng hạn của lần
//! giữ). Phiếu chuyển `handed_over` (kho đến đã sang khách khác) thành `received`: hàng đã giao đi thì phiếu đã ghi ở phần không về, và phiếu đã xong.
//!
//! Lần giữ còn mở mà thiếu một phần ở khách khác thì dừng nâng cấp ([`Parted`]): tổng số đã giữ là thứ duy nhất nói nó thiếu, bỏ đi thì đơn giao thiếu mà không
//! ai được báo.
//!
//! **Dừng hết máy chủ bản cũ trước khi nâng qua bản này:** bản cũ còn đọc hai cột đã bỏ.
//!
//! Lùi: hai cột tính lại từ dữ liệu đang có; phiếu nào từng là `handed_over` thì không còn biết, nên để nguyên `received`.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::{Cond, MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::tenancy::TenantId;
use uuid::Uuid;

pub(crate) struct OneTenant;

const HOLD: &str = "inventory_reservation";
const LINE: &str = "inventory_reservation_line";

impl Migration for OneTenant {
    fn name(&self) -> &'static str {
        "m0005_one_tenant"
    }

    fn refuse(&self) -> Option<Box<dyn DataStep>> {
        Some(Box::new(Parted))
    }

    fn up(&self, plan: &mut Plan) {
        // migration-safety: bản này đòi dừng mọi máy chủ cũ trước khi nâng cấp, nên không bản cũ nào còn đọc hai cột.
        plan.alter_table(Alter::table(LINE).drop_column("expires_at"));
        // migration-safety: như trên.
        plan.alter_table(Alter::table(HOLD).drop_column("quantity"));
        plan.sql("UPDATE inventory_transfer SET status = 'received' WHERE status = 'handed_over'");
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table(HOLD).add_column(schema::big_integer("quantity").default(0)));
        plan.sql(
            "UPDATE inventory_reservation SET quantity = \
             (SELECT COALESCE(SUM(inventory_reservation_line.quantity), 0) FROM inventory_reservation_line \
                 WHERE inventory_reservation_line.tenant_id = inventory_reservation.tenant_id \
                 AND inventory_reservation_line.reservation_id = inventory_reservation.id)",
        );
        // Dựng lại bảng thay vì thêm cột: cột về đúng chỗ cũ, trước các cột giá vốn.
        plan.rebuild_table(Rebuild::to(line()));
        plan.sql(
            "UPDATE inventory_reservation_line SET expires_at = \
             (SELECT inventory_reservation.expires_at FROM inventory_reservation \
                 WHERE inventory_reservation.tenant_id = inventory_reservation_line.tenant_id \
                 AND inventory_reservation.id = inventory_reservation_line.reservation_id)",
        );
    }
}

/// Các lần giữ mỗi lần đọc.
const BATCH: u64 = 500;

/// Dừng nâng cấp khi còn lần giữ đang mở mà các dòng ở đây cộng lại ít hơn số đã giữ.
struct Parted;

/// Các cột của lần giữ lúc này.
#[derive(Record, Clone)]
#[record(table = "inventory_reservation", scope = tenant)]
struct Hold {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    owner: String,
    key: String,
    status: String,
    quantity: i64,
}

/// Các cột của dòng giữ lúc này.
#[derive(Record, Clone)]
#[record(table = "inventory_reservation_line", scope = tenant)]
struct Line {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    reservation_id: Uuid,
    quantity: i64,
    status: String,
}

#[autoxide_kernel::async_trait]
impl DataStep for Parted {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // Khoá của một lần giữ là (khách, id): bản 0.9 chép nó, cùng ID, sang khách tách ra. Đọc và cộng theo cả hai, không thì hai nửa ở hai khách cộng lại thành đủ.
        let mut after = (Uuid::nil(), Uuid::nil());
        let mut left = Vec::new();
        loop {
            let find = db.find::<Hold>().filter(Hold::STATUS.eq("held".to_owned()));
            let tenant = TenantKey::new(TenantId::from_uuid(after.0));
            let same = Cond::all().with(Hold::TENANT_ID.eq(tenant)).with(Hold::ID.gt(after.1));
            let find = find.filter(Cond::any().with(Hold::TENANT_ID.gt(tenant)).with(same));
            let find = find.order_asc(Hold::TENANT_ID).order_asc(Hold::ID).limit(BATCH);
            let holds = find.all().await?;
            let Some(last) = holds.last() else { break };
            after = (last.tenant_id.as_uuid(), last.id);
            // Kèm khách: chỉ mục của dòng giữ bắt đầu bằng cột đó.
            let tenants: BTreeSet<Uuid> =
                holds.iter().map(|hold| hold.tenant_id.as_uuid()).collect();
            let tenants = tenants.into_iter().map(|id| TenantKey::new(TenantId::from_uuid(id)));
            let own = Line::RESERVATION_ID.is_in(holds.iter().map(|hold| hold.id));
            let own = db.find::<Line>().filter(Line::TENANT_ID.is_in(tenants)).filter(own);
            // Tổng của các dòng, và còn dòng nào đang giữ không.
            let mut here: BTreeMap<(Uuid, Uuid), (i64, bool)> = BTreeMap::new();
            for line in own.all().await? {
                let sum = here.entry((line.tenant_id.as_uuid(), line.reservation_id)).or_default();
                sum.0 += line.quantity;
                sum.1 |= line.status == "held";
            }
            // Có dòng mà không dòng nào còn giữ: trạng thái của lần giữ chỉ là bản tóm tắt chưa kịp tính lại, ở đây không còn hàng nào để giao thiếu.
            let short = |hold: &Hold| {
                let own = (hold.tenant_id.as_uuid(), hold.id);
                let (sum, held) = here.get(&own).copied().unwrap_or((0, true));
                held && sum < hold.quantity
            };
            left.extend(holds.into_iter().filter(short).map(|hold| {
                let (id, tenant) = (hold.id, hold.tenant_id.as_uuid());
                format!("hold `{id}` (`{}` of `{}`, tenant `{tenant}`)", hold.key, hold.owner)
            }));
        }
        if left.is_empty() {
            return Ok(());
        }
        Err(Error::internal(format!(
            "some holds have a part of their goods in a warehouse of another tenant, and this version would take them for complete: \
             their orders would be sent without those goods. Nothing was changed: go back to the previous version. Where the order is, \
             send it out if it really leaves now, which holds all its goods again or says what is short, or cancel it; where only the goods \
             are, let them go with `POST /api/v1/inventory/holds/{{id}}/release`; a hold of `api` too, then hold what is still needed under a \
             new key. A suspended or read-only tenant must be opened first. Then upgrade again. {}",
            left.join("; ")
        )))
    }
}

/// `inventory_reservation_line` của bản trước.
fn line() -> Table {
    let count = |name: &str| schema::big_integer(name);
    let positive = |name: &str| format!("CHECK (\"{name}\" >= 0)");
    Table::new(LINE)
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::uuid("reservation_id"))
        .column(schema::uuid("stock_id"))
        .column(schema::uuid("warehouse_id"))
        .column(schema::uuid("variant_id"))
        .column(schema::uuid("lot_id"))
        .column(count("quantity").extra(positive("quantity")))
        .column(count("returned").extra(positive("returned")))
        .column(count("sequence").extra(positive("sequence")))
        .column(schema::string_len("status", 16).default("held"))
        .column(schema::timestamp_with_time_zone_null("expires_at"))
        .column(count("costed").default(0).extra(positive("costed")))
        .column(count("cost_minor").default(0).extra(positive("cost_minor")))
        .column(schema::string_len_null("cost_currency", 3))
}
