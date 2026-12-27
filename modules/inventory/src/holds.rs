//! Giữ hàng cho đơn: giữ, đổi hạn, nhả, trừ khi giao, và nhả khi hết hạn. Hàng hoàn: `returns.rs`.
//!
//! Mỗi lệnh khoá dòng `inventory_reservation` trước, rồi các dòng tồn (`book.rs`), nên hai lệnh trên cùng một lần giữ đi lần lượt: nhả và trừ cùng
//! lúc thì một bên thắng, bên kia thấy lần giữ đã đóng. Đang giữ hay đã đóng do các DÒNG nói (`standing.rs`). Hai lệnh giữ cùng khoá: chỉ mục duy nhất của khoá bắt lệnh sau chờ lệnh trước.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::{AcceptedBy, Cond, Queries, Tenant, TenantKey, TenantTx, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use serde::Serialize;
use uuid::Uuid;

use crate::api::{HoldRequest, Quantity, Shortage};
use crate::book::{Book, Cost, Delta, Missing, Paper, QUANTITY_MAX, Slot, Who, is_expired, today};
use crate::entity::{Reservation, ReservationLine, Warehouse, hold_status, kind};
use crate::errors::{hold_key_in_use, hold_not_found, refuse, warehouse_not_found};
use crate::events::HoldSnapshot;
use crate::expiry;
use crate::goods;
use crate::keys::{Key, freed, reference};
use crate::movements::{check_line_count, check_quantity, reason};
use crate::serials::{go_with_hold, picked, unpick};
use crate::service::{InventoryService, skipped};
use crate::standing::{
    Locked, incomplete, is_due, is_elsewhere, lines_of, lost_a_part, refuse_incomplete, standing,
};
use crate::warehouses::usable_locked;
use crate::worth::Worth;

/// Thứ đã xin giữ, để biết lệnh gọi lại có đúng là lệnh cũ không.
#[derive(Serialize)]
struct Asked {
    org_id: Uuid,
    warehouse_id: Option<Uuid>,
    /// Đã cộng dồn theo biến thể và sắp theo ID.
    lines: Vec<(Uuid, i64)>,
}

/// Thứ đã xin giữ, ghi thành chữ để so.
pub(crate) fn asked(
    org_id: Uuid,
    warehouse_id: Option<Uuid>,
    lines: &BTreeMap<Uuid, i64>,
) -> Result<String, Error> {
    let lines = lines.iter().map(|(id, quantity)| (*id, *quantity)).collect();
    serde_json::to_string(&Asked { org_id, warehouse_id, lines }).map_err(Error::internal)
}

/// Cộng dồn các dòng theo biến thể.
pub(crate) fn add_up(lines: &[Quantity]) -> Result<BTreeMap<Uuid, i64>, Error> {
    let mut problems = Vec::new();
    check_line_count(lines.len(), &mut problems);
    let mut total: BTreeMap<Uuid, i64> = BTreeMap::new();
    for (at, line) in lines.iter().enumerate() {
        check_quantity(format!("lines.{at}.quantity"), line.quantity, &mut problems);
        let sum = total.entry(line.variant_id).or_default();
        *sum = sum.saturating_add(line.quantity);
    }
    if problems.is_empty() && total.values().any(|sum| *sum > QUANTITY_MAX) {
        check_quantity("lines".to_owned(), 0, &mut problems);
    }
    refuse(problems)?;
    Ok(total)
}

pub(crate) fn closed(row: &Reservation) -> Error {
    Error::conflict("inventory.hold_closed", "The hold `{key}` is over: it is `{status}`.")
        .with_param("key", &row.key)
        .with_param("status", &row.status)
}

fn check_until(until: Option<Timestamp>) -> Result<(), Error> {
    if until.is_some_and(|until| until <= Timestamp::now()) {
        let problem = FieldError::new("until", "range", "must be in the future");
        return Err(Error::validation(vec![problem]));
    }
    Ok(())
}

