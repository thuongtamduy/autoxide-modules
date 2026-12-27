//! Túi điểm của một người, và phép tính lại nó từ đầu: hàm thuần, không database, không đồng hồ.
//!
//! - **Số dư chỉ tuỳ vào DỮ KIỆN, không tuỳ đường đi.** Mỗi khi một việc cũ đổi (trả hàng, huỷ, đảo tiền), [`replay`] đi lại mọi việc theo thứ tự thời gian với con số của hôm nay, như thể món đã trả
//!   chưa từng được mua. Trả A rồi huỷ X, hay huỷ X rồi trả A, đều ra một số dư; không cần nhớ "phần này đã đòi", "phần kia đã bỏ qua".
//! - **Việc mới thì làm thẳng** trên túi đang có, bằng chính các phép của [`Purse`]: việc mới là việc cuối cùng, nên đi lại từ đầu cũng ra như vậy. Test so hai bên sau mọi kịch bản.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::entity::never;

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
    /// Nợ được trả bằng điểm nhỏ hơn: phần tiền đã trả mà chưa đủ một điểm của ngăn này. Ngăn không có điểm nào mà số này âm: nợ lẻ, không đáng một điểm ([`Purse::settle`]).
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

/// Số tiền lẻ, luôn nhỏ hơn giá trị của vài điểm.
fn small(money: i128) -> i64 {
    i64::try_from(money).unwrap_or(0)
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
        // Lấy điểm khỏi ngăn đang có điểm là tiêu, không phải nợ.
        let spends = points < 0;
        self.gather(Held { slot: slot.clone(), points, credit_minor: 0 }, spends);
    }

    /// Điểm và nợ cùng ngăn thì đứng riêng, chờ [`Self::settle`] bù: mọi lần trả nợ đi chung một đường, để nợ lẻ không bị quên. `spends`: trừ thẳng vào điểm đang có.
    fn gather(&mut self, one: Held, spends: bool) {
        let apart = |own: &Held| {
            own.points < 0 && one.points > 0 || !spends && own.points > 0 && one.points < 0
        };
        match self.held.iter_mut().find(|own| own.slot == one.slot && !apart(own)) {
            Some(own) => {
                own.points += one.points;
                own.credit_minor += one.credit_minor;
            }
            None => self.held.push(one),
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
            self.gather(one, false);
        }
        self.closed.extend(other.closed);
        self.lost.expired += other.lost.expired;
        self.lost.forfeited += other.lost.forfeited;
        self.lost.converted += other.lost.converted;
        self.settle();
    }

    /// Lấy điểm đang có bù vào nợ, từng tiền tệ, tính theo TIỀN: mọi món nợ gộp lại, nên nhiều món nhỏ không khoá được số điểm lớn. Vì vậy nợ và điểm cùng tiền tệ không bao giờ cùng tồn tại.
    /// Sau đó điểm nằm ở lần tham gia đã hết thì mất.
    ///
    /// Bù xong mà còn điểm thì phần nợ lẻ, không đáng một điểm, được nhớ ở một ngăn riêng không có điểm: nó không khoá điểm, không ăn vào điểm có sau, chỉ cộng vào món nợ SAU. Bỏ luôn thì ai chia một món nợ lớn thành
    /// nhiều món dưới một điểm sẽ khỏi trả đồng nào.
    fn settle(&mut self) {
        let currencies: BTreeSet<String> =
            self.held.iter().map(|one| one.slot.currency.clone()).collect();
        for currency in currencies {
            self.settle_currency(&currency);
        }
        for at in 0..self.held.len() {
            let one = &mut self.held[at];
            if one.points > 0 && self.closed.contains(&one.slot.era) {
                let gone = std::mem::take(&mut one.points);
                self.lost.forfeited -= gone;
                let (money, currency) =
                    (worth(gone, one.slot.value_minor), one.slot.currency.clone());
                // Điểm mất ở đây trả nợ lẻ trước: ai rời thì không còn khoản nào chờ đòi nhỏ hơn thứ vừa mất.
                let rests = self.held.iter_mut();
                let mut rests = rests.filter(|one| {
                    one.points == 0 && one.credit_minor < 0 && one.slot.currency == currency
                });
                if let Some(rest) = rests.next() {
                    rest.credit_minor = small((i128::from(rest.credit_minor) + money).min(0));
                }
            }
        }
        self.tidy();
    }

    fn settle_currency(&mut self, currency: &str) {
        let of = |held: &[Held], wanted: fn(i64) -> bool| -> Vec<usize> {
            let own = held.iter().enumerate();
            let own = own.filter(|(_, one)| one.slot.currency == currency && wanted(one.points));
            own.map(|(at, _)| at).collect()
        };
        // Phần lẻ còn lại của những lần bù trước; âm: khách đã trả dư chừng đó.
        let mut rest = 0_i128;
        for at in of(&self.held, |points| points >= 0) {
            rest -= i128::from(std::mem::take(&mut self.held[at].credit_minor));
        }
        let mut debts = of(&self.held, |points| points < 0);
        if !debts.is_empty() {
            let order = |at: &usize| {
                let slot = &self.held[*at].slot;
                (slot.expires_on, slot.value_minor, slot.era)
            };
            debts.sort_by_key(order);
            let mut held = of(&self.held, |points| points > 0);
            // Điểm của lần tham gia trước đằng nào cũng mất nên trả nợ trước; rồi tới điểm sắp hết hạn.
            held.sort_by_key(|at| (!self.closed.contains(&self.held[*at].slot.era), order(at)));
            let owed = |one: &Held| {
                worth(-one.points, one.slot.value_minor) - i128::from(one.credit_minor)
            };
            let total = rest + debts.iter().map(|at| owed(&self.held[*at])).sum::<i128>();
            let (mut paid, mut spare) = (0_i128, false);
            for at in held {
                let one = &mut self.held[at];
                let value = one.slot.value_minor;
                let due = (total - paid).max(0);
                let mut pay = one.points.min(whole(due, value));
                if self.closed.contains(&one.slot.era) {
                    // Đằng nào cũng mất: trả cả phần nợ chưa tới một điểm của ngăn này.
                    pay += i64::from(pay < one.points && worth(pay, value) < due);
                } else {
                    spare |= pay < one.points;
                }
                paid += worth(pay, value).min(due);
                one.points -= pay;
                self.lost.converted -= pay;
            }
            let left = total - paid;
            // Khách còn điểm, hay đã trả đủ: hết nợ, chỉ nhớ phần lẻ.
            let clear = spare || left <= 0;
            let mut money = paid + (-rest).max(0);
            for at in debts {
                let one = &mut self.held[at];
                let part = money.min(owed(one));
                money -= part;
                let had = part + i128::from(one.credit_minor);
                let covered = whole(had, one.slot.value_minor).min(-one.points);
                let covered = if clear { -one.points } else { covered };
                let over = had - worth(covered, one.slot.value_minor);
                one.points += covered;
                // Còn nợ thì phần lẻ đã trả vẫn được nhớ.
                one.credit_minor = if one.points < 0 { small(over) } else { 0 };
                self.lost.converted += covered;
            }
            rest = if clear { left } else { rest.max(0) - money };
        }
        if rest != 0 {
            let slot = Slot {
                era: Uuid::nil(),
                value_minor: 0,
                currency: currency.to_owned(),
                expires_on: never(),
            };
            self.put(&slot, 0);
            let own = self.held.iter_mut().filter(|one| one.slot == slot);
            own.for_each(|one| one.credit_minor = -small(rest));
        }
    }

    fn tidy(&mut self) {
        self.held.retain(|one| one.points != 0 || one.credit_minor != 0);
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
    /// Chỉ để xếp thứ tự.
    pub at: Timestamp,
    /// Ngày đã dùng để bỏ điểm quá hạn khi việc này xảy ra. Không suy từ `at`: lệnh có thể lấy ngày rồi chờ khoá qua nửa đêm, và `at` bị đẩy lên khi đồng hồ hai máy chủ lệch nhau.
    pub day: Date,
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
    for Event { day, line, what, .. } in events {
        let mut root = line;
        while let Some(next) = joined.get(&root) {
            root = *next;
        }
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

    fn event(hours: i64, line: Uuid, what: What) -> Event {
        Event { at: at(hours), day: crate::law::day_of(at(hours)), line, what }
    }

    fn moves(hours: i64, line: Uuid, slot: Slot, points: i64) -> Event {
        event(hours, line, What::Move(vec![(slot, points)]))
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
        // Nợ 99 điểm × 10 đ và 9 điểm × 100 đ = 1.890 đ; có 5 điểm × 1.000 đ: lấy 1, nhớ 890 đ.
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
    fn no_le_khong_khoa_diem_nhung_cong_vao_no_sau() {
        let have = [moves(0, ADA, far(1, 1_000), 5)];
        let owe = |hour: i64| moves(hour, ADA, far(1, 100), -4);
        let after = |owed: i64| {
            let events = have.iter().cloned().chain((1..=owed).map(owe)).collect();
            replay(events, day(2026, 8, 25))
        };
        // 400 đ, 800 đ, rồi 1.200 đ: tới lần thứ ba mới đủ một điểm.
        assert_eq!([1, 2, 3, 5].map(|owed| after(owed).balance()), [5, 5, 4, 3]);
        // Hết điểm rồi mà chỉ còn nợ lẻ thì không phải là đang nợ, và điểm có sau nguyên vẹn.
        let mut purse = after(2);
        purse.add(&far(1, 1_000), -5);
        assert_eq!((purse.balance(), purse.held.len()), (0, 1));
        purse.add(&far(1, 10), 60);
        assert_eq!(purse.balance(), 60);
        // Nợ 100 đ nữa là 900 đ: 60 điểm × 10 đ trả hết 600 đ, còn nợ thì vẫn là nợ.
        purse.add(&far(1, 100), -1);
        assert_eq!(purse.balance(), 0);
        purse.add(&far(1, 100), -4);
        purse.add(&far(1, 100), 6);
        assert_eq!((purse.balance(), purse.held.len()), (0, 1));
        purse.add(&far(1, 100), 6);
        assert_eq!(purse.balance(), 6);
    }

    /// Tiền không tự sinh, không tự mất: điểm vào trừ điểm ra (tính theo tiền) luôn bằng điểm còn, trừ nợ, trừ nợ lẻ.
    #[test]
    fn tien_luon_can() {
        let mut seed = 7_u64;
        let mut next = |below: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963);
            i64::try_from(seed >> 33).unwrap() % below
        };
        for _ in 0..3_000 {
            let (mut purse, mut money) = (Purse::default(), 0_i128);
            for _ in 0..30 {
                let value = [1, 7, 10, 100, 1_000, 10_000][usize::try_from(next(6)).unwrap()];
                let points = next(41) - 20;
                money += worth(points, value);
                purse.add(&far(1, value), points);
                let kept = |one: &Held| {
                    worth(one.points, one.slot.value_minor) + i128::from(one.credit_minor)
                };
                assert_eq!(purse.held.iter().map(kept).sum::<i128>(), money);
                let some = purse.held.iter().any(|one| one.points > 0);
                assert!(!some || purse.held.iter().all(|one| one.points >= 0));
                // Nợ lẻ không bao giờ tới một điểm lớn nhất.
                let rest = purse.held.iter().filter(|one| one.points == 0);
                assert!(rest.map(|one| -one.credit_minor).sum::<i64>() < 10_000);
                assert!(purse.held.iter().filter(|one| one.points == 0).count() <= 1);
            }
        }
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
        let close = |hours: i64| event(hours, ADA, What::Close(Uuid::from_u128(1)));
        assert_eq!(balance(vec![moves(0, ADA, far(1, 100), 50), close(1)]), 0);
        let debt = vec![moves(0, ADA, far(1, 100), -50), close(1), moves(2, ADA, far(2, 100), 80)];
        assert_eq!(balance(debt), 30);
        // Điểm về lần tham gia đã hết: không về.
        let late = vec![close(1), moves(2, ADA, far(2, 100), 80), moves(3, ADA, far(1, 100), 5)];
        assert_eq!(balance(late), 80);
    }

    /// Điểm về một lần tham gia đã hết đằng nào cũng mất, nên nó trả nợ trước, kể cả khi món nợ chưa tới một điểm của nó.
    #[test]
    fn diem_lon_ve_lan_da_het_van_tra_no() {
        let close = event(1, ADA, What::Close(Uuid::from_u128(1)));
        let events =
            vec![moves(0, ADA, far(1, 100), -99), close.clone(), moves(2, ADA, far(1, 10_000), 1)];
        assert_eq!(replay(events, day(2026, 8, 25)).held, []);
        // Trả được một phần thì phần còn lại vẫn là nợ, không thành nợ lẻ.
        let events =
            vec![moves(0, ADA, far(1, 100), -250), close, moves(2, ADA, far(1, 10_000), 1)];
        assert_eq!(balance(events), -150);
    }

    /// Rời thì điểm mất, nhưng điểm mất đó trả nợ lẻ trước.
    #[test]
    fn roi_thi_het_no_le() {
        let close = |points: i64| {
            let have = moves(0, ADA, far(1, 1_000), points);
            let gone = event(3, ADA, What::Close(Uuid::from_u128(1)));
            replay(vec![have, moves(1, ADA, far(1, 100), -4), gone], day(2026, 8, 25))
        };
        assert_eq!((close(5).held, close(5).lost.forfeited), (vec![], -5));
    }

    /// Bên có điểm còn nhớ 890 đ nợ lẻ, bên kia nợ 2 điểm cùng ngăn: gộp là 2.890 đ, nợ nào vào hồ sơ nào trước cũng vậy.
    #[test]
    fn gop_ho_so_mang_ca_no_le() {
        let rich = |who| {
            vec![
                moves(0, who, far(1, 10), -89),
                moves(1, who, far(1, 1_000), 1),
                moves(2, who, far(1, 1_000), 4),
            ]
        };
        let join = |from, to| event(72, from, What::Join(to));
        for (from, to) in [(ADA, BOB), (BOB, ADA)] {
            let owes = moves(3, BOB, far(1, 1_000), -2);
            let events = [rich(ADA), vec![owes, join(from, to)]].concat();
            let purse = replay(events, day(2026, 8, 25));
            let rest: i64 = purse.held.iter().map(|one| one.credit_minor).sum();
            assert_eq!((purse.balance(), rest), (3, -890), "{purse:?}");
            // 110 đ nợ nữa là tròn một điểm.
            let mut purse = purse;
            purse.add(&far(1, 10), -11);
            assert_eq!((purse.balance(), purse.held.len()), (2, 1));
        }
    }

    /// Trước khi gộp, điểm của người này không bù nợ của người kia.
    #[test]
    fn gop_ho_so_tu_luc_gop() {
        let soon = slot(1, 100, day(2026, 8, 21));
        let join = event(72, BOB, What::Join(ADA));
        let events = vec![moves(0, ADA, soon, 50), moves(0, BOB, far(2, 100), -50), join];
        assert_eq!(balance(events.clone()), -50);
        let after = [events, vec![moves(80, BOB, far(1, 100), 70)]].concat();
        assert_eq!(balance(after), 20);
    }
}
