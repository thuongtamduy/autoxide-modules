//! Một lần giữ đang ở đâu, tính từ CÁC DÒNG của nó.
//!
//! **Vì sao dòng nói, không phải lần giữ:** dòng nằm cùng kho với số giữ của lô, nên tách khách thì đi theo kho, mỗi dòng luôn chỉ có một bản. Lần giữ lấy
//! hàng ở hai bên thì bị chép thành hai bản, mỗi bên đổi bản của mình; gộp về chỉ còn một bản, và bản đó không biết chuyện ở kho bên kia. Vì vậy
//! `Reservation::status`, `expires_at` chỉ là tóm tắt; mọi lệnh tính lại từ các dòng sau khi khoá ([`Locked`]).
//!
//! Lần giữ có phần đã trừ và phần còn giữ thì vẫn là đang giữ: trừ hay nhả nốt phần còn lại được. Có phần đã bị nhả thì không trừ được nữa
//! ([`refuse_incomplete`]): đơn sẽ thiếu hàng mà không ai biết. Có phần đang nằm ở khách khác ([`is_elsewhere`]) thì trừ được phần ở đây, và câu trả lời nói rõ là thiếu.

use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::book::Who;
use crate::entity::{Reservation, ReservationLine, hold_status};
use crate::errors::hold_not_found;
use crate::events::{HoldChanged, HoldSnapshot};
use crate::expiry;
use crate::keys::Key;
use crate::service::{InventoryService, next_version};

/// `row` với trạng thái và hạn đúng theo `lines`. Lần giữ không có dòng nào (chỉ hàng số, dịch vụ) thì giữ nguyên.
pub(crate) fn standing(row: Reservation, lines: &[ReservationLine]) -> Reservation {
    let any = |status: &str| lines.iter().any(|line| line.status == status);
    if any(hold_status::HELD) {
        let held = lines.iter().filter(|line| line.status == hold_status::HELD);
        // Các phần giữ tới những hạn khác nhau (mỗi bên gia hạn một kiểu rồi gộp): cả lần giữ sống tới hạn xa nhất, `None` là xa nhất. Không nhả
        // từng phần: đơn chỉ còn nửa hàng thì không giao được.
        let until = held.map(|line| line.expires_at);
        let until = until.max_by_key(|until| (until.is_none(), *until)).flatten();
        return Reservation { status: hold_status::HELD.to_owned(), expires_at: until, ..row };
    }
    let closed = [hold_status::COMMITTED, hold_status::RELEASED, hold_status::EXPIRED];
    match closed.into_iter().find(|status| any(status)) {
        Some(status) => Reservation { status: status.to_owned(), ..row },
        None => row,
    }
}

/// Có phần nào đã bị nhả (hay hết hạn) không.
pub(crate) fn lost_a_part(lines: &[ReservationLine]) -> bool {
    let gone = |line: &ReservationLine| {
        matches!(line.status.as_str(), hold_status::RELEASED | hold_status::EXPIRED)
    };
    lines.iter().any(gone)
}

/// Có phần nằm ở khách khác không: nhánh có kho đó đã tách ra.
pub(crate) fn is_elsewhere(row: &Reservation, lines: &[ReservationLine]) -> bool {
    lines.iter().map(|line| line.quantity).sum::<i64>() < row.quantity
}

/// Tóm tắt ở `row`, và hạn ghi ở từng dòng còn giữ, có đúng theo các dòng không.
pub(crate) fn agrees(row: &Reservation, lines: &[ReservationLine]) -> bool {
    let held = |line: &&ReservationLine| line.status == hold_status::HELD;
    standing(row.clone(), lines) == *row
        && lines.iter().filter(held).all(|line| line.expires_at == row.expires_at)
}

/// Lần giữ đã mất một phần thì không được coi là còn đủ hàng cho đơn.
pub(crate) fn refuse_incomplete(row: &Reservation, lines: &[ReservationLine]) -> Result<(), Error> {
    if !lost_a_part(lines) {
        return Ok(());
    }
    Err(incomplete(row))
}

pub(crate) fn incomplete(row: &Reservation) -> Error {
    Error::conflict(
        "inventory.hold_incomplete",
        "The hold `{key}` no longer has all its goods. Release it, then hold what is still needed under a new key.",
    )
    .with_param("key", &row.key)
}

/// Các dòng của một lần giữ, theo ID.
pub(crate) async fn lines_of<D: Queries + Sync>(
    db: &D,
    id: Uuid,
) -> Result<Vec<ReservationLine>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<ReservationLine>();
    let find = find.filter(ReservationLine::RESERVATION_ID.eq(id));
    find.order_asc(ReservationLine::ID).all().await
}

/// Một lần giữ đã khoá, kèm các dòng.
pub(crate) struct Locked {
    /// Đúng theo các dòng.
    pub row: Reservation,
    /// Như đang ghi trong bảng: event kể từ đây.
    pub stored: Reservation,
    pub lines: Vec<ReservationLine>,
}

impl InventoryService {
    /// Khoá lần giữ `key`. Dòng của nó chỉ đổi khi đang giữ khoá này, nên đọc sau khi khoá là đọc bản mới nhất.
    pub(crate) async fn locked_hold(
        &self,
        transaction: &TenantTx,
        key: &Key,
    ) -> Result<Locked, Error> {
        let find = transaction.find::<Reservation>().filter(key.filter());
        let stored = find.for_update().one().await?.ok_or_else(hold_not_found)?;
        let lines = lines_of(transaction, stored.id).await?;
        Ok(Locked { row: standing(stored.clone(), &lines), stored, lines })
    }

    /// Ghi tóm tắt mới của một lần giữ đang khoá, và báo event. Còn giữ thì mọi dòng còn giữ nhận chung hạn mới, và có lượt nhả đúng hạn đó.
    pub(crate) async fn settle(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: &Reservation,
        after: Reservation,
    ) -> Result<Reservation, Error> {
        let after = Reservation { updated_at: next_version(before.updated_at), ..after };
        let update = transaction
            .update::<Reservation>()
            .set(Reservation::STATUS, after.status.clone())
            .set(Reservation::EXPIRES_AT, after.expires_at)
            .set(Reservation::UPDATED_AT, after.updated_at);
        update.filter(Reservation::ID.eq(after.id)).exec().await?;
        if after.status == hold_status::HELD {
            let update = transaction.update::<ReservationLine>();
            let update = update.set(ReservationLine::EXPIRES_AT, after.expires_at);
            let update = update.filter(ReservationLine::RESERVATION_ID.eq(after.id));
            update.filter(ReservationLine::STATUS.eq(after.status.clone())).exec().await?;
        }
        let change = Change::updated(HoldSnapshot::of(before), HoldSnapshot::of(&after));
        self.hold_event(transaction, tenant, who, &after, change).await?;
        if after.status == hold_status::HELD {
            // Sau cùng: hai lệnh hết hạn trong cùng một phút dùng chung một job, và chờ nhau ở dòng của nó.
            expiry::plan(&self.jobs, transaction, tenant, after.expires_at).await?;
        }
        Ok(after)
    }

    pub(crate) async fn hold_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: &Reservation,
        change: Change<HoldSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("inventory.hold:{}", row.id));
        self.outbox.record(transaction, tenant, who.actor, subject, &HoldChanged(change)).await
    }
}

/// Đã tới hạn lúc này chưa.
pub(crate) fn is_due(row: &Reservation) -> bool {
    row.status == hold_status::HELD && row.expires_at.is_some_and(|at| at <= Timestamp::now())
}
