//! Sinh số cho test thuộc tính. Tự viết (SplitMix64) thay vì thêm thư viện: chỉ cần số nguyên trong một khoảng và hay rơi vào
//! biên. Hạt giống cố định nên lần nào cũng chạy đúng các ca đó; ca hỏng in ra số thứ tự và số vào.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

pub(super) struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    /// Một số trong `low..=high`. Cứ bốn lần thì một lần là biên hay sát biên; số còn lại rải đều theo ĐỘ LỚN, vì rải đều theo
    /// giá trị thì gần như không bao giờ ra số nhỏ, chỗ làm tròn hay sai nhất.
    pub(super) fn between(&mut self, low: i64, high: i64) -> i64 {
        let clamp = |value: i128| value.clamp(i128::from(low), i128::from(high)) as i64;
        let pick = self.next();
        if pick.is_multiple_of(4) {
            let edges = [
                i128::from(low),
                i128::from(high),
                0,
                1,
                -1,
                i128::from(low) + 1,
                i128::from(high) - 1,
            ];
            return clamp(edges[(self.next() % 7) as usize]);
        }
        let magnitude = i128::from(self.next() >> (self.next() % 64));
        let value = if pick.is_multiple_of(2) { magnitude } else { -magnitude };
        if value < i128::from(low) || value > i128::from(high) {
            let span = (i128::from(high) - i128::from(low) + 1) as u128;
            return (i128::from(low) + (u128::from(self.next()) % span) as i128) as i64;
        }
        clamp(value)
    }

    pub(super) fn one_of<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[(self.next() % choices.len() as u64) as usize]
    }

    pub(super) fn shuffle<T>(&mut self, items: &mut [T]) {
        for index in (1..items.len()).rev() {
            items.swap(index, (self.next() % (index as u64 + 1)) as usize);
        }
    }
}

/// Chạy `check` với 20.000 bộ số.
pub(super) fn cases(check: impl Fn(&mut Random)) {
    for seed in 0..20_000 {
        if let Err(failure) = catch_unwind(AssertUnwindSafe(|| check(&mut Random(seed)))) {
            eprintln!("ca số {seed} hỏng");
            resume_unwind(failure);
        }
    }
}
