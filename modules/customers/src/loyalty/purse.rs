//! Túi điểm của một người, và phép tính lại nó từ đầu: hàm thuần, không database, không đồng hồ.
//!
//! - **Số dư chỉ tuỳ vào DỮ KIỆN, không tuỳ đường đi.** Mỗi khi một việc cũ đổi (trả hàng, huỷ, đảo tiền), [`replay`] đi lại mọi việc theo thứ tự thời gian với con số của hôm nay, như thể món đã trả
//!   chưa từng được mua. Trả A rồi huỷ X, hay huỷ X rồi trả A, đều ra một số dư; không cần nhớ "phần này đã đòi", "phần kia đã bỏ qua".
//! - **Việc mới thì làm thẳng** trên túi đang có, bằng chính các phép của [`Purse`]: việc mới là việc cuối cùng, nên đi lại từ đầu cũng ra như vậy. Test so hai bên sau mọi kịch bản.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use crate::law::day_of;

/// Ngăn điểm: lần tham gia, giá trị một điểm, tiền tệ, ngày cuối còn dùng được.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Slot {
    /// Lần tham gia ([`super::entity::Member::era`]).
    pub era: Uuid,
    pub value_minor: i64,
    pub currency: String,
    pub expires_on: Date,
}

/// Một ngăn đang có gì.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Held {
    pub slot: Slot,
    /// Âm: nợ.
    pub points: i64,
    /// Nợ được trả bằng điểm nhỏ hơn: phần tiền đã trả mà chưa đủ một điểm của ngăn này.
    pub credit_minor: i64,
}

/// Điểm đã mất hay đổi mà không do một đơn hay một lệnh nào, cộng dồn; số âm là mất.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Lost {
    pub expired: i64,
    pub forfeited: i64,
    pub converted: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Purse {
    pub held: Vec<Held>,
    /// Các lần tham gia đã hết: điểm về đó chỉ bù nợ được.
    pub closed: BTreeSet<Uuid>,
    pub lost: Lost,
}

fn worth(points: i64, value: i64) -> i128 {
    i128::from(points) * i128::from(value.max(1))
}

/// Phép chia của hai số không âm mà thương chắc chắn vừa `i64`.
fn whole(money: i128, value: i64) -> i64 {
    i64::try_from(money / worth(1, value)).unwrap_or(i64::MAX)
}

impl Purse {
    pub(crate) fn balance(&self) -> i64 {
        self.held.iter().map(|one| one.points).sum()
    }

    /// Thêm (hay bớt, số âm) vào ngăn `slot`, rồi bù nợ.
    pub(crate) fn add(&mut self, slot: &Slot, points: i64) {
        self.put(slot, points);
        self.settle();
    }

    fn put(&mut self, slot: &Slot, points: i64) {
        match self.held.iter_mut().find(|one| one.slot == *slot) {
            Some(one) => one.points += points,
            None => self.held.push(Held { slot: slot.clone(), points, credit_minor: 0 }),
        }
    }

    /// Bỏ điểm đã quá hạn vào đầu ngày `day`. Nợ thì không có hạn.
    pub(crate) fn expire(&mut self, day: Date) {
        for one in self.held.iter_mut().filter(|one| one.points > 0 && one.slot.expires_on < day) {
            self.lost.expired -= std::mem::take(&mut one.points);
        }
        self.tidy();
    }

    /// Khách rời: lần tham gia `era` hết.
    pub(crate) fn close(&mut self, era: Uuid) {
        self.closed.insert(era);
        self.settle();
    }

    /// Nhận cả túi `other` (gộp hai hồ sơ).
    fn absorb(&mut self, other: Purse) {
        for one in other.held {
            match self.held.iter_mut().find(|own| own.slot == one.slot) {
                Some(own) => {
                    own.points += one.points;
                    own.credit_minor += one.credit_minor;
                }
                None => self.held.push(one),
            }
        }
        self.closed.extend(other.closed);
        self.lost.expired += other.lost.expired;
        self.lost.forfeited += other.lost.forfeited;
        self.lost.converted += other.lost.converted;
        self.settle();
    }

    /// Lấy điểm đang có bù vào nợ, từng tiền tệ, tính theo TIỀN: mọi món nợ gộp lại, nên nhiều món nhỏ không khoá được số điểm lớn. Bù xong mà còn điểm thì phần nợ lẻ, không đáng một điểm, bỏ cho
    /// khách. Vì vậy nợ và điểm cùng tiền tệ không bao giờ cùng tồn tại. Sau đó điểm nằm ở lần tham gia đã hết thì mất.
    fn settle(&mut self) {
        let currencies: BTreeSet<String> =
            self.held.iter().map(|one| one.slot.currency.clone()).collect();
        for currency in currencies {
            self.settle_currency(&currency);
        }
        for one in &mut self.held {
            if one.points > 0 && self.closed.contains(&one.slot.era) {
                self.lost.forfeited -= std::mem::take(&mut one.points);
            }
        }
        self.tidy();
    }

