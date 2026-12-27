//! Hàng của một lần giữ rời kho: lô nào, chiếc nào. Dùng cho cả giao đủ (`holds.rs`) và giao từng phần (`hold_parts.rs`).
//!
//! Lấy ở đúng lô đã giữ khi lô còn hạn và còn hàng; phần lô đó không đủ (hết hạn, vỡ, mất) và phần đặt trước thì lấy ở lô khác. Chiếc người lấy hàng đã chọn (`pick_serials`)
//! luôn quyết định lô: họ đang cầm nó trên tay.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::{Queries as _, TenantTx, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use crate::book::{Book, Cost, Delta, Slot, is_expired, today};
use crate::entity::{Reservation, ReservationLine, Serial, hold_status, kind};
use crate::holds::{hold_paper, slot_of};
use crate::movements::reason;
use crate::worth::Worth;

/// Thứ đã rời kho: bao nhiêu cái của lô nào, đáng bao nhiêu.
pub(crate) type Gone = BTreeMap<(Slot, Uuid), (i64, Worth)>;

/// Bao nhiêu chiếc đã chọn ở mỗi lô.
pub(crate) type Chosen = BTreeMap<(Slot, Uuid), i64>;

pub(crate) fn is_promise(book: &Book<'_>, line: &ReservationLine) -> bool {
    book.lot(slot_of(line), line.lot_id).is_some_and(|lot| lot.promise)
}

pub(crate) fn chosen(serials: &[Serial]) -> Chosen {
    let mut chosen = Chosen::new();
    for serial in serials {
        let slot = Slot { variant_id: serial.variant_id, warehouse_id: serial.warehouse_id };
        *chosen.entry((slot, serial.lot_id)).or_default() += 1;
    }
    chosen
}

/// Mỗi dòng giữ còn lấy được bao nhiêu ở ĐÚNG lô của nó. Phần đặt trước là 0.
pub(crate) fn at_own_lot(book: &Book<'_>, lines: &[ReservationLine]) -> Vec<i64> {
    let today = today(Timestamp::now());
    let mut left: HashMap<Uuid, i64> = HashMap::new();
    let parts = lines.iter().map(|line| {
        let there = left.entry(line.lot_id).or_insert_with(|| there(book, line, today));
        let part = line.quantity.min(*there).max(0);
        *there -= part;
        part
    });
    parts.collect()
}

fn there(book: &Book<'_>, line: &ReservationLine, today: Date) -> i64 {
    let lot = book.lot(slot_of(line), line.lot_id);
    lot.filter(|lot| !lot.promise && !is_expired(lot.expires_on, today))
        .map_or(0, |lot| lot.on_hand)
}

/// Các chiếc đã chọn mà lô của chúng không nằm trong phần giữ được ở `own`: chúng thay cho phần thiếu.
fn beyond(lines: &[ReservationLine], own: &[i64], chosen: &Chosen) -> Chosen {
    let mut left = chosen.clone();
    for (line, part) in lines.iter().zip(own) {
        if let Some(count) = left.get_mut(&(slot_of(line), line.lot_id)) {
            *count = (*count - part).max(0);
        }
    }
    left.retain(|_, count| *count > 0);
    left
}

fn in_slot(chosen: &Chosen, slot: Slot) -> i64 {
    chosen.iter().filter(|((own, _), _)| *own == slot).map(|(_, count)| count).sum()
}

/// Lấy `quantity` cái ở những dòng nào của `lines` (một biến thể): các chiếc đã chọn trước, rồi hàng có thật trước hàng đặt trước, theo thứ tự đã giữ. Trả số cái của
/// từng dòng và số cái không đủ.
pub(crate) fn share(
    book: &Book<'_>,
    lines: &[ReservationLine],
    chosen: &Chosen,
    quantity: i64,
) -> (Vec<i64>, i64) {
    let own = at_own_lot(book, lines);
    let mut parts = vec![0; lines.len()];
    let mut left = quantity;
    let mut picked = chosen.clone();
    for (at, line) in lines.iter().enumerate() {
        if let Some(count) = picked.get_mut(&(slot_of(line), line.lot_id)) {
            let part = own[at].min(*count).min(left);
            (parts[at], left, *count) = (part, left - part, *count - part);
        }
    }
    let mut others: BTreeMap<Slot, i64> = BTreeMap::new();
    for ((slot, _), count) in beyond(lines, &own, chosen) {
        *others.entry(slot).or_default() += count;
    }
    for (at, line) in lines.iter().enumerate() {
        if let Some(count) = others.get_mut(&slot_of(line)) {
            let part = (line.quantity - own[at]).min(*count).min(left);
            (parts[at], left, *count) = (parts[at] + part, left - part, *count - part);
        }
    }
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by_key(|at| (is_promise(book, &lines[*at]), lines[*at].sequence, lines[*at].id));
    for at in order {
        let part = (lines[at].quantity - parts[at]).min(left);
        (parts[at], left) = (parts[at] + part, left - part);
    }
    (parts, left)
}

/// Số đã đặt trước ở cùng chỗ TRƯỚC mỗi dòng đặt trước của `lines` mà còn chờ, theo ID dòng, không kể các dòng của chính lần giữ này. Thứ tự là số thứ tự sổ lúc giữ,
/// cấp khi đang giữ khoá dòng tồn, nên không phụ thuộc đồng hồ của máy chủ nào.
pub(crate) async fn promised_before(
    transaction: &TenantTx,
    book: &Book<'_>,
    lines: &[ReservationLine],
) -> Result<HashMap<Uuid, i64>, Error> {
    let mut before = HashMap::new();
    for line in lines.iter().filter(|line| is_promise(book, line)) {
        let find = transaction.find::<ReservationLine>();
        let find = find.filter(ReservationLine::LOT_ID.eq(line.lot_id));
        let find = find.filter(ReservationLine::SEQUENCE.lt(line.sequence));
        let find = find.filter(ReservationLine::RESERVATION_ID.ne(line.reservation_id));
        let find = find.filter(ReservationLine::STATUS.eq(hold_status::HELD.to_owned()));
        let total = find.select((sum(ReservationLine::QUANTITY),)).all().await?;
        before.insert(line.id, total.first().map_or(0, |(total,)| *total));
    }
    Ok(before)
}

