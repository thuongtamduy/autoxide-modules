//! Giữ hàng cho đơn: giữ, đổi hạn, nhả, trừ khi giao, nhận lại hàng hoàn, và nhả khi hết hạn.
//!
//! Mỗi lệnh khoá dòng `inventory_reservation` trước, rồi các dòng tồn (`book.rs`), nên hai lệnh trên cùng một lần giữ đi lần lượt: nhả và trừ cùng
//! lúc thì một bên thắng, bên kia thấy lần giữ đã đóng. Hai lệnh giữ cùng khoá: chỉ mục duy nhất của khoá bắt lệnh sau chờ lệnh trước.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, sum};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::api::{HoldRequest, Quantity, ReturnRequest, Shortage};
use crate::book::{
    Book, Delta, LotFacts, Missing, Paper, QUANTITY_MAX, Slot, Who, is_expired, today,
};
use crate::entity::{Lot, Movement, Reservation, ReservationLine, Warehouse, hold_status, kind};
use crate::errors::{hold_not_found, refuse, warehouse_not_found};
use crate::events::{HoldChanged, HoldSnapshot};
use crate::expiry;
use crate::goods::{self, Needs};
use crate::movements::{MovementInput, check_line_count, check_quantity, movement, reason};
use crate::service::{InventoryService, next_version};
use crate::warehouses::usable_locked;

const KEY_MAX: usize = 100;
const OWNER_MAX: usize = 40;

/// Thứ đã xin giữ, để biết lệnh gọi lại có đúng là lệnh cũ không.
#[derive(Serialize)]
struct Asked {
    org_id: Uuid,
    warehouse_id: Option<Uuid>,
    /// Đã cộng dồn theo biến thể và sắp theo ID.
    lines: Vec<(Uuid, i64)>,
}

/// Thứ đã xin hoàn, cùng ý.
#[derive(Serialize)]
struct AskedBack<'a> {
    hold: &'a str,
    warehouse_id: Option<Uuid>,
    lines: Vec<(Uuid, i64)>,
}

fn return_key_reused(key: &str) -> Error {
    Error::conflict(
        "inventory.return_key_reused",
        "The key `{key}` was already used for another return; use a new key.",
    )
    .with_param("key", key)
}

/// Phần `<module>` của một khoá đúng dạng `<module>:<id>`.
fn owner(field: &str, key: &str) -> Result<String, Error> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':');
    let parts = key
        .split_once(':')
        .filter(|(owner, id)| !owner.is_empty() && owner.len() <= OWNER_MAX && !id.is_empty());
    match parts {
        Some((owner, _)) if key.len() <= KEY_MAX && key.chars().all(allowed) => {
            Ok(owner.to_owned())
        }
        _ => Err(Error::validation(vec![
            FieldError::new(
                field,
                "format",
                "must be `<module>:<id>`: letters, digits, `-`, `_`, `.` and `:`, at most {max} characters",
            )
            .with_param("max", KEY_MAX),
        ])),
    }
}

