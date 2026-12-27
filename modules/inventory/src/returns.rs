//! Nhận lại hàng của một lần giữ đã trừ. Khoá của lần hoàn là riêng của lần giữ đó, và mọi lần hoàn của nó đi lần lượt sau khoá dòng của lần giữ.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use serde::Serialize;
use uuid::Uuid;

use crate::api::ReturnRequest;
use crate::book::{Book, Cost, Delta, LotFacts, Missing, Paper, Slot, Who};
use crate::entity::{
    Lot, Movement, Reservation, ReservationLine, Serial, Warehouse, hold_status, kind, serial_state,
};
use crate::errors::warehouse_not_found;
use crate::holds::add_up;
use crate::keys::{Key, reference, return_key};
use crate::movements::{MovementInput, movement, reason};
use crate::serials::{arrive, change_state, lock_codes, serial_code};
use crate::service::InventoryService;
use crate::standing::Locked;
use crate::worth::Worth;

/// Thứ đã xin hoàn, để biết lệnh gọi lại có đúng là lệnh cũ không.
#[derive(Serialize)]
struct AskedBack {
    warehouse_id: Option<Uuid>,
    lines: Vec<(Uuid, i64)>,
    /// Không có thì không ghi: lệnh hoàn từ bản trước phải ra đúng chữ cũ.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    serials: Vec<(Uuid, String)>,
}

fn return_key_reused(key: &str) -> Error {
    Error::conflict(
        "inventory.return_key_reused",
        "The key `{key}` was already used for other goods of this hold; use a new key.",
    )
    .with_param("key", key)
}

/// Chiếc này không đi theo lần giữ đó, hay đã quay về rồi.
fn did_not_leave(code: &str) -> Error {
    Error::conflict(
        "inventory.serial_did_not_leave",
        "The serial number `{code}` did not leave with this order, is already back, goods of its lot all came back before without their numbers, or more pieces are named than come back.",
    )
    .with_param("code", code)
}

