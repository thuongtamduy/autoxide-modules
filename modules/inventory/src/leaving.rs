//! Hàng của một lần giữ rời kho: lô nào, chiếc nào. Dùng cho cả giao đủ (`holds.rs`), giao từng phần (`hold_parts.rs`) và lúc người lấy hàng chọn chiếc (`serials.rs`).
//!
//! Lấy ở đúng lô đã giữ khi lô còn hạn và còn hàng; phần lô đó không đủ (hết hạn, vỡ, mất) và phần đặt trước thì lấy ở lô khác. Người lấy hàng cầm trên tay một chiếc của lô
//! khác thì phần giữ của đơn CHUYỂN sang lô đó ngay lúc chọn ([`follow_pieces`]): không đơn nào tới sau giành được nó, và lúc giao thì chiếc nào cũng nằm trong lô đang giữ.

use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::db::{Queries as _, TenantTx, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::book::{Book, Cost, Delta, Slot};
use crate::entity::{Lot, Reservation, ReservationLine, Serial, hold_status, kind, serial_state};
use crate::holds::{hold_paper, slot_of};
use crate::movements::reason;
use crate::sellable::{is_expired, owed, pick_free, pick_to_sell, today};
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

/// Số chiếc ở mỗi lô của `lines` đã được chọn cho lần giữ KHÁC: chúng còn trên kệ, nhưng không phải để lần giữ `id` lấy.
pub(crate) async fn spoken_for(
    transaction: &TenantTx,
    id: Uuid,
    lines: &[ReservationLine],
) -> Result<HashMap<Uuid, i64>, Error> {
    let find = transaction.find::<Serial>();
    let find = find.filter(Serial::LOT_ID.is_in(lines.iter().map(|line| line.lot_id)));
    let find = find.filter(Serial::STATE.eq(serial_state::IN_STOCK.to_owned()));
    let find = find.filter(Serial::HOLD_ID.is_not_null());
    let mut others = HashMap::new();
    for (lot_id, hold_id) in find.select((Serial::LOT_ID, Serial::HOLD_ID)).all().await? {
        if hold_id != Some(id) {
            *others.entry(lot_id).or_default() += 1;
        }
    }
    Ok(others)
}

/// Mỗi dòng giữ còn lấy được bao nhiêu ở ĐÚNG lô của nó. Phần đặt trước là 0. `others`: [`spoken_for`].
pub(crate) fn at_own_lot(
    book: &Book<'_>,
    lines: &[ReservationLine],
    others: &HashMap<Uuid, i64>,
) -> Vec<i64> {
    let today = today(Timestamp::now());
    let mut left: HashMap<Uuid, i64> = HashMap::new();
    let parts = lines.iter().map(|line| {
        let left = left.entry(line.lot_id).or_insert_with(|| {
            let lot = book.lot(slot_of(line), line.lot_id);
            let lot = lot.filter(|lot| !lot.promise && !is_expired(lot.expires_on, today));
            let there = lot.map_or(0, |lot| lot.on_hand);
            (there - others.get(&line.lot_id).copied().unwrap_or(0)).max(0)
        });
        let part = line.quantity.min(*left);
        *left -= part;
        part
    });
    parts.collect()
}

/// Phần không lấy được ở đúng lô của mỗi dòng (`own`: phần lấy được) thì lúc này lấy được bao nhiêu ở lô khác cùng kho. Thử đúng các bước của [`take_out`] trên bản chép
/// của các lô: nhả phần đã mất, phần giữ thật chọn trước, rồi phần đặt trước chọn sau khi chừa cho đơn tới sớm hơn và cho đơn khác còn được nợ hàng.
fn in_other_lots(
    book: &Book<'_>,
    lines: &[ReservationLine],
    own: &[i64],
    earlier: &HashMap<Uuid, i64>,
) -> Vec<i64> {
    let today = today(Timestamp::now());
    let mut copies: BTreeMap<Slot, Vec<Lot>> = BTreeMap::new();
    for (line, own) in lines.iter().zip(own) {
        let slot = slot_of(line);
        let lots = copies.entry(slot).or_insert_with(|| book.lots(slot).to_vec());
        if let Some(lot) = lots.iter_mut().find(|lot| lot.id == line.lot_id) {
            (lot.on_hand, lot.reserved) = (lot.on_hand - own, lot.reserved - line.quantity);
        }
    }
    let mut parts = vec![0; lines.len()];
    for at in in_order(book, lines) {
        let (line, rest) = (&lines[at], lines[at].quantity - own[at]);
        let Some(lots) = copies.get_mut(&slot_of(line)) else { continue };
        let picked = if is_promise(book, line) {
            let queue = earlier.get(&line.id).copied().unwrap_or(0) + owed(lots, today);
            let all = rest.saturating_add(queue);
            let (_, short) = pick_to_sell(lots, today, all);
            pick_to_sell(lots, today, (rest - short).max(0)).0
        } else {
            pick_free(lots, today, rest).0
        };
        for (lot_id, part) in picked {
            if let Some(lot) = lots.iter_mut().find(|lot| lot.id == lot_id) {
                lot.on_hand -= part;
            }
            parts[at] += part;
        }
    }
    parts
}

/// Hàng đã giữ thật trước hàng đặt trước, rồi theo thứ tự đã giữ.
fn in_order(book: &Book<'_>, lines: &[ReservationLine]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by_key(|at| (is_promise(book, &lines[*at]), lines[*at].sequence, lines[*at].id));
    order
}

/// `quantity` cái TỐT nhất trong `lines` (một biến thể) nằm ở những dòng nào: các chiếc đã chọn, rồi hàng còn ở đúng lô đang giữ, rồi phần lấy được ngay ở lô khác cùng
/// kho, sau cùng là phần chưa có hàng. Giao một phần thì lấy chúng; bớt đơn thì giữ lại chúng và nhả phần kia. Trả số cái của từng dòng và số cái không đủ.
pub(crate) fn share(
    book: &Book<'_>,
    lines: &[ReservationLine],
    others: &HashMap<Uuid, i64>,
    earlier: &HashMap<Uuid, i64>,
    chosen: &Chosen,
    quantity: i64,
) -> (Vec<i64>, i64) {
    let own = at_own_lot(book, lines, others);
    let mut parts = vec![0; lines.len()];
    let mut left = quantity;
    let mut picked = chosen.clone();
    for (at, line) in lines.iter().enumerate() {
        if let Some(count) = picked.get_mut(&(slot_of(line), line.lot_id)) {
            let part = own[at].min(*count).min(left);
            (parts[at], left, *count) = (part, left - part, *count - part);
        }
    }
    let more = in_other_lots(book, lines, &own, earlier);
    let ready: Vec<i64> = own.iter().zip(&more).map(|(own, more)| own + more).collect();
    let whole: Vec<i64> = lines.iter().map(|line| line.quantity).collect();
    for most in [&own, &ready, &whole] {
        for at in in_order(book, lines) {
            let part = (most[at] - parts[at]).min(left).max(0);
            (parts[at], left) = (parts[at] + part, left - part);
        }
    }
    (parts, left)
}

/// Phần giữ của một dòng dời sang lô khác.
pub(crate) struct Shift {
    pub line: ReservationLine,
    pub lot_id: Uuid,
    pub quantity: i64,
}

/// Người lấy hàng cầm `pieces` cái ở mỗi lô của `slot`. Chỗ nào nhiều hơn phần lần giữ `row` có ở lô đó thì dời phần giữ từ lô không còn đáp ứng được (hay từ phần đặt
/// trước) sang; trả các phần đã dời, bên gọi ghi vào các dòng. `Err`: lô không dời sang được, vì các lô đang giữ vẫn đủ, hay nó không bán được, không còn trống, hay đã hứa cho
/// đơn đặt trước tới sớm hơn.
pub(crate) fn follow_pieces(
    book: &mut Book<'_>,
    row: &Reservation,
    slot: Slot,
    lines: &[ReservationLine],
    others: &HashMap<Uuid, i64>,
    earlier: &HashMap<Uuid, i64>,
    pieces: &BTreeMap<Uuid, i64>,
) -> Result<Result<Vec<Shift>, Uuid>, Error> {
    let own = at_own_lot(book, lines, others);
    let mut here: BTreeMap<Uuid, i64> = BTreeMap::new();
    let mut loose: Vec<(&ReservationLine, i64)> = Vec::new();
    for (line, part) in lines.iter().zip(own) {
        *here.entry(line.lot_id).or_default() += part;
        loose.push((line, line.quantity - part));
    }
    loose.sort_by_key(|(line, _)| (is_promise(book, line), line.sequence, line.id));
    let today = today(Timestamp::now());
    let (from, to) = (
        hold_paper(kind::RELEASE, reason::LOT_REPLACED, row),
        hold_paper(kind::HOLD, reason::LOT_REPLACED, row),
    );
    let mut shifts = Vec::new();
    // Lô còn ít ngày trước: chỉ phần đã giữ thật lấy được nó, nên phần đó không được tiêu vào lô mà phần đặt trước cũng lấy được.
    let mut pieces: Vec<(&Uuid, &i64)> = pieces.iter().collect();
    let ends = |lot_id: &Uuid| {
        book.lot(slot, *lot_id).is_some_and(|lot| is_expired(lot.sell_until, today))
    };
    pieces.sort_by_key(|(lot_id, _)| !ends(lot_id));
    for (lot_id, count) in pieces {
        let mut short = count - here.get(lot_id).copied().unwrap_or(0);
        for (line, left) in &mut loose {
            let part = short.min(*left);
            if part <= 0 {
                continue;
            }
            let promise = is_promise(book, line);
            // Đơn đã giữ thật thì được hứa từ trước rồi: lô còn quá ít ngày cho đơn mới vẫn được.
            let sellable = |lot: &&Lot| {
                let until = if promise { lot.sell_until } else { lot.expires_on };
                !lot.promise && !is_expired(until, today)
            };
            let lot = book.lot(slot, *lot_id).filter(sellable);
            if lot.map_or(0, |lot| lot.on_hand - lot.reserved) < part {
                return Ok(Err(*lot_id));
            }
            if promise {
                let queue = earlier.get(&line.id).copied().unwrap_or(0) + book.owed(slot);
                if book.pick(slot, part.saturating_add(queue)).1 > 0 {
                    return Ok(Err(*lot_id));
                }
            }
            book.apply(slot, line.lot_id, Delta::reserved(-part), &from, Cost::Unknown)?;
            book.apply(slot, *lot_id, Delta::reserved(part), &to, Cost::Unknown)?;
            shifts.push(Shift { line: (*line).clone(), lot_id: *lot_id, quantity: part });
            (*left, short) = (*left - part, short - part);
        }
        if short > 0 {
            return Ok(Err(*lot_id));
        }
    }
    Ok(Ok(shifts))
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
    others: &HashMap<Uuid, i64>,
    earlier: &HashMap<Uuid, i64>,
) -> Result<Gone, Error> {
    let sale = hold_paper(kind::SALE, reason::ORDER, row);
    let swap = hold_paper(kind::RELEASE, reason::LOT_REPLACED, row);
    let own = at_own_lot(book, lines, others);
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
        let (parts, left) = find(book, quantity);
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