/// Kho nào giao bao nhiêu: một kho đủ cả đơn thì lấy ở đó; không thì (nếu `split`) chia theo thứ tự ưu tiên; phần chưa có hàng thì đặt trước ở kho
/// đầu tiên cho phép.
fn allocate(
    book: &Book<'_>,
    houses: &[Warehouse],
    needs: &BTreeMap<Uuid, i64>,
    split: bool,
) -> Result<Vec<(Slot, i64)>, Vec<Shortage>> {
    let slot = |variant_id: Uuid, house: &Warehouse| Slot { variant_id, warehouse_id: house.id };
    let all_in = |house: &Warehouse, enough: &dyn Fn(Slot, i64) -> bool| {
        needs.iter().all(|(variant, wanted)| enough(slot(*variant, house), *wanted))
    };
    let in_stock = |slot: Slot, wanted: i64| book.available(slot) >= wanted;
    let promised = |slot: Slot, wanted: i64| in_stock(slot, wanted) || book.takes_backorders(slot);
    let one = houses.iter().find(|house| all_in(house, &in_stock));
    let one = one.or_else(|| houses.iter().find(|house| !split && all_in(house, &promised)));
    if let Some(house) = one {
        return Ok(needs
            .iter()
            .map(|(variant, wanted)| (slot(*variant, house), *wanted))
            .collect());
    }
    let (mut parts, mut short) = (Vec::new(), Vec::new());
    for (variant, wanted) in needs {
        let slots: Vec<Slot> = houses.iter().map(|house| slot(*variant, house)).collect();
        let free = |slot: &Slot| book.available(*slot).max(0);
        let missing = |available| Shortage { variant_id: *variant, requested: *wanted, available };
        if !split {
            // Không kho nào đủ cả đơn: nói biến thể nào thiếu ở mọi kho; nếu từng thứ đều đủ ở đâu đó thì nêu hết ở dưới.
            let best = slots.iter().map(free).max().unwrap_or(0);
            if best < *wanted {
                short.push(missing(best));
            }
            continue;
        }
        let mut left = *wanted;
        let mut taken: Vec<(Slot, i64)> = Vec::new();
        for slot in &slots {
            let part = free(slot).min(left);
            if part > 0 {
                taken.push((*slot, part));
                left -= part;
            }
        }
        if left > 0 {
            let Some(later) = slots.iter().find(|slot| book.takes_backorders(**slot)) else {
                short.push(missing(*wanted - left));
                continue;
            };
            match taken.iter_mut().find(|(slot, _)| slot == later) {
                Some((_, part)) => *part += left,
                None => taken.push((*later, left)),
            }
        }
        parts.extend(taken);
    }
    if !short.is_empty() {
        return Err(short);
    }
    if !split {
        let best = |variant: &Uuid| {
            houses.iter().map(|house| book.available(slot(*variant, house)).max(0)).max()
        };
        let all = needs.iter();
        let all = all.map(|(variant, wanted)| Shortage {
            variant_id: *variant,
            requested: *wanted,
            available: best(variant).unwrap_or(0),
        });
        return Err(all.collect());
    }
    Ok(parts)
}

/// Các kho mà nơi bán ở nút `org` giữ hàng được, đã khoá; `only`: chỉ kho này.
pub(crate) async fn holding_houses(
    transaction: &TenantTx,
    tenant: &TenantContext,
    org: Uuid,
    only: Option<Uuid>,
) -> Result<Vec<Warehouse>, Error> {
    OrgTree::ensure_exists(transaction, tenant.id(), OrgId::from_uuid(org)).await?;
    let mut houses = usable_locked(transaction, tenant, org).await?;
    if let Some(only) = only {
        houses.retain(|house| house.id == only);
        if houses.is_empty() {
            return Err(warehouse_not_found(only));
        }
    }
    Ok(houses)
}

/// Giữ `needs` cho `row` trong `book` (đã khoá mọi kho `houses`): các dòng của lần giữ, hay thứ còn thiếu (khi đó `book` chưa đổi gì).
pub(crate) fn set_aside(
    book: &mut Book<'_>,
    row: &Reservation,
    houses: &[Warehouse],
    needs: &BTreeMap<Uuid, i64>,
    split: bool,
) -> Result<Result<Vec<ReservationLine>, Vec<Shortage>>, Error> {
    let parts = match allocate(book, houses, needs, split) {
        Ok(parts) => parts,
        Err(short) => return Ok(Err(short)),
    };
    let paper = hold_paper(kind::HOLD, reason::ORDER, row);
    let mut lines = Vec::new();
    for (slot, quantity) in parts {
        // Hàng trong lô có thể đã hứa cho đơn đặt trước tới trước: chỉ lấy lô trong phần bán được, còn lại là đặt trước, chưa biết sẽ lấy lô nào.
        let (mut picked, _) = book.pick(slot, quantity.min(book.available(slot).max(0)));
        let taken: i64 = picked.iter().map(|(_, part)| part).sum();
        if taken < quantity {
            picked.push((book.promise(slot)?, quantity - taken));
        }
        let mut by_lot: BTreeMap<Uuid, i64> = BTreeMap::new();
        for (lot_id, part) in picked {
            *by_lot.entry(lot_id).or_default() += part;
        }
        for (lot_id, part) in by_lot {
            book.apply(slot, lot_id, Delta::reserved(part), &paper, Cost::Unknown)?;
            lines.push(line(book, row, slot, lot_id, part)?);
        }
    }
    Ok(Ok(lines))
}

