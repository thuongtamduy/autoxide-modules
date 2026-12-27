//! Chọn bộ khuyến mại trên tiền hàng khi có những khoản loại trừ nhau.
//!
//! Bộ được phép: mỗi nhóm loại trừ nhiều nhất một, số mã không quá mức của cửa hàng, và chương trình "không dùng chung" thì đứng một mình. Lấy bộ mà người mua được giảm nhiều nhất, tính trên
//! số giảm THẬT khi xếp chồng, không phải giá trị của từng cái khi đứng một mình: khoản thắng bạn cùng nhóm rồi lại không còn gì để giảm thì người mua mất cả hai.
//!
//! Ít chương trình (cửa hàng thường ngày) thì xét HẾT mọi bộ được phép, nên kết quả đúng là bộ lợi nhất, và thêm một khuyến mại không bao giờ làm ai được giảm ít hơn. Nhiều hơn thì tìm gần đúng: bắt đầu từ bộ theo giá trị đứng một mình, rồi thử đổi từng khoản bị loại vào, bỏ từng khoản đang có ra, lợi hơn thì giữ, tới khi không đổi được gì nữa. Bằng nhau thì giữ bộ có trước, nên kết quả
//! không đổi giữa hai lần hỏi.

use std::cmp::Reverse;

use autoxide_kernel::error::Error;

use super::{Basket, Rule, State, Step, stack, total_of};

/// Công tìm nhiều nhất cho mỗi giỏ, đếm bằng (số chương trình × số dòng) của mọi lần thử. Quá mức thì dừng ở bộ tốt nhất đã thấy.
const MOST_WORK: usize = 100_000;

/// `open`: chương trình dùng được, đúng thứ tự áp dụng, cùng giá trị khi đứng một mình. Trả các bước của bộ được chọn; chương trình ngoài bộ thì vắng mặt.
pub(super) fn best(
    basket: &Basket,
    rules: &[Rule],
    open: &[(usize, i64)],
    start: &State,
) -> Result<Vec<Step>, Error> {
    // Không cho dùng mã nào thì mã không dùng chung cũng thế.
    let open = open.iter().copied();
    let open = open.filter(|(at, _)| basket.max_codes > 0 || rules[*at].code.is_none());
    let (alone, together): (Vec<_>, Vec<_>) = open.partition(|(at, _)| rules[*at].exclusive);

    let mut by_value = together.clone();
    // Sắp ổn định: bằng tiền thì giữ thứ tự áp dụng.
    by_value.sort_by_key(|(_, value)| Reverse(*value));
    let mut chosen: Vec<usize> = Vec::new();
    for (at, _) in by_value {
        if rivals(basket, rules, &chosen, at).is_empty() {
            chosen.push(at);
        }
    }
    let rank = |at: &usize| rules[*at].order();
    chosen.sort_by_key(rank);
    let mut steps = stack(basket, rules, &chosen, start)?;
    let mut total = total_of(basket, &steps)?;
    let lines = basket.items.len().max(1);
    let count = together.len();
    let sets = u32::try_from(count).ok().and_then(|count| 1_usize.checked_shl(count));
    // Đếm trước công xét hết: mỗi chương trình có mặt trong một nửa số bộ.
    let whole = sets.and_then(|sets| sets.checked_mul((count * lines).div_ceil(2)));
    let all = sets.filter(|_| whole.is_some_and(|work| work <= MOST_WORK));
    for set in 0..all.unwrap_or(0) {
        let has = |at: &usize| set & (1 << at) != 0;
        let mut other = Vec::with_capacity(count);
        for (at, _) in (0..count).filter(has).map(|at| together[at]) {
            if !rivals(basket, rules, &other, at).is_empty() {
                other.clear();
                break;
            }
            other.push(at);
        }
        if other.is_empty() {
            continue;
        }
        other.sort_by_key(rank);
        let tried = stack(basket, rules, &other, start)?;
        let sum = total_of(basket, &tried)?;
        if sum > total {
            (steps, total) = (tried, sum);
        }
    }
    let (mut work, mut better) = (0, all.is_none());
    while better && work < MOST_WORK {
        better = false;
        for (at, _) in &together {
            for mut other in changes(basket, rules, &chosen, *at) {
                work += other.len().max(1) * basket.items.len();
                other.sort_by_key(rank);
                let tried = stack(basket, rules, &other, start)?;
                let sum = total_of(basket, &tried)?;
                if sum > total {
                    (chosen, steps, total, better) = (other, tried, sum, true);
                    break;
                }
            }
            if work >= MOST_WORK {
                break;
            }
        }
    }
    // Bằng nhau thì bộ dùng chung thắng; giữa các chương trình đứng riêng thì cái có trước.
    let mut single = None;
    for (at, value) in alone {
        if value > total {
            (single, total) = (Some(at), value);
        }
    }
    match single {
        Some(at) => stack(basket, rules, &[at], start),
        None => Ok(steps),
    }
}

/// Các bộ khác `chosen` ở đúng khoản `at`: đang có thì bỏ ra, chưa có thì cho vào và bỏ những khoản nó loại trừ.
fn changes(basket: &Basket, rules: &[Rule], chosen: &[usize], at: usize) -> Vec<Vec<usize>> {
    let without =
        |out: &[usize]| chosen.iter().copied().filter(|one| !out.contains(one)).collect::<Vec<_>>();
    if chosen.contains(&at) {
        return vec![without(&[at])];
    }
    let mut ways = rivals(basket, rules, chosen, at);
    if ways.is_empty() {
        ways.push(Vec::new());
    }
    ways.iter().map(|out| without(out).into_iter().chain([at]).collect()).collect()
}

/// Muốn thêm `at` vào `chosen` thì phải bỏ những khoản nào: mỗi phần tử là một cách. Rỗng: thêm được ngay.
fn rivals(basket: &Basket, rules: &[Rule], chosen: &[usize], at: usize) -> Vec<Vec<usize>> {
    let group = &rules[at].group;
    let same = |one: &usize| group.is_some() && rules[*one].group == *group;
    let mates: Vec<usize> = chosen.iter().copied().filter(same).collect();
    let coded = |one: &usize| rules[*one].code.is_some() && !mates.contains(one);
    let codes: Vec<usize> = chosen.iter().copied().filter(coded).collect();
    if rules[at].code.is_some() && codes.len() >= basket.max_codes {
        let with = |code: usize| mates.iter().copied().chain([code]).collect();
        return codes.into_iter().map(with).collect();
    }
    if mates.is_empty() { Vec::new() } else { vec![mates] }
}