/// Cộng dồn các dòng theo biến thể.
fn add_up(lines: &[Quantity]) -> Result<BTreeMap<Uuid, i64>, Error> {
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
        request: HoldRequest<'_>,
    ) -> Result<Result<Reservation, Vec<Shortage>>, Error> {
        let owner = owner("key", request.key)?;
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
        let known = find.filter(Reservation::KEY.eq(request.key.to_owned())).one().await?;
        if let Some(known) = known {
            return same(known, &asked).map(Ok);
        }
        check_until(request.until)?;
        let needs = goods::needs(self.catalog.as_ref(), tenant, &lines).await?;
        let (needs, asked, owner) = (&needs, &asked, &owner);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let now = Timestamp::now();
            let row = Reservation {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: request.org_id.as_uuid(),
                key: request.key.to_owned(),
                owner: owner.clone(),
                status: hold_status::HELD.to_owned(),
                asked: asked.clone(),
                expires_at: request.until,
                created_by: who.user_id,
                created_by_kind: who.kind.clone(),
                created_at: now,
                updated_at: now,
            };
            let target = [Reservation::TENANT_ID.key(), Reservation::KEY.key()];
            let insert = transaction.insert(row.clone()).on_conflict_do_nothing(target);
            if insert.exec().await? == 0 {
                // Lệnh cùng khoá vừa xong trước.
                let find = transaction.find::<Reservation>();
                let known = find.filter(Reservation::KEY.eq(row.key)).one().await?;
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
        let parts = match allocate(&book, &houses, &needs.stocked, request.split) {
            Ok(parts) => parts,
            Err(short) => return Ok(short),
        };
        let units: BTreeSet<Uuid> = parts
            .iter()
            .filter_map(|(slot, _)| {
                houses.iter().find(|house| house.id == slot.warehouse_id).map(|house| house.org_id)
            })
            .collect();
        for unit in units {
            OrgTree::ensure_writable(transaction, tenant.id(), OrgId::from_uuid(unit)).await?;
        }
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
        key: &str,
    ) -> Result<Reservation, Error> {
        let find = transaction.find::<Reservation>().filter(Reservation::KEY.eq(key.to_owned()));
        find.for_update().one().await?.ok_or_else(hold_not_found)
    }

    pub(crate) async fn keep_hold(
        &self,
        tenant: &TenantContext,
        who: &Who,
        key: &str,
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
        key: &str,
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
                    .with_param("key", key));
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
                let (who, key) = (&who, row.key.as_str());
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
        key: &str,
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
            let earlier = promised_before(&transaction, &book, &row, &lines).await?;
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

    /// Nhận lại hàng của một lần giữ đã trừ, vào đúng lô nó đi ra.
    pub(crate) async fn take_back_goods(
        &self,
        tenant: &TenantContext,
        who: &Who,
        request: ReturnRequest<'_>,
    ) -> Result<Reservation, Error> {
        owner("key", request.key)?;
        let wanted = &add_up(request.lines)?;
        let asked = AskedBack {
            hold: request.hold_key,
            warehouse_id: request.warehouse_id,
            lines: wanted.iter().map(|(id, quantity)| (*id, *quantity)).collect(),
        };
        let asked = &serde_json::to_string(&asked).map_err(Error::internal)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Khoá lần giữ trước: hai lệnh hoàn của cùng một lần giữ đi lần lượt, nên `returned` không bị đếm sót.
            let row = self.locked_hold(&transaction, request.hold_key).await?;
            let find = transaction.find::<Movement>();
            let done = find.filter(Movement::KEY.eq(Some(request.key.to_owned()))).one().await?;
            if let Some(done) = done {
                // Cùng khoá mà là lần hoàn khác: nói ra, không được im lặng bỏ mất hàng hoàn.
                let same = done.asked.as_ref() == Some(asked);
                return if same { Ok(row) } else { Err(return_key_reused(request.key)) };
            }
            if row.status != hold_status::COMMITTED {
                return Err(Error::conflict(
                    "inventory.hold_not_committed",
                    "The goods of the hold `{key}` never left the warehouse, so none can come back.",
                )
                .with_param("key", request.hold_key));
            }
            self.put_back(&transaction, tenant, who, &row, wanted, &request, asked).await?;
            transaction.commit().await?;
            Ok(row)
        };
        tenant.db().write_with_retry(work).await
    }

    #[expect(clippy::too_many_arguments)]
    async fn put_back(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        row: &Reservation,
        wanted: &BTreeMap<Uuid, i64>,
        request: &ReturnRequest<'_>,
        asked: &str,
    ) -> Result<(), Error> {
        let lines = lines_of(transaction, row.id).await?;
        let mut parts: Vec<(&ReservationLine, i64)> = Vec::new();
        for (variant, quantity) in wanted {
            let mut left = *quantity;
            for line in lines.iter().filter(|line| line.variant_id == *variant) {
                let part = (line.quantity - line.returned).min(left);
                if part > 0 {
                    parts.push((line, part));
                    left -= part;
                }
            }
            if left > 0 {
                return Err(Error::conflict(
                    "inventory.returned_too_much",
                    "More of the variant `{variant_id}` comes back than went out: {left} too many.",
                )
                .with_param("variant_id", variant)
                .with_param("left", left));
            }
        }
        let target = |line: &ReservationLine| request.warehouse_id.unwrap_or(line.warehouse_id);
        let houses: BTreeSet<Uuid> = parts.iter().map(|(line, _)| target(line)).collect();
        let find = transaction.find::<Warehouse>().filter(Warehouse::ID.is_in(houses.clone()));
        let found = find.order_asc(Warehouse::ID).for_share().all().await?;
        if let Some(missing) = houses.iter().find(|id| !found.iter().any(|house| house.id == **id))
        {
            return Err(warehouse_not_found(*missing));
        }
        let find = transaction.find::<Lot>();
        let lots = find.filter(Lot::ID.is_in(parts.iter().map(|(line, _)| line.lot_id)));
        let lots: HashMap<Uuid, Lot> =
            lots.all().await?.into_iter().map(|lot| (lot.id, lot)).collect();
        let variants = parts.iter().map(|(line, _)| line.variant_id).collect();
        let slots = parts
            .iter()
            .map(|(line, _)| Slot { variant_id: line.variant_id, warehouse_id: target(line) });
        let slots = slots.collect();
        let missing = Missing::CreateOnly(&slots);
        let mut book =
            Book::open(transaction, tenant, &self.outbox, who, &found, &variants, missing).await?;
        // Mỗi kho một phiếu hoàn; khoá chống trùng chỉ một phiếu mang được, và nó cùng transaction với các phiếu kia.
        let mut key = Some(request.key.to_owned());
        for house in &found {
            let input = MovementInput {
                warehouse_id: house.id,
                kind: kind::RETURN.to_owned(),
                reason: reason::CUSTOMER_RETURN.to_owned(),
                reference: Some(row.key.clone()),
                note: None,
                take_held: false,
                lines: Vec::new(),
            };
            let first = key.take();
            let movement = Movement {
                asked: first.is_some().then(|| asked.to_owned()),
                key: first,
                ..movement(tenant, who, house, kind::RETURN, &input)
            };
            let paper = Paper {
                kind: kind::RETURN,
                reason: input.reason,
                reference: input.reference,
                source_id: movement.id,
            };
            let mut lines = 0;
            for (line, part) in parts.iter().filter(|(line, _)| target(line) == house.id) {
                lines += 1;
                let slot = Slot { variant_id: line.variant_id, warehouse_id: house.id };
                let facts = lots.get(&line.lot_id).map(|lot| LotFacts {
                    code: lot.code.clone(),
                    manufactured_on: lot.manufactured_on,
                    expires_on: lot.expires_on,
                });
                let lot_id = book.lot_for(slot, &facts.unwrap_or_default())?;
                book.apply(slot, lot_id, Delta::on_hand(*part), &paper, None)?;
            }
            if !self.record_movement(transaction, tenant, who, movement, lines).await? {
                // Lần hoàn của một lần giữ KHÁC vừa dùng khoá này; cùng lần giữ thì đã chờ ở khoá dòng của nó.
                return Err(return_key_reused(request.key));
            }
        }
        for (line, part) in &parts {
            let update = transaction.update::<ReservationLine>();
            let update = update.set(ReservationLine::RETURNED, line.returned + part);
            update.filter(ReservationLine::ID.eq(line.id)).exec().await?;
        }
        book.close().await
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
    Paper { kind, reason: reason.to_owned(), reference: Some(row.key.clone()), source_id: row.id }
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
    })
}