/// Các dòng còn giữ của lần giữ `id`.
fn held_lines_of(id: Uuid) -> Cond<ReservationLine> {
    let own = Cond::all().with(ReservationLine::RESERVATION_ID.eq(id));
    own.with(ReservationLine::STATUS.eq(hold_status::HELD.to_owned()))
}

pub(crate) fn slot_of(line: &ReservationLine) -> Slot {
    Slot { variant_id: line.variant_id, warehouse_id: line.warehouse_id }
}

impl InventoryService {
    pub(crate) async fn hold_goods(
        &self,
        tenant: &TenantContext,
        who: &Who,
        key: &Key,
        request: HoldRequest<'_>,
    ) -> Result<Result<Reservation, Vec<Shortage>>, Error> {
        let lines = add_up(request.lines)?;
        let asked = asked(request.org_id.as_uuid(), request.warehouse_id, &lines)?;
        // Trước mọi kiểm khác: lệnh gọi lại phải ra đúng câu trả lời cũ, dù hạn đã qua hay hàng vừa bị xoá khỏi `catalog`.
        let read = tenant.db().read_latest();
        let find = read.find::<Reservation>();
        let known = find.filter(key.filter()).one().await?;
        if let Some(known) = known {
            return same(&read, known, &asked).await.map(Ok);
        }
        check_until(request.until)?;
        let needs = goods::needs(self.catalog.as_ref(), tenant, &lines).await?;
        let (needs, asked) = (&needs, &asked);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let now = Timestamp::now();
            let row = Reservation {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: request.org_id.as_uuid(),
                key: key.key.clone(),
                owner: key.owner.clone(),
                space: key.space,
                status: hold_status::HELD.to_owned(),
                quantity: needs.stocked.values().sum(),
                asked: asked.clone(),
                expires_at: request.until,
                created_by: who.user_id,
                created_by_kind: who.kind.clone(),
                created_at: now,
                updated_at: now,
            };
            let target = [
                Reservation::TENANT_ID.key(),
                Reservation::KEY.key(),
                Reservation::OWNER.key(),
                Reservation::SPACE.key(),
            ];
            let insert = transaction.insert(row.clone()).on_conflict_do_nothing(target);
            if insert.exec().await? == 0 {
                // Lệnh cùng khoá vừa xong trước.
                let find = transaction.find::<Reservation>();
                let known = find.filter(key.filter()).one().await?;
                let known = known.ok_or_else(|| Error::internal("a hold vanished"))?;
                return same(&transaction, known, asked).await.map(Ok);
            }
            let place = (request.warehouse_id, request.split);
            let more = &needs.stocked;
            let short = self.reserve(&transaction, tenant, who, &row, more, place).await?;
            if !short.is_empty() {
                transaction.rollback().await?;
                return Ok(Err(short));
            }
            let change = Change::created(HoldSnapshot::of(&row));
            self.hold_event(&transaction, tenant, who, &row, change).await?;
            // Sau cùng: hai lệnh giữ hết hạn trong cùng một phút dùng chung một job, và chờ nhau ở dòng của nó.
            expiry::plan(&self.jobs, &transaction, tenant, row.expires_at).await?;
            transaction.commit().await?;
            Ok(Ok(row))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Giữ `needs` cho `row`. Trả thứ còn thiếu; không rỗng thì bên gọi phải bỏ transaction.
    pub(crate) async fn reserve(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: &Reservation,
        needs: &BTreeMap<Uuid, i64>,
        (warehouse_id, split): (Option<Uuid>, bool),
    ) -> Result<Vec<Shortage>, Error> {
        let houses = holding_houses(transaction, tenant, row.org_id, warehouse_id).await?;
        if needs.is_empty() {
            return Ok(Vec::new());
        }
        let variants: BTreeSet<Uuid> = needs.keys().copied().collect();
        let missing = Missing::CreateForBackorder;
        let mut book =
            Book::open(transaction, tenant, &self.outbox, who, &houses, &variants, missing).await?;
        let lines = match set_aside(&mut book, row, &houses, needs, split)? {
            Ok(lines) => lines,
            Err(short) => return Ok(short),
        };
        transaction.insert_many(lines).exec().await?;
        book.close().await?;
        Ok(Vec::new())
    }

    pub(crate) async fn keep_hold(
        &self,
        tenant: &TenantContext,
        who: &Who,
        key: &Key,
        until: Option<Timestamp>,
    ) -> Result<Reservation, Error> {
        check_until(until)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let Locked { row, stored, lines } = self.locked_hold(&transaction, key).await?;
            if row.status != hold_status::HELD {
                return Err(closed(&row));
            }
            refuse_incomplete(&row, &lines)?;
            let after = Reservation { expires_at: until, ..row };
            let after = self.settle(&transaction, tenant, who, &stored, after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Nhả lần giữ `key`. Đã nhả hay hết hạn rồi: không làm gì.
    pub(crate) async fn release_hold(
        &self,
        tenant: &TenantContext,
        who: &Who,
        key: &Key,
    ) -> Result<Reservation, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let hold = self.locked_hold(&transaction, key).await?;
            match hold.row.status.as_str() {
                hold_status::HELD => {}
                // Phần đã giao thì đã đi, phần kia nhả rồi: không còn gì để nhả, gọi lại cũng ra như lần đầu.
                hold_status::COMMITTED if lost_a_part(&hold.lines) => return Ok(hold.row),
                hold_status::COMMITTED => {
                    return Err(Error::conflict(
                        "inventory.hold_committed",
                        "The goods of the hold `{key}` already left the warehouse; record a return instead.",
                    )
                    .with_param("key", &key.key));
                }
                _ => return Ok(hold.row),
            }
            let row = self.let_go(&transaction, tenant, who, hold, hold_status::RELEASED).await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Trả khoá của một lần giữ không còn giữ gì: đổi thành khoá không ai đặt được ([`freed`]). Sổ kho vẫn ghi khoá cũ ở số
    /// chứng từ. Cho lúc hai khách tách từ một có hai lần giữ trùng khoá, nên không gộp được. Lệnh riêng, không làm kèm lúc nhả: đơn của lần giữ này sẽ không
    /// tìm ra nó bằng khoá nữa.
    pub(crate) async fn free_hold_key(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<Reservation, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Reservation>().filter(Reservation::ID.eq(id));
            let stored = find.for_update().one().await?.ok_or_else(hold_not_found)?;
            let row = standing(stored.clone(), &lines_of(&transaction, id).await?);
            let key = freed(id);
            if row.key == key {
                return Ok(row);
            }
            // Xét lại khi đã khoá: nút bán có thể vừa về theo một lượt gộp.
            let here = scope::standing(&transaction, tenant, [row.org_id]).await?;
            if row.status == hold_status::HELD || !here.is_empty() {
                return Err(hold_key_in_use(&row.key));
            }
            let update = transaction.update::<Reservation>().set(Reservation::KEY, key.clone());
            update.filter(Reservation::ID.eq(id)).exec().await?;
            let row = Reservation { key, ..row };
            let row = self.settle(&transaction, tenant, who, &stored, row).await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Nhả các lần giữ đã quá hạn của khách, mỗi lần một transaction. Lần vừa được trừ hay gia hạn thì bỏ qua: xét lại sau khi đã khoá. Lần nào lỗi thì
    /// ghi log rồi đi tiếp: một lần giữ hỏng không được giữ chân hàng của mọi lần khác. Trả số lần lỗi.
    pub(crate) async fn release_due(&self, tenant: &TenantContext) -> Result<usize, Error> {
        let who = &Who::system();
        let mut failed = 0;
        let mut after = Uuid::nil();
        loop {
            let now = Timestamp::now();
            let read = tenant.db().read_latest();
            let find = read.find::<Reservation>();
            let find = find
                .filter(Reservation::STATUS.eq(hold_status::HELD.to_owned()))
                .filter(Reservation::EXPIRES_AT.lte(Some(now)))
                .filter(Reservation::ID.gt(after));
            let due = find.order_asc(Reservation::ID).limit(100).all().await?;
            let Some(last) = due.last() else { return Ok(failed) };
            after = last.id;
            for row in due {
                let key = &Key::of(&row);
                let work = move || async move {
                    let transaction = tenant.db().begin_write().await?;
                    let hold = self.locked_hold(&transaction, key).await?;
                    if is_due(&hold.row) {
                        self.let_go(&transaction, tenant, who, hold, hold_status::EXPIRED).await?;
                    } else if hold.row != hold.stored {
                        // Tóm tắt nói quá hạn, các dòng nói chưa hay đã đóng: ghi lại cho đúng.
                        self.settle(&transaction, tenant, who, &hold.stored, hold.row).await?;
                    } else {
                        return Ok(());
                    }
                    transaction.commit().await
                };
                if let Err(error) = tenant.db().write_with_retry(work).await {
                    skipped("release_due", row.id, &error);
                    failed += 1;
                }
            }
        }
    }

    /// Nhả mọi phần còn giữ. Phần đã trừ thì đã đi: lần giữ có phần đó đóng lại là `committed`.
    async fn let_go(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        hold: Locked,
        status: &str,
    ) -> Result<Reservation, Error> {
        let Locked { row, stored, mut lines } = hold;
        let held = || |line: &&mut ReservationLine| line.status == hold_status::HELD;
        let stocks: Vec<Uuid> = lines.iter_mut().filter(held()).map(|line| line.stock_id).collect();
        let mut book = Book::open_rows(transaction, tenant, &self.outbox, who, stocks).await?;
        let expired = status == hold_status::EXPIRED;
        let why = if expired { reason::HOLD_EXPIRED } else { reason::ORDER };
        let paper = hold_paper(kind::RELEASE, why, &row);
        for line in lines.iter_mut().filter(held()) {
            line.status = status.to_owned();
            // Lô còn giữ ít hơn phần này là chuyện chỉ có ở dữ liệu đã hỏng. Nhả đúng số còn lại: báo lỗi mãi thì lần giữ này không bao giờ đóng được.
            let kept = book.lot(slot_of(line), line.lot_id).map_or(0, |lot| lot.reserved);
            if kept < line.quantity {
                metrics::counter!("inventory_holds_adrift_total").increment(1);
                tracing::error!(
                    hold_id = %row.id,
                    lot_id = %line.lot_id,
                    held = line.quantity,
                    reserved = kept,
                    "a hold was let go that its lot no longer held in full"
                );
            }
            let part = kept.min(line.quantity);
            if part > 0 {
                let less = Delta::reserved(-part);
                book.apply(slot_of(line), line.lot_id, less, &paper, Cost::Unknown)?;
            }
        }
        let own = picked(transaction, row.id).await?;
        unpick(transaction, own.iter().map(|serial| serial.id)).await?;
        let update = transaction.update::<ReservationLine>();
        let update = update.set(ReservationLine::STATUS, status.to_owned());
        update.filter(held_lines_of(row.id)).exec().await?;
        let after = standing(Reservation { status: status.to_owned(), ..row }, &lines);
        let row = self.settle(transaction, tenant, who, &stored, after).await?;
        book.close().await?;
        Ok(row)
    }

    /// Trừ kho khi giao. Đã trừ rồi: không làm gì.
    pub(crate) async fn commit_hold(
        &self,
        tenant: &TenantContext,
        who: &Who,
        key: &Key,
    ) -> Result<Reservation, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let Locked { row, stored, mut lines } = self.locked_hold(&transaction, key).await?;
            match row.status.as_str() {
                hold_status::HELD => refuse_incomplete(&row, &lines)?,
                hold_status::COMMITTED => return refuse_incomplete(&row, &lines).map(|()| row),
                _ => return Err(closed(&row)),
            }
            // Phần đã trừ từ trước (ở khách đã tách ra rồi gộp về) thì để yên.
            lines.retain(|line| line.status == hold_status::HELD);
            let stocks = lines.iter().map(|line| line.stock_id);
            let mut book = Book::open_rows(&transaction, tenant, &self.outbox, who, stocks).await?;
            self.send_out(&transaction, &mut book, &row, &lines).await?;
            let after = Reservation { status: hold_status::COMMITTED.to_owned(), ..row };
            let row = self.settle(&transaction, tenant, who, &stored, after).await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Lấy `lines` (đang giữ) ra khỏi kho và ghi chúng thành phần đã đi, kèm giá vốn và các chiếc đã chọn. Dòng cũ của chúng bị thay.
    pub(crate) async fn send_out(
        &self,
        transaction: &TenantTx,
        book: &mut Book<'_>,
        row: &Reservation,
        lines: &[ReservationLine],
    ) -> Result<(), Error> {
        let earlier = promised_before(transaction, book, lines).await?;
        let gone = take_out(book, row, lines, &earlier)?;
        let by_lot = gone.iter().map(|((_, lot_id), (quantity, _))| (*lot_id, *quantity));
        go_with_hold(transaction, book, row.id, &by_lot.collect()).await?;
        let ids = ReservationLine::ID.is_in(lines.iter().map(|line| line.id));
        transaction.delete::<ReservationLine>().filter(ids).exec().await?;
        let mut after = Vec::new();
        for ((slot, lot_id), (quantity, worth)) in gone {
            let line = line(book, row, slot, lot_id, quantity)?;
            after.push(ReservationLine {
                status: hold_status::COMMITTED.to_owned(),
                costed: worth.costed(),
                cost_minor: worth.minor(),
                cost_currency: worth.code(),
                ..line
            });
        }
        transaction.insert_many(after).exec().await.map(drop)
    }
}

/// Lần giữ `known` có đúng là thứ lệnh gọi lại đang xin không. Đã nhả hay hết hạn thì là lỗi, không phải "đã giữ": bên gọi không được tưởng hàng
/// còn để dành cho mình.
async fn same<D: Queries + Sync>(
    db: &D,
    known: Reservation,
    asked: &str,
) -> Result<Reservation, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    if known.asked == asked {
        let lines = lines_of(db, known.id).await?;
        let known = standing(known, &lines);
        return match known.status.as_str() {
            hold_status::HELD | hold_status::COMMITTED => {
                // Lệnh gọi lại phải biết mình KHÔNG còn giữ đủ, kể cả khi phần kia đang ở khách đã tách ra.
                if lost_a_part(&lines) || is_elsewhere(&known, &lines) {
                    return Err(incomplete(&known));
                }
                Ok(known)
            }
            _ => Err(closed(&known)),
        };
    }
    Err(Error::conflict(
        "inventory.hold_key_reused",
        "The key `{key}` already holds other goods; use a new key.",
    )
    .with_param("key", &known.key))
}

pub(crate) fn hold_paper(kind: &'static str, reason: &str, row: &Reservation) -> Paper {
    Paper { kind, reason: reason.to_owned(), reference: Some(reference(row)), source_id: row.id }
}

fn line(
    book: &Book<'_>,
    row: &Reservation,
    slot: Slot,
    lot_id: Uuid,
    quantity: i64,
) -> Result<ReservationLine, Error> {
    let stock = book.stock(slot).ok_or_else(|| Error::internal("a held stock row vanished"))?;
    Ok(ReservationLine {
        id: Uuid::now_v7(),
        tenant_id: row.tenant_id,
        org_id: stock.org_id,
        reservation_id: row.id,
        stock_id: stock.id,
        warehouse_id: slot.warehouse_id,
        variant_id: slot.variant_id,
        lot_id,
        quantity,
        returned: 0,
        sequence: stock.sequence,
        status: row.status.clone(),
        expires_at: row.expires_at,
        costed: 0,
        cost_minor: 0,
        cost_currency: None,
    })
}

/// Số đã đặt trước ở cùng chỗ TRƯỚC lần giữ này mà còn chờ, theo ID chỗ đặt trước. Thứ tự là số thứ tự sổ lúc giữ, cấp khi đang
/// giữ khoá dòng tồn, nên không phụ thuộc đồng hồ của máy chủ nào.
async fn promised_before(
    transaction: &TenantTx,
    book: &Book<'_>,
    lines: &[ReservationLine],
) -> Result<HashMap<Uuid, i64>, Error> {
    let own: Vec<_> = lines.iter().filter(|line| is_promise(book, line)).collect();
    if own.is_empty() {
        return Ok(HashMap::new());
    }
    let before = own.into_iter().fold(Cond::any(), |before, line| {
        let here = Cond::all().with(ReservationLine::LOT_ID.eq(line.lot_id));
        before.with(here.with(ReservationLine::SEQUENCE.lt(line.sequence)))
    });
    let find = transaction.find::<ReservationLine>().filter(before);
    let find = find.filter(ReservationLine::STATUS.eq(hold_status::HELD.to_owned()));
    let rows = find.select((ReservationLine::LOT_ID, sum(ReservationLine::QUANTITY)));
    Ok(rows.group_by(ReservationLine::LOT_ID).all().await?.into_iter().collect())
}

pub(crate) fn is_promise(book: &Book<'_>, line: &ReservationLine) -> bool {
    book.lot(slot_of(line), line.lot_id).is_some_and(|lot| lot.promise)
}

/// Thứ đã rời kho: bao nhiêu cái của lô nào, đáng bao nhiêu.
type Gone = BTreeMap<(Slot, Uuid), (i64, Worth)>;

/// Lấy hàng đã giữ ra: đúng lô đã giữ khi nó còn hạn và còn đủ, không thì đổi sang lô khác. Phần đặt trước chỉ lấy được hàng còn lại sau khi chừa đủ
/// cho các đơn đặt trước tới sớm hơn (`earlier`). Trả thứ thật sự đã đi, kèm giá vốn.
fn take_out(
    book: &mut Book<'_>,
    row: &Reservation,
    lines: &[ReservationLine],
    earlier: &HashMap<Uuid, i64>,
) -> Result<Gone, Error> {
    let today = today(Timestamp::now());
    let sale = hold_paper(kind::SALE, reason::ORDER, row);
    let swap = hold_paper(kind::RELEASE, reason::LOT_REPLACED, row);
    let mut gone = Gone::new();
    let mut add = |slot: Slot, lot_id: Uuid, quantity: i64, worth: Worth| {
        let own = gone.entry((slot, lot_id)).or_insert((0, Worth::UNKNOWN));
        // Hai phần của cùng một lô luôn cùng thứ tiền.
        let both = own.1.plus(worth)?;
        *own = (own.0 + quantity, both.ok_or_else(|| Error::internal("a lot in two currencies"))?);
        Ok::<_, Error>(())
    };
    // (chỗ, số lượng, số phải chừa lại, có phải phần đặt trước không)
    let mut homeless: Vec<(Slot, i64, i64, bool)> = Vec::new();
    for line in lines {
        let slot = slot_of(line);
        let lot = book.lot(slot, line.lot_id);
        let good = lot
            .is_some_and(|lot| !is_expired(lot.expires_on, today) && lot.on_hand >= line.quantity);
        if good {
            let out = Delta { on_hand: -line.quantity, reserved: -line.quantity };
            let worth = book.apply(slot, line.lot_id, out, &sale, Cost::Unknown)?;
            add(slot, line.lot_id, line.quantity, worth)?;
        } else {
            let less = Delta::reserved(-line.quantity);
            book.apply(slot, line.lot_id, less, &swap, Cost::Unknown)?;
            let kept = earlier.get(&line.lot_id).copied().unwrap_or(0);
            homeless.push((slot, line.quantity, kept, is_promise(book, line)));
        }
    }
    // Phần đã giữ thật (phải đổi lô) lấy trước phần đặt trước.
    homeless.sort_by_key(|(.., promise)| *promise);
    for (slot, quantity, kept, promise) in homeless {
        // Đơn đã giữ thật mà lô hết hạn hay bị mất đứng trước mọi đơn đặt trước.
        let kept = if promise { kept + book.owed(slot) } else { kept };
        let (_, left) = book.pick(slot, quantity.saturating_add(kept));
        let left = left.min(quantity);
        let (parts, _) = book.pick(slot, quantity);
        if left > 0 {
            return Err(Error::conflict(
                "inventory.goods_not_here",
                "The goods of the variant `{variant_id}` held for this order are not in the warehouse: {left} missing.",
            )
            .with_param("variant_id", slot.variant_id)
            .with_param("left", left));
        }
        for (lot_id, part) in parts {
            let worth = book.apply(slot, lot_id, Delta::on_hand(-part), &sale, Cost::Unknown)?;
            add(slot, lot_id, part, worth)?;
        }
    }
    Ok(gone)
}
