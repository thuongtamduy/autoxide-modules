//! Chọn bộ khuyến mại trên tiền hàng khi có những khoản loại trừ nhau.
//!
//! Bộ được phép: mỗi nhóm loại trừ nhiều nhất một, số mã không quá mức của cửa hàng, và chương trình "không dùng chung" thì đứng một mình. Lấy bộ mà người mua được giảm nhiều nhất, tính trên
//! số giảm THẬT khi xếp chồng, không phải giá trị của từng cái khi đứng một mình: khoản thắng bạn cùng nhóm rồi lại không còn gì để giảm thì người mua mất cả hai.
//!
//! Ít chương trình (cửa hàng thường ngày) thì xét HẾT mọi bộ được phép, nên kết quả đúng là bộ lợi nhất, và thêm một khuyến mại không bao giờ làm ai được giảm ít hơn. Nhiều hơn thì tìm gần đúng:
//! bắt đầu từ bộ theo giá trị đứng một mình, rồi thử đổi từng khoản, lợi hơn thì giữ, tới khi không đổi được gì nữa. Bằng nhau thì giữ bộ có trước, nên kết quả không đổi giữa hai lần hỏi.

use std::cmp::Reverse;

use autoxide_kernel::error::Error;

use super::{Basket, Rule, State, Step, stack, total_of};

/// Công tìm nhiều nhất cho mỗi giỏ, chừng vài chục mili giây. Quá mức thì tìm gần đúng, và dừng ở bộ tốt nhất đã thấy.
pub(crate) const MOST_WORK: usize = 300_000;
/// Phần công của một lần áp một chương trình mà giỏ nhỏ tới đâu cũng tốn, tính bằng số dòng.
const EACH: usize = 8;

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

    // Sắp ổn định: bằng tiền thì giữ thứ tự áp dụng.
    let mut by_value = together.clone();
    by_value.sort_by_key(|(_, value)| Reverse(*value));
    let by_value: Vec<usize> = by_value.into_iter().map(|(at, _)| at).collect();
    let mut order = by_value.clone();
    order.sort_by_key(|at| rules[*at].order());
    let search = Search { basket, rules, order, by_value };

    let chosen = search.completed(Vec::new(), None);
    let steps = stack(basket, rules, &chosen, start)?;
    let total = total_of(basket, &steps)?;
    let mut found = Found { chosen, total };
    match search.effort(0, &mut Vec::new(), basket.work) {
        Some(_) => search.all(0, &mut Vec::new(), (start, 0), &mut found)?,
        None => search.near(start, &mut found)?,
    }
    let Found { chosen, mut total } = found;
    // Bằng nhau thì bộ dùng chung thắng; giữa các chương trình đứng riêng thì cái có trước.
    let mut single = None;
    for (at, value) in alone {
        if value > total {
            (single, total) = (Some(at), value);
        }
    }
    match single {
        Some(at) => stack(basket, rules, &[at], start),
        None => stack(basket, rules, &chosen, start),
    }
}

/// Bộ tốt nhất đã thấy.
struct Found {
    /// Theo thứ tự áp dụng.
    chosen: Vec<usize>,
    total: i64,
}

/// Các chương trình dùng chung được.
struct Search<'a> {
    basket: &'a Basket,
    rules: &'a [Rule],
    /// Theo thứ tự áp dụng.
    order: Vec<usize>,
    /// Theo giá trị đứng một mình, lớn trước.
    by_value: Vec<usize>,
}

