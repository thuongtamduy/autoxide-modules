//! Đối soát hàng đang giữ: tóm tắt của lần giữ với các dòng của nó, và số giữ của lô với các dòng còn giữ. Chạy khi khách vừa nhận dữ liệu của
//! khách khác (`expiry.rs`) và mỗi đầu ngày (`daily.rs`).
//!
//! Tóm tắt lệch là chuyện bình thường sau khi gộp khách (`standing.rs`) và được ghi lại cho đúng. Số giữ của lô lệch với các dòng thì KHÔNG bao giờ được
//! xảy ra: chỉ báo, không tự sửa số tồn, vì không biết bên nào sai.

use std::collections::HashMap;

use autoxide_kernel::db::{AcceptedBy, Cond, Queries, Tenant, TenantLatest, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::book::Who;
use crate::entity::{Lot, Reservation, ReservationLine, Stock, hold_status};
use crate::keys::Key;
use crate::service::{InventoryService, skipped};
use crate::standing::{Locked, agrees};

const PAGE: u64 = 200;

/// Lô có số giữ khác tổng các dòng còn giữ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Adrift {
    pub lot_id: Uuid,
    pub stock_id: Uuid,
    pub reserved: i64,
    pub by_lines: i64,
}

/// Tổng các dòng còn giữ của mỗi lô trong `lots`.
async fn held_by_lot<D: Queries + Sync>(
    db: &D,
    lots: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, i64>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<ReservationLine>().filter(ReservationLine::LOT_ID.is_in(lots));
    let find = find.filter(ReservationLine::STATUS.eq(hold_status::HELD.to_owned()));
    let sums = find.select((ReservationLine::LOT_ID, sum(ReservationLine::QUANTITY)));
    Ok(sums.group_by(ReservationLine::LOT_ID).all().await?.into_iter().collect())
}

impl InventoryService {
    /// Ghi lại tóm tắt của mọi lần giữ mà tóm tắt khác điều các dòng nói. Lần nào lỗi thì ghi log và đi tiếp.
    pub(crate) async fn settle_holds(&self, tenant: &TenantContext) -> Result<(), Error> {
        let who = &Who::system();
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Reservation>().filter(Reservation::ID.gt(after));
            let find = find.filter(in_question(&read));
            let rows = find.order_asc(Reservation::ID).limit(PAGE).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            let find = read.find::<ReservationLine>();
            let find =
                find.filter(ReservationLine::RESERVATION_ID.is_in(rows.iter().map(|row| row.id)));
            let mut lines: HashMap<Uuid, Vec<ReservationLine>> = HashMap::new();
            for line in find.all().await? {
                lines.entry(line.reservation_id).or_default().push(line);
            }
            for row in rows {
                let own = lines.remove(&row.id).unwrap_or_default();
                if agrees(&row, &own) {
                    continue;
                }
                let key = &Key::of(&row);
                let work = move || async move {
                    let transaction = tenant.db().begin_write().await?;
                    let Locked { row, stored, lines } = self.locked_hold(&transaction, key).await?;
                    if agrees(&stored, &lines) {
                        return Ok(());
                    }
                    self.settle(&transaction, tenant, who, &stored, row).await?;
                    transaction.commit().await
                };
                if let Err(error) = tenant.db().write_with_retry(work).await {
                    skipped("settle_holds", row.id, &error);
                }
            }
        }
    }

    /// Đối soát cả hai: tóm tắt thì ghi lại cho đúng, lô lệch ([`holds_adrift`]) thì báo người vận hành.
    pub(crate) async fn check_holds(&self, tenant: &TenantContext) -> Result<(), Error> {
        self.settle_holds(tenant).await?;
        for lot in holds_adrift(tenant).await? {
            metrics::counter!("inventory_holds_adrift_total").increment(1);
            tracing::error!(
                lot_id = %lot.lot_id,
                stock_id = %lot.stock_id,
                reserved = lot.reserved,
                by_lines = lot.by_lines,
                "the goods held in a lot are not those of its holds"
            );
        }
        Ok(())
    }
}

/// Mọi lô có số giữ khác tổng các dòng còn giữ. Rỗng: sổ giữ hàng đúng.
pub(crate) async fn holds_adrift(tenant: &TenantContext) -> Result<Vec<Adrift>, Error> {
    let mut found = Vec::new();
    let mut after = Uuid::nil();
    loop {
        let read = tenant.db().read_latest();
        let held = read.sub(ReservationLine::LOT_ID);
        let held = held.filter(ReservationLine::STATUS.eq(hold_status::HELD.to_owned()));
        let holding = Cond::any().with(Lot::RESERVED.gt(0)).with(Lot::ID.in_sub(held));
        let find = read.find::<Lot>().filter(Lot::ID.gt(after)).filter(holding);
        let lots = find.order_asc(Lot::ID).limit(PAGE).all().await?;
        let Some(last) = lots.last() else { return Ok(found) };
        after = last.id;
        let sums = held_by_lot(&read, lots.iter().map(|lot| lot.id)).await?;
        for lot in lots {
            // Hai câu đọc ở trên không cùng một lúc, nên một lệnh giữ chen giữa cũng làm lệch: xét lại khi không ai ghi được.
            if sums.get(&lot.id).copied().unwrap_or(0) != lot.reserved {
                found.extend(adrift(tenant, &lot).await?);
            }
        }
    }
}

async fn adrift(tenant: &TenantContext, lot: &Lot) -> Result<Option<Adrift>, Error> {
    let transaction = tenant.db().begin_write().await?;
    let find = transaction.find::<Stock>().filter(Stock::ID.eq(lot.stock_id));
    find.for_update().one().await?;
    let find = transaction.find::<Lot>().filter(Lot::ID.eq(lot.id));
    let Some(lot) = find.one().await? else { return Ok(None) };
    let by_lines = held_by_lot(&transaction, [lot.id]).await?;
    let by_lines = by_lines.get(&lot.id).copied().unwrap_or(0);
    let adrift =
        Adrift { lot_id: lot.id, stock_id: lot.stock_id, reserved: lot.reserved, by_lines };
    Ok((by_lines != lot.reserved).then_some(adrift))
}

/// Lần giữ mà tóm tắt CÓ THỂ sai: mọi lần đang giữ (ít), và lần đã đóng có dòng nói khác nó.
fn in_question(read: &TenantLatest<'_>) -> Cond<Reservation> {
    let closed = [hold_status::COMMITTED, hold_status::RELEASED, hold_status::EXPIRED];
    let held = Cond::any().with(Reservation::STATUS.eq(hold_status::HELD.to_owned()));
    closed.into_iter().fold(held, |rows, status| {
        let other = read.sub(ReservationLine::ID);
        let other = other.filter(ReservationLine::STATUS.ne(status.to_owned()));
        let own = Cond::all().with(Reservation::STATUS.eq(status.to_owned()));
        // `EXISTS`, không `IN`: `IN` nằm trong `OR` thì PostgreSQL chỉ nhanh khi cả câu con vừa bộ nhớ; quá cỡ đó nó quét lại câu con cho TỪNG lần giữ.
        rows.with(own.with(Reservation::ID.exists_in(other, ReservationLine::RESERVATION_ID)))
    })
}