/// Phần của một dòng không lấy được ở lô đã giữ.
struct Homeless {
    slot: Slot,
    quantity: i64,
    /// Phải chừa lại cho các đơn đặt trước tới sớm hơn.
    earlier: i64,
    promise: bool,
    sequence: i64,
}

/// Lấy `lines` ra khỏi kho. Đơn đã giữ hàng thật mà lô hết hạn hay bị mất đứng trước mọi đơn đặt trước. Trả thứ thật sự đã đi, kèm giá vốn.
pub(crate) fn take_out(
    book: &mut Book<'_>,
    row: &Reservation,
    lines: &[ReservationLine],
    earlier: &HashMap<Uuid, i64>,
    chosen: &Chosen,
) -> Result<Gone, Error> {
    let sale = hold_paper(kind::SALE, reason::ORDER, row);
    let swap = hold_paper(kind::RELEASE, reason::LOT_REPLACED, row);
    let mut own = at_own_lot(book, lines);
    let mut others = beyond(lines, &own, chosen);
    // Lô đã giữ có hàng lại sau khi người ta chọn chiếc ở lô khác: chiếc đã chọn thắng, phần giữ chưa ai chọn chiếc nào thì nhường.
    for slot in lines.iter().map(slot_of).collect::<BTreeSet<_>>() {
        let short: i64 = lines
            .iter()
            .zip(&own)
            .filter(|(line, _)| slot_of(line) == slot)
            .map(|(line, part)| line.quantity - part)
            .sum();
        let mut over = in_slot(&others, slot) - short;
        let mut kept = chosen.clone();
        for (at, line) in lines.iter().enumerate().filter(|(_, line)| slot_of(line) == slot) {
            let count = kept.entry((slot, line.lot_id)).or_default();
            let named = own[at].min(*count);
            *count -= named;
            let part = (own[at] - named).min(over).max(0);
            (own[at], over) = (own[at] - part, over - part);
        }
    }
    let mut gone = Gone::new();
    let mut add = |slot: Slot, lot_id: Uuid, quantity: i64, worth: Worth| {
        let own = gone.entry((slot, lot_id)).or_insert((0, Worth::UNKNOWN));
        // Hai phần của cùng một lô luôn cùng thứ tiền.
        let both = own.1.plus(worth)?;
        *own = (own.0 + quantity, both.ok_or_else(|| Error::internal("a lot in two currencies"))?);
        Ok::<_, Error>(())
    };
    let mut homeless = Vec::new();
    for (line, part) in lines.iter().zip(own) {
        let slot = slot_of(line);
        if part > 0 {
            let out = Delta { on_hand: -part, reserved: -part };
            let worth = book.apply(slot, line.lot_id, out, &sale, Cost::Unknown)?;
            add(slot, line.lot_id, part, worth)?;
        }
        let rest = line.quantity - part;
        if rest > 0 {
            book.apply(slot, line.lot_id, Delta::reserved(-rest), &swap, Cost::Unknown)?;
            homeless.push(Homeless {
                slot,
                quantity: rest,
                earlier: earlier.get(&line.id).copied().unwrap_or(0),
                promise: is_promise(book, line),
                sequence: line.sequence,
            });
        }
    }
    homeless.sort_by_key(|part| (part.promise, part.sequence));
    let today = today(Timestamp::now());
    for part in homeless {
        let (slot, quantity) = (part.slot, part.quantity);
        let missing = |left: i64| {
            Error::conflict(
                "inventory.goods_not_here",
                "The goods of the variant `{variant_id}` held for this order are not in the warehouse: {left} missing.",
            )
            .with_param("variant_id", slot.variant_id)
            .with_param("left", left)
        };
        // Đơn đã giữ thật thì lấy cả ở lô còn ít ngày: hứa từ trước rồi.
        let find = |book: &Book<'_>, wanted: i64| {
            if part.promise { book.pick(slot, wanted) } else { book.pick_free(slot, wanted) }
        };
        let kept = if part.promise { part.earlier + book.owed(slot) } else { 0 };
        let (_, left) = find(book, quantity.saturating_add(kept));
        if left > 0 {
            return Err(missing(left.min(quantity)));
        }
        let mut wanted = quantity;
        for ((_, lot_id), count) in others.iter_mut().filter(|((own, _), _)| *own == slot) {
            let free = book.lot(slot, *lot_id).filter(|lot| !is_expired(lot.expires_on, today));
            let free = free.map_or(0, |lot| lot.on_hand - lot.reserved);
            let some = (*count).min(free).min(wanted);
            if some > 0 {
                let worth =
                    book.apply(slot, *lot_id, Delta::on_hand(-some), &sale, Cost::Unknown)?;
                add(slot, *lot_id, some, worth)?;
                (*count, wanted) = (*count - some, wanted - some);
            }
        }
        let (parts, left) = find(book, wanted);
        if left > 0 {
            return Err(missing(left));
        }
        for (lot_id, some) in parts {
            let worth = book.apply(slot, lot_id, Delta::on_hand(-some), &sale, Cost::Unknown)?;
            add(slot, lot_id, some, worth)?;
        }
    }
    Ok(gone)
}