impl Search<'_> {
    fn fits(&self, chosen: &[usize], at: usize) -> bool {
        rivals(self.basket, self.rules, chosen, at).is_empty()
    }

    /// Công để xét hết: mỗi lần áp một chương trình, và mỗi lần bỏ qua nó; `None`: quá `most`.
    fn effort(&self, next: usize, chosen: &mut Vec<usize>, most: usize) -> Option<usize> {
        let Some(at) = self.order.get(next).copied() else { return Some(0) };
        let mut work = 1;
        if self.fits(chosen, at) {
            work += self.basket.items.len() + EACH;
            let most = most.checked_sub(work)?;
            chosen.push(at);
            let with = self.effort(next + 1, chosen, most);
            chosen.pop();
            work += with?;
        }
        Some(work + self.effort(next + 1, chosen, most.checked_sub(work)?)?)
    }

    /// Mọi bộ được phép gồm `chosen` (đã trừ `sum`, còn lại `state`) và một phần của các chương trình từ `next`. Hai bộ giống nhau ở phần đầu thì phần đó chỉ tính một lần.
    fn all(
        &self,
        next: usize,
        chosen: &mut Vec<usize>,
        (state, sum): (&State, i64),
        found: &mut Found,
    ) -> Result<(), Error> {
        let Some(at) = self.order.get(next).copied() else {
            if sum > found.total {
                *found = Found { chosen: chosen.clone(), total: sum };
            }
            return Ok(());
        };
        // Không giảm được gì thì có nó hay không cũng như nhau.
        if self.fits(chosen, at)
            && let Ok(cut) = super::apply::one(self.basket, &self.rules[at], state)?
        {
            let mut after = state.clone();
            after.take(self.basket, &self.rules[at], &cut)?;
            let sum = crate::sums::add(self.basket.currency, [sum, cut.amount])?;
            chosen.push(at);
            self.all(next + 1, chosen, (&after, sum), found)?;
            chosen.pop();
        }
        self.all(next + 1, chosen, (state, sum), found)
    }

    /// Đổi từng khoản một, lợi hơn thì giữ.
    fn near(&self, start: &State, found: &mut Found) -> Result<(), Error> {
        let (mut work, mut better) = (0, true);
        while better {
            better = false;
            for at in &self.order {
                for other in self.changes(&found.chosen, *at) {
                    if work >= self.basket.work {
                        return Ok(());
                    }
                    work += other.len().max(1) * (self.basket.items.len() + EACH);
                    let tried = stack(self.basket, self.rules, &other, start)?;
                    let total = total_of(self.basket, &tried)?;
                    if total > found.total {
                        (*found, better) = (Found { chosen: other, total }, true);
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// Các bộ khác `chosen` ở đúng khoản `at`: đang có thì bỏ ra, chưa có thì cho vào và bỏ những khoản nó loại trừ. Mỗi bộ hai dạng: chỉ đổi chừng đó, và thêm mọi khoản nay có chỗ.
    fn changes(&self, chosen: &[usize], at: usize) -> Vec<Vec<usize>> {
        let without = |out: &[usize]| {
            chosen.iter().copied().filter(|one| !out.contains(one)).collect::<Vec<_>>()
        };
        let (ways, never) = if chosen.contains(&at) {
            (vec![without(&[at])], Some(at))
        } else {
            let mut ways = rivals(self.basket, self.rules, chosen, at);
            if ways.is_empty() {
                ways.push(Vec::new());
            }
            let with = |out: &Vec<usize>| without(out).into_iter().chain([at]).collect();
            (ways.iter().map(with).collect(), None)
        };
        let mut all = Vec::with_capacity(ways.len() * 2);
        for way in ways {
            let more = self.completed(way.clone(), never);
            let way = self.ordered(way);
            if more != way {
                all.push(more);
            }
            all.push(way);
        }
        all
    }

    /// `chosen` cùng mọi khoản còn cho vào được, lớn trước, trừ `never`.
    fn completed(&self, mut chosen: Vec<usize>, never: Option<usize>) -> Vec<usize> {
        for at in self.by_value.iter().copied().filter(|at| Some(*at) != never) {
            if !chosen.contains(&at) && self.fits(&chosen, at) {
                chosen.push(at);
            }
        }
        self.ordered(chosen)
    }

    fn ordered(&self, mut chosen: Vec<usize>) -> Vec<usize> {
        chosen.sort_by_key(|at| self.rules[*at].order());
        chosen
    }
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
