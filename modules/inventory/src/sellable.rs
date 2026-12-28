//! Lô nào còn bán được, còn bao nhiêu, và lấy lô nào trước. Hàm thuần: chỉ nhìn các lô được đưa, không đọc và không ghi database. Ghi thì ở `book.rs`.

use autoxide_kernel::time::{Date, TimeZone, Timestamp};
use uuid::Uuid;

use crate::entity::{Lot, Stock, level};

/// Hôm nay theo giờ Việt Nam: ngày của hạn dùng. Một hàm cho mọi chỗ, như `catalog` làm với điều kiện bán.
pub(crate) fn today(at: Timestamp) -> Date {
    TimeZone::fixed(7 * 3600).map_or_else(|| at.date_utc(), |zone| at.date_in(&zone))
}

/// Bán được: có sẵn − không bán được ([`unsellable`]) − đang giữ.
pub(crate) fn available(stock: &Stock, unsellable: i64) -> i64 {
    stock.on_hand - unsellable - stock.reserved
}

/// Bao nhiêu cái của lô không giữ cho đơn mới được: cả lô khi đã hết hạn; khi chỉ còn quá ít ngày (`Lot::sell_until`) thì phần chưa giữ, vì phần đã giữ
/// vẫn giao được từ chính lô này.
pub(crate) fn unsellable(lot: &Lot, today: Date) -> i64 {
    if is_expired(lot.expires_on, today) {
        lot.on_hand
    } else if is_expired(lot.sell_until, today) {
        (lot.on_hand - lot.reserved).max(0)
    } else {
        0
    }
}

/// Ngày cuối giữ được cho đơn mới, của hàng dùng tới hết ngày `expires_on`.
pub(crate) fn sell_until(expires_on: Option<Date>, min_days_left: Option<i32>) -> Option<Date> {
    let day = expires_on?;
    Some(day.checked_sub_days(i64::from(min_days_left.unwrap_or(0))).unwrap_or(day))
}

pub(crate) fn is_expired(expires_on: Option<Date>, today: Date) -> bool {
    expires_on.is_some_and(|day| day < today)
}

/// Mức tồn khi còn bán được `available`.
pub(crate) fn level_of(available: i64, threshold: Option<i64>) -> &'static str {
    if available <= 0 {
        level::OUT
    } else if threshold.is_some_and(|threshold| available <= threshold) {
        level::LOW
    } else {
        level::IN_STOCK
    }
}

/// Xem [`Book::pick`](crate::book::Book::pick). Hàm rời để thử được trên bản chép của các lô.
pub(crate) fn pick_to_sell(lots: &[Lot], today: Date, quantity: i64) -> (Vec<(Uuid, i64)>, i64) {
    let sellable =
        |lot: &Lot| if is_expired(lot.sell_until, today) { 0 } else { lot.on_hand - lot.reserved };
    pick_from(lots, today, quantity, sellable)
}

/// Xem [`Book::pick_free`](crate::book::Book::pick_free).
pub(crate) fn pick_free(lots: &[Lot], today: Date, quantity: i64) -> (Vec<(Uuid, i64)>, i64) {
    pick_from(lots, today, quantity, |lot| lot.on_hand - lot.reserved)
}

pub(crate) fn pick_from(
    lots: &[Lot],
    today: Date,
    quantity: i64,
    free: impl Fn(&Lot) -> i64,
) -> (Vec<(Uuid, i64)>, i64) {
    let mut lots: Vec<&Lot> =
        lots.iter().filter(|lot| !is_expired(lot.expires_on, today)).collect();
    // Lô không ghi hạn đi sau cùng.
    lots.sort_by_key(|lot| (lot.expires_on.is_none(), lot.expires_on, lot.id));
    let mut left = quantity;
    let mut picked = Vec::new();
    for lot in lots {
        let part = free(lot).min(left);
        if part > 0 {
            picked.push((lot.id, part));
            left -= part;
        }
    }
    (picked, left)
}

/// Hàng còn nợ các đơn đã giữ THẬT mà lô của họ nay hết hạn hay bị mất: họ sẽ lấy từ những lô còn lại. [`Book::pick`](crate::book::Book::pick) không thấy khoản này, vì nó xét từng lô.
pub(crate) fn owed(lots: &[Lot], today: Date) -> i64 {
    let firm = lots.iter().filter(|lot| !lot.promise);
    let owed = firm.map(|lot| {
        let usable = if is_expired(lot.expires_on, today) { 0 } else { lot.on_hand };
        (lot.reserved - usable).max(0)
    });
    owed.sum()
}
