//! Giữ hàng cho đơn: giữ, đổi hạn, nhả, trừ khi giao, và nhả khi hết hạn. Hàng hoàn: `returns.rs`.
//!
//! Mỗi lệnh khoá dòng `inventory_reservation` trước, rồi các dòng tồn (`book.rs`), nên hai lệnh trên cùng một lần giữ đi lần lượt: nhả và trừ cùng
//! lúc thì một bên thắng, bên kia thấy lần giữ đã đóng. Hai lệnh giữ cùng khoá: chỉ mục duy nhất của khoá bắt lệnh sau chờ lệnh trước.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::api::{HoldRequest, Quantity, Shortage};
use crate::book::{Book, Delta, Missing, Paper, QUANTITY_MAX, Slot, Who, is_expired, today};
use crate::entity::{Reservation, ReservationLine, Warehouse, hold_status, kind};
use crate::errors::{hold_not_found, refuse, warehouse_not_found};
use crate::events::{HoldChanged, HoldSnapshot};
use crate::expiry;
use crate::goods::{self, Needs};
use crate::keys::{Key, reference};
use crate::movements::{check_line_count, check_quantity, reason};
use crate::service::{InventoryService, next_version};
use crate::warehouses::usable_locked;

/// Thứ đã xin giữ, để biết lệnh gọi lại có đúng là lệnh cũ không.
#[derive(Serialize)]
struct Asked {
    org_id: Uuid,
    warehouse_id: Option<Uuid>,
    /// Đã cộng dồn theo biến thể và sắp theo ID.
    lines: Vec<(Uuid, i64)>,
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

fn closed(row: &Reservation) -> Error {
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

/// Nút đang bị khoá mà `parts` định lấy hàng ở kho của nó, nếu có. Khoá các nút kia tới hết transaction.
async fn frozen_unit(
    transaction: &TenantTx,
    tenant: &TenantContext,
    houses: &[Warehouse],
    parts: &[(Slot, i64)],
) -> Result<Option<Uuid>, Error> {
    let used = |house: &&Warehouse| parts.iter().any(|(slot, _)| slot.warehouse_id == house.id);
    let units: BTreeSet<Uuid> = houses.iter().filter(used).map(|house| house.org_id).collect();
    for unit in units {
        match OrgTree::ensure_writable(transaction, tenant.id(), OrgId::from_uuid(unit)).await {
            Ok(()) => {}
            Err(error) if error.code() == "org_frozen" => return Ok(Some(unit)),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Các dòng của một lần giữ, theo ID.
pub(crate) async fn lines_of(
    transaction: &TenantTx,
    id: Uuid,
) -> Result<Vec<ReservationLine>, Error> {
    let find = transaction.find::<ReservationLine>();
    let find = find.filter(ReservationLine::RESERVATION_ID.eq(id));
    find.order_asc(ReservationLine::ID).all().await
}

fn slot_of(line: &ReservationLine) -> Slot {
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
        let asked = Asked {
            org_id: request.org_id.as_uuid(),
            warehouse_id: request.warehouse_id,
            lines: lines.iter().map(|(id, quantity)| (*id, *quantity)).collect(),
        };
        let asked = serde_json::to_string(&asked).map_err(Error::internal)?;
        // Trước mọi kiểm khác: lệnh gọi lại phải ra đúng câu trả lời cũ, dù hạn đã qua hay hàng vừa bị xoá khỏi `catalog`.
        let read = tenant.db().read_latest();
        let find = read.find::<Reservation>();
        let known = find.filter(key.filter()).one().await?;
        if let Some(known) = known {
            return same(known, &asked).map(Ok);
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
                return same(known, asked).map(Ok);
            }
            let short = self.reserve(&transaction, tenant, who, &row, needs, &request).await?;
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
    async fn reserve(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: &Reservation,
        needs: &Needs,
        request: &HoldRequest<'_>,
    ) -> Result<Vec<Shortage>, Error> {
        OrgTree::ensure_exists(transaction, tenant.id(), request.org_id).await?;
        let mut houses = usable_locked(transaction, tenant, row.org_id).await?;
        if let Some(only) = request.warehouse_id {
            houses.retain(|house| house.id == only);
            if houses.is_empty() {
                return Err(warehouse_not_found(only));
            }
        }
        if needs.stocked.is_empty() {
            return Ok(Vec::new());
        }
        let variants: BTreeSet<Uuid> = needs.stocked.keys().copied().collect();
        let missing = Missing::CreateForBackorder;
        let mut book =
            Book::open(transaction, tenant, &self.outbox, who, &houses, &variants, missing).await?;
        let parts = loop {
            let parts = match allocate(&book, &houses, &needs.stocked, request.split) {
                Ok(parts) => parts,
                Err(short) => return Ok(short),
            };
            let Some(frozen) = frozen_unit(transaction, tenant, &houses, &parts).await? else {
                break parts;
            };
            // Nút đó vừa bị khoá trong lúc chờ: như kho đã tắt, chọn lại ở các kho còn lại.
            houses.retain(|house| house.org_id != frozen);
        };
        let paper = paper(kind::HOLD, reason::ORDER, row);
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
                book.apply(slot, lot_id, Delta::reserved(part), &paper, None)?;
                lines.push(line(&book, row, slot, lot_id, part)?);
            }
        }
        transaction.insert_many(lines).exec().await?;
        book.close().await?;
        Ok(Vec::new())
    }

    /// Lần giữ `key`, đã khoá.
    pub(crate) async fn locked_hold(
        &self,
        transaction: &TenantTx,
        key: &Key,
    ) -> Result<Reservation, Error> {
        let find = transaction.find::<Reservation>().filter(key.filter());
        find.for_update().one().await?.ok_or_else(hold_not_found)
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
            let before = self.locked_hold(&transaction, key).await?;
            if before.status != hold_status::HELD {
                return Err(closed(&before));
            }
            let after = Reservation {
                expires_at: until,
                updated_at: next_version(before.updated_at),
                ..before
            };
            let update = transaction
                .update::<Reservation>()
                .set(Reservation::EXPIRES_AT, after.expires_at)
                .set(Reservation::UPDATED_AT, after.updated_at);
            update.filter(Reservation::ID.eq(after.id)).exec().await?;
            let same = HoldSnapshot::of(&after);
            let change = Change::updated(same.clone(), same);
            self.hold_event(&transaction, tenant, who, &after, change).await?;
            expiry::plan(&self.jobs, &transaction, tenant, until).await?;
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
            let row = self.locked_hold(&transaction, key).await?;
            match row.status.as_str() {
                hold_status::HELD => {}
                hold_status::COMMITTED => {
                    return Err(Error::conflict(
                        "inventory.hold_committed",
                        "The goods of the hold `{key}` already left the warehouse; record a return instead.",
                    )
                    .with_param("key", &key.key));
                }
                _ => return Ok(row),
            }
            let row = self.let_go(&transaction, tenant, who, row, hold_status::RELEASED).await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Nhả các lần giữ đã quá hạn của khách, mỗi lần một transaction. Lần vừa được trừ hay gia hạn thì bỏ qua: xét lại sau khi đã khoá.
    pub(crate) async fn release_due(&self, tenant: &TenantContext) -> Result<(), Error> {
        let who = Who::system();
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
            let Some(last) = due.last() else { return Ok(()) };
            after = last.id;
            for row in due {
                let (who, key) = (&who, &Key::of(&row));
                let work = move || async move {
                    let transaction = tenant.db().begin_write().await?;
                    let row = self.locked_hold(&transaction, key).await?;
                    let due = row.expires_at.is_some_and(|at| at <= Timestamp::now());
                    if row.status != hold_status::HELD || !due {
                        return Ok(());
                    }
                    self.let_go(&transaction, tenant, who, row, hold_status::EXPIRED).await?;
                    transaction.commit().await
                };
                tenant.db().write_with_retry(work).await?;
            }
        }
    }

    async fn let_go(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: Reservation,
        status: &str,
    ) -> Result<Reservation, Error> {
        let lines = lines_of(transaction, row.id).await?;
        let stocks = lines.iter().map(|line| line.stock_id);
        let mut book = Book::open_rows(transaction, tenant, &self.outbox, who, stocks).await?;
        let expired = status == hold_status::EXPIRED;
        let why = if expired { reason::HOLD_EXPIRED } else { reason::ORDER };
        let paper = paper(kind::RELEASE, why, &row);
        for line in &lines {
            book.apply(slot_of(line), line.lot_id, Delta::reserved(-line.quantity), &paper, None)?;
        }
        let row = self.settle(transaction, tenant, who, row, status).await?;
        book.close().await?;
        Ok(row)
    }

    /// Đổi trạng thái của một lần giữ đang khoá.
    async fn settle(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        before: Reservation,
        status: &str,
    ) -> Result<Reservation, Error> {
        let after = Reservation {
            status: status.to_owned(),
            updated_at: next_version(before.updated_at),
            ..before.clone()
        };
        let update = transaction
            .update::<Reservation>()
            .set(Reservation::STATUS, after.status.clone())
            .set(Reservation::UPDATED_AT, after.updated_at);
        update.filter(Reservation::ID.eq(after.id)).exec().await?;
        let change = Change::updated(HoldSnapshot::of(&before), HoldSnapshot::of(&after));
        self.hold_event(transaction, tenant, who, &after, change).await?;
        Ok(after)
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
            let row = self.locked_hold(&transaction, key).await?;
            match row.status.as_str() {
                hold_status::HELD => {}
                hold_status::COMMITTED => return Ok(row),
                _ => return Err(closed(&row)),
            }
            let lines = lines_of(&transaction, row.id).await?;
            let stocks = lines.iter().map(|line| line.stock_id);
            let mut book = Book::open_rows(&transaction, tenant, &self.outbox, who, stocks).await?;
            let earlier = promised_before(&transaction, &book, &lines).await?;
            let gone = take_out(&mut book, &row, &lines, &earlier)?;
            transaction
                .delete::<ReservationLine>()
                .filter(ReservationLine::RESERVATION_ID.eq(row.id))
                .exec()
                .await?;
            let mut after = Vec::new();
            for ((slot, lot_id), quantity) in gone {
                after.push(line(&book, &row, slot, lot_id, quantity)?);
            }
            transaction.insert_many(after).exec().await?;
            let row = self.settle(&transaction, tenant, who, row, hold_status::COMMITTED).await?;
            book.close().await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    async fn hold_event(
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

/// Lần giữ `known` có đúng là thứ lệnh gọi lại đang xin không. Đã nhả hay hết hạn thì là lỗi, không phải "đã giữ": bên gọi không được tưởng hàng
/// còn để dành cho mình.
fn same(known: Reservation, asked: &str) -> Result<Reservation, Error> {
    if known.asked == asked {
        return match known.status.as_str() {
            hold_status::HELD | hold_status::COMMITTED => Ok(known),
            _ => Err(closed(&known)),
        };
    }
    Err(Error::conflict(
        "inventory.hold_key_reused",
        "The key `{key}` already holds other goods; use a new key.",
    )
    .with_param("key", &known.key))
}

fn paper(kind: &'static str, reason: &str, row: &Reservation) -> Paper {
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
    let held = transaction.sub(Reservation::ID);
    let held = held.filter(Reservation::STATUS.eq(hold_status::HELD.to_owned()));
    let find = transaction.find::<ReservationLine>();
    let find = find.filter(before).filter(ReservationLine::RESERVATION_ID.in_sub(held));
    let rows = find.select((ReservationLine::LOT_ID, sum(ReservationLine::QUANTITY)));
    Ok(rows.group_by(ReservationLine::LOT_ID).all().await?.into_iter().collect())
}

fn is_promise(book: &Book<'_>, line: &ReservationLine) -> bool {
    book.lot(slot_of(line), line.lot_id).is_some_and(|lot| lot.promise)
}

/// Lấy hàng đã giữ ra: đúng lô đã giữ khi nó còn hạn và còn đủ, không thì đổi sang lô khác. Phần đặt trước chỉ lấy được hàng còn lại sau khi chừa đủ
/// cho các đơn đặt trước tới sớm hơn (`earlier`). Trả thứ thật sự đã đi.
fn take_out(
    book: &mut Book<'_>,
    row: &Reservation,
    lines: &[ReservationLine],
    earlier: &HashMap<Uuid, i64>,
) -> Result<BTreeMap<(Slot, Uuid), i64>, Error> {
    let today = today(Timestamp::now());
    let sale = paper(kind::SALE, reason::ORDER, row);
    let swap = paper(kind::RELEASE, reason::LOT_REPLACED, row);
    let mut gone: BTreeMap<(Slot, Uuid), i64> = BTreeMap::new();
    // (chỗ, số lượng, số phải chừa lại, có phải phần đặt trước không)
    let mut homeless: Vec<(Slot, i64, i64, bool)> = Vec::new();
    for line in lines {
        let slot = slot_of(line);
        let lot = book.lot(slot, line.lot_id);
        let good = lot
            .is_some_and(|lot| !is_expired(lot.expires_on, today) && lot.on_hand >= line.quantity);
        if good {
            let out = Delta { on_hand: -line.quantity, reserved: -line.quantity };
            book.apply(slot, line.lot_id, out, &sale, None)?;
            *gone.entry((slot, line.lot_id)).or_default() += line.quantity;
        } else {
            book.apply(slot, line.lot_id, Delta::reserved(-line.quantity), &swap, None)?;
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
            book.apply(slot, lot_id, Delta::on_hand(-part), &sale, None)?;
            *gone.entry((slot, lot_id)).or_default() += part;
        }
    }
    Ok(gone)
}