impl InventoryService {
    /// Nhận lại hàng của một lần giữ đã trừ, vào đúng lô nó đi ra.
    pub(crate) async fn take_back_goods(
        &self,
        tenant: &TenantContext,
        who: &Who,
        hold: &Key,
        request: ReturnRequest<'_>,
    ) -> Result<Reservation, Error> {
        let key = &return_key(request.key)?;
        let wanted = &add_up(request.lines)?;
        let mut serials: Vec<(Uuid, String)> = Vec::new();
        for piece in request.serials {
            serials.push((piece.variant_id, serial_code(piece.code)));
        }
        serials.sort();
        serials.dedup();
        let asked = AskedBack {
            warehouse_id: request.warehouse_id,
            lines: wanted.iter().map(|(id, quantity)| (*id, *quantity)).collect(),
            serials: serials.clone(),
        };
        let serials = &serials;
        let asked = &serde_json::to_string(&asked).map_err(Error::internal)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Khoá lần giữ trước: hai lệnh hoàn của cùng một lần giữ đi lần lượt, nên `returned` không bị đếm sót.
            let Locked { row, mut lines, .. } = self.locked_hold(&transaction, hold).await?;
            let find = transaction.find::<Movement>().filter(Movement::HOLD_ID.eq(Some(row.id)));
            // Có thể có hai: hai khách tách từ một, mỗi bên hoàn phần của mình bằng cùng một khoá, rồi gộp về.
            let done = find.filter(Movement::KEY.eq(Some(key.clone()))).all().await?;
            if !done.is_empty() {
                // Cùng khoá mà là lần hoàn khác: nói ra, không được im lặng bỏ mất hàng hoàn.
                let same = done.iter().any(|done| done.asked.as_ref() == Some(asked));
                return if same { Ok(row) } else { Err(return_key_reused(key)) };
            }
            // Chỉ phần đã rời kho mới quay về được; phần khác của lần giữ có thể vẫn đang giữ.
            lines.retain(|line| line.status == hold_status::COMMITTED);
            if lines.is_empty() && row.status != hold_status::COMMITTED {
                return Err(Error::conflict(
                    "inventory.hold_not_committed",
                    "The goods of the hold `{key}` never left the warehouse, so none can come back.",
                )
                .with_param("key", &row.key));
            }
            let named = named(&transaction, &row, serials).await?;
            let what = Back { wanted, named: &named, asked };
            self.put_back(&transaction, tenant, who, &row, &lines, what, &request).await?;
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
        lines: &[ReservationLine],
        Back { wanted, named, asked }: Back<'_>,
        request: &ReturnRequest<'_>,
    ) -> Result<(), Error> {
        let mut parts: Vec<(&ReservationLine, i64)> = Vec::new();
        for (variant, quantity) in wanted {
            let mut left = *quantity;
            // Phần của những chiếc đã nêu số về trước, vào đúng lô của chúng.
            let mut pieces: HashMap<Uuid, i64> = HashMap::new();
            for serial in named {
                *pieces.entry(serial.lot_id).or_default() += 1;
            }
            let mut own: Vec<_> = lines.iter().filter(|line| line.variant_id == *variant).collect();
            own.sort_by_key(|line| line.id);
            for line in &own {
                // Hai dòng cùng lô (giao từng phần): mỗi chiếc chỉ thuộc một dòng.
                let Some(count) = pieces.get_mut(&line.lot_id) else { continue };
                let part = (*count).min(line.quantity - line.returned).min(left);
                if part > 0 {
                    parts.push((line, part));
                    (left, *count) = (left - part, *count - part);
                }
            }
            for line in &own {
                let named = parts.iter().find(|(one, _)| one.id == line.id);
                let named = named.map_or(0, |(_, part)| *part);
                let part = (line.quantity - line.returned - named).min(left);
                if part > 0 {
                    match parts.iter_mut().find(|(one, _)| one.id == line.id) {
                        Some((_, known)) => *known += part,
                        None => parts.push((line, part)),
                    }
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
        lock_codes(transaction, named.iter().map(|serial| serial.variant_id)).await?;
        // Đọc lại sau khoá: kho cũ có thể vừa ghi lại đúng số này cho hàng ở đó, mà kho đó không nằm trong `book` khi hàng về kho khác.
        let find = transaction.find::<Serial>().filter(Serial::HOLD_ID.eq(Some(row.id)));
        let find = find.filter(Serial::STATE.eq(serial_state::SOLD.to_owned()));
        let find = find.filter(Serial::ID.is_in(named.iter().map(|serial| serial.id)));
        let still: HashSet<Uuid> =
            find.select((Serial::ID,)).all().await?.into_iter().map(|(id,)| id).collect();
        if let Some(gone) = named.iter().find(|serial| !still.contains(&serial.id)) {
            return Err(did_not_leave(&gone.code));
        }
        let mut back: HashSet<Uuid> = HashSet::new();
        let mut kept: Vec<(Uuid, i64, Worth)> = Vec::new();
        // Mỗi kho một phiếu hoàn; khoá chống trùng chỉ một phiếu mang được, và nó cùng transaction với các phiếu kia.
        let mut key = Some(request.key.to_owned());
        for house in &found {
            let number = Some(reference(row));
            let input =
                MovementInput::made(house.id, kind::RETURN, reason::CUSTOMER_RETURN, number);
            let first = key.take();
            let movement = Movement {
                asked: first.is_some().then(|| asked.to_owned()),
                key: first,
                hold_id: Some(row.id),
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
                let lot_id = book.lot_again(slot, facts.unwrap_or_default())?;
                // Hàng về mang đúng giá vốn nó đã mang đi.
                let out = line.quantity - line.returned;
                let own = Worth::read(line.costed, line.cost_minor, line.cost_currency.as_deref())?;
                let (worth, rest) = own.take(out, *part)?;
                kept.push((line.id, line.returned + part, rest));
                book.apply(slot, lot_id, Delta::on_hand(*part), &paper, Cost::Of(worth))?;
                let own = named.iter().filter(|one| one.lot_id == line.lot_id);
                let own: Vec<Serial> = own
                    .filter(|one| !back.contains(&one.id))
                    .take(usize::try_from(*part).unwrap_or(usize::MAX))
                    .cloned()
                    .collect();
                back.extend(own.iter().map(|one| one.id));
                let source = Some(movement.id);
                if house.id != line.warehouse_id {
                    let moved = serial_state::MOVED;
                    change_state(transaction, &own, moved, None, source).await?;
                }
                let codes: Vec<String> = own.into_iter().map(|one| one.code).collect();
                arrive(transaction, tenant, &mut book, slot, lot_id, &codes, source).await?;
            }
            self.record_movement(transaction, tenant, who, movement, lines).await?;
        }
        if let Some(missing) = named.iter().find(|serial| !back.contains(&serial.id)) {
            return Err(did_not_leave(&missing.code));
        }
        for (id, returned, rest) in kept {
            let update = transaction.update::<ReservationLine>();
            let update = update
                .set(ReservationLine::RETURNED, returned)
                .set(ReservationLine::COSTED, rest.costed())
                .set(ReservationLine::COST_MINOR, rest.minor())
                .set(ReservationLine::COST_CURRENCY, rest.code());
            update.filter(ReservationLine::ID.eq(id)).exec().await?;
        }
        book.close().await
    }
}

/// Thứ một lệnh hoàn mang về.
struct Back<'a> {
    wanted: &'a BTreeMap<Uuid, i64>,
    named: &'a [Serial],
    asked: &'a str,
}

/// Những chiếc nêu trong lệnh hoàn; chiếc nào cũng phải đã đi theo lần giữ này và chưa về.
async fn named(
    transaction: &TenantTx,
    row: &Reservation,
    serials: &[(Uuid, String)],
) -> Result<Vec<Serial>, Error> {
    if serials.is_empty() {
        return Ok(Vec::new());
    }
    let find = transaction.find::<Serial>().filter(Serial::HOLD_ID.eq(Some(row.id)));
    let find = find.filter(Serial::STATE.eq(serial_state::SOLD.to_owned()));
    let out = find.order_asc(Serial::ID).all().await?;
    let find = |(variant_id, code): &(Uuid, String)| {
        let own = out.iter().find(|one| one.variant_id == *variant_id && one.code == *code);
        own.cloned().ok_or_else(|| did_not_leave(code))
    };
    serials.iter().map(find).collect()
}