    fn settle_currency(&mut self, currency: &str) {
        let of = |wanted: fn(i64) -> bool| -> Vec<usize> {
            let own = self.held.iter().enumerate();
            let own = own.filter(|(_, one)| one.slot.currency == currency && wanted(one.points));
            own.map(|(at, _)| at).collect()
        };
        let (mut debts, mut held) = (of(|points| points < 0), of(|points| points > 0));
        if debts.is_empty() || held.is_empty() {
            return;
        }
        let order = |at: &usize| {
            let slot = &self.held[*at].slot;
            (slot.expires_on, slot.value_minor, slot.era)
        };
        debts.sort_by_key(order);
        // Điểm của lần tham gia trước đằng nào cũng mất nên trả nợ trước; rồi tới điểm sắp hết hạn.
        held.sort_by_key(|at| (!self.closed.contains(&self.held[*at].slot.era), order(at)));
        let owed =
            |one: &Held| worth(-one.points, one.slot.value_minor) - i128::from(one.credit_minor);
        let total: i128 = debts.iter().map(|at| owed(&self.held[*at])).sum();
        let (mut paid, mut spare) = (0_i128, false);
        for at in held {
            let one = &mut self.held[at];
            let pay = one.points.min(whole(total - paid, one.slot.value_minor));
            spare |= pay < one.points;
            paid += worth(pay, one.slot.value_minor);
            one.points -= pay;
            self.lost.converted -= pay;
        }
        for at in debts {
            let part = paid.min(owed(&self.held[at]));
            paid -= part;
            let one = &mut self.held[at];
            let money = part + i128::from(one.credit_minor);
            let covered = whole(money, one.slot.value_minor);
            let covered = if spare { -one.points } else { covered.min(-one.points) };
            let rest = money - worth(covered, one.slot.value_minor);
            // Còn nợ thì phần lẻ đã trả vẫn được nhớ.
            one.points += covered;
            one.credit_minor = if one.points < 0 { i64::try_from(rest).unwrap_or(0) } else { 0 };
            self.lost.converted += covered;
        }
    }

    fn tidy(&mut self) {
        self.held.retain(|one| one.points != 0);
    }

    /// Các ngăn theo một thứ tự cố định, để so hai túi.
    pub(crate) fn sorted(mut self) -> Vec<Held> {
        self.held.sort_by(|one, other| {
            let key = |one: &Held| {
                (one.slot.era, one.slot.currency.clone(), one.slot.value_minor, one.slot.expires_on)
            };
            key(one).cmp(&key(other))
        });
        self.held
    }
}

/// Một việc đã xảy ra với túi điểm của hồ sơ `line` (hồ sơ lúc đó: hồ sơ gộp vào hồ sơ khác thì việc cũ vẫn mang tên cũ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Event {
    pub at: Timestamp,
    pub line: Uuid,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum What {
    /// Các ngăn đổi cùng một lúc: đơn được điểm, điểm được dùng, nhân viên sửa.
    Move(Vec<(Slot, i64)>),
    /// Rời chương trình.
    Close(Uuid),
    /// Hồ sơ `line` gộp vào hồ sơ này.
    Join(Uuid),
}