/// Số đã đặt trước ở cùng chỗ TRƯỚC lần giữ này mà còn chờ, theo ID chỗ đặt trước. Đọc sau khi đã khoá dòng tồn, và các dòng giữ được lập khi đang
/// giữ khoá đó, nên thứ tự ID (UUIDv7) là thứ tự đặt.
async fn promised_before(
    transaction: &TenantTx,
    book: &Book<'_>,
    row: &Reservation,
    lines: &[ReservationLine],
) -> Result<HashMap<Uuid, i64>, Error> {
    let own = lines.iter().filter(|line| is_promise(book, line));
    let own: Vec<(Uuid, Uuid)> = own.map(|line| (line.lot_id, line.id)).collect();
    let Some(first) = own.iter().map(|(_, id)| *id).min() else { return Ok(HashMap::new()) };
    let held = transaction.sub(Reservation::ID);
    let held = held.filter(Reservation::STATUS.eq(hold_status::HELD.to_owned()));
    let find = transaction.find::<ReservationLine>();
    let find = find
        .filter(ReservationLine::LOT_ID.is_in(own.iter().map(|(lot, _)| *lot)))
        .filter(ReservationLine::ID.lt(first))
        .filter(ReservationLine::RESERVATION_ID.ne(row.id))
        .filter(ReservationLine::RESERVATION_ID.in_sub(held));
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
    for (slot, quantity, kept, _) in homeless {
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