/// Đi lại mọi việc của một người, tới đầu ngày `today`.
pub(crate) fn replay(mut events: Vec<Event>, today: Date) -> Purse {
    events.sort_by_key(|event| event.at);
    let mut purses: BTreeMap<Uuid, Purse> = BTreeMap::new();
    let mut joined: BTreeMap<Uuid, Uuid> = BTreeMap::new();
    for Event { at, line, what } in events {
        let mut root = line;
        while let Some(next) = joined.get(&root) {
            root = *next;
        }
        let day = day_of(at);
        let purse = purses.entry(root).or_default();
        purse.expire(day);
        match what {
            What::Move(moves) => {
                for (slot, points) in &moves {
                    purse.put(slot, *points);
                }
                purse.settle();
            }
            What::Close(era) => purse.close(era),
            What::Join(into) if into != root => {
                let gone = std::mem::take(purse);
                purses.remove(&root);
                joined.insert(root, into);
                let purse = purses.entry(into).or_default();
                purse.expire(day);
                purse.absorb(gone);
            }
            What::Join(_) => {}
        }
    }
    let mut all = Purse::default();
    for (_, mut purse) in purses {
        purse.expire(today);
        all.absorb(purse);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i16, month: i8, day: i8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    fn at(hours: i64) -> Timestamp {
        Timestamp::parse_rfc3339("2026-08-20T00:00:00Z").unwrap()
            + autoxide_kernel::time::Duration::from_hours(hours)
    }

    const ADA: Uuid = Uuid::from_u128(1);
    const BOB: Uuid = Uuid::from_u128(2);

    fn slot(era: u128, value: i64, expires_on: Date) -> Slot {
        Slot { era: Uuid::from_u128(era), value_minor: value, currency: "VND".into(), expires_on }
    }

    fn moves(hours: i64, line: Uuid, slot: Slot, points: i64) -> Event {
        Event { at: at(hours), line, what: What::Move(vec![(slot, points)]) }
    }

    fn balance(events: Vec<Event>) -> i64 {
        replay(events, day(2026, 8, 25)).balance()
    }

    const FAR: (i16, i8, i8) = (2027, 8, 31);

    fn far(era: u128, value: i64) -> Slot {
        slot(era, value, day(FAR.0, FAR.1, FAR.2))
    }

    #[test]
    fn no_bu_theo_tien_phan_le_cua_khach() {
        // Nợ 99 điểm × 10 đ và 9 điểm × 100 đ = 1.890 đ; có 5 điểm × 1.000 đ: lấy 1, bỏ 890 đ.
        let events = vec![
            moves(0, ADA, far(1, 10), -99),
            moves(1, ADA, far(1, 100), -9),
            moves(2, ADA, far(1, 1_000), 5),
        ];
        assert_eq!(balance(events), 4);
    }

    #[test]
    fn tra_no_tung_dong_le_khong_xoa_duoc_no_lon() {
        // Nợ 10 điểm × 1.000 đ, trả từng điểm 10 đ: 99 lần vẫn còn nợ 10 điểm, lần thứ 100 mới bớt một.
        let paid = |times: i64| {
            let mut events = vec![moves(0, ADA, far(1, 1_000), -10)];
            events.extend((1..=times).map(|hour| Event {
                at: at(1) + autoxide_kernel::time::Duration::from_secs(hour),
                ..moves(0, ADA, far(1, 10), 1)
            }));
            replay(events, day(2026, 8, 25))
        };
        assert_eq!((paid(99).balance(), paid(99).held[0].credit_minor), (-10, 990));
        assert_eq!((paid(100).balance(), paid(100).held[0].credit_minor), (-9, 0));
        assert_eq!(paid(1_000).held, []);
    }

    #[test]
    fn het_han_dung_ngay_va_no_khong_co_han() {
        let soon = slot(1, 100, day(2026, 8, 22));
        let events = |points: i64| vec![moves(0, ADA, soon.clone(), points)];
        assert_eq!(replay(events(7), day(2026, 8, 22)).balance(), 7);
        let gone = replay(events(7), day(2026, 8, 23));
        assert_eq!((gone.balance(), gone.lost.expired), (0, -7));
        assert_eq!(replay(events(-7), day(2026, 8, 23)).balance(), -7);
    }

    #[test]
    fn roi_thi_mat_diem_con_no() {
        let close =
            |hours: i64| Event { at: at(hours), line: ADA, what: What::Close(Uuid::from_u128(1)) };
        assert_eq!(balance(vec![moves(0, ADA, far(1, 100), 50), close(1)]), 0);
        let debt = vec![moves(0, ADA, far(1, 100), -50), close(1), moves(2, ADA, far(2, 100), 80)];
        assert_eq!(balance(debt), 30);
        // Điểm về lần tham gia đã hết: không về.
        let late = vec![close(1), moves(2, ADA, far(2, 100), 80), moves(3, ADA, far(1, 100), 5)];
        assert_eq!(balance(late), 80);
    }

    /// Trước khi gộp, điểm của người này không bù nợ của người kia.
    #[test]
    fn gop_ho_so_tu_luc_gop() {
        let soon = slot(1, 100, day(2026, 8, 21));
        let join = Event { at: at(72), line: BOB, what: What::Join(ADA) };
        let events = vec![moves(0, ADA, soon, 50), moves(0, BOB, far(2, 100), -50), join];
        assert_eq!(balance(events.clone()), -50);
        let after = [events, vec![moves(80, BOB, far(1, 100), 70)]].concat();
        assert_eq!(balance(after), 20);
    }
}
