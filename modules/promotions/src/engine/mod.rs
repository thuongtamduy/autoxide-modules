//! Tính khuyến mại cho một giỏ hàng: hàm thuần, không database, không đồng hồ, nên cùng đầu vào luôn ra cùng kết quả. Mọi phép tính tiền gọi `modules_money`.
//!
//! **Thứ tự:** (1) khuyến mại trên dòng / nhóm hàng, (2) trên cả đơn, (3) phí giao. Trong một bước: `priority` nhỏ trước, rồi chương trình lập trước. Mỗi khoản tính trên số CÒN LẠI
//! sau khoản trước.
//!
//! **Loại trừ nhau:** cùng nhóm loại trừ thì chỉ khoản lợi nhất cho người mua; chương trình "không dùng chung" được so với cả bộ dùng chung, bên nào lợi hơn thì lấy. Mã gõ quá số cho
//! phép thì giữ những mã lợi nhất. Bằng nhau thì theo thứ tự ở trên.
//!
//! **Trần**, theo thứ tự: trần của chương trình, trần của cả đơn, rồi trần của luật trên từng dòng (`law.rs`). Trần của luật áp cuối nên không gì vượt qua nó được.
//!
//! Dòng hàng xếp theo ID biến thể trước khi tính ([`Basket::new`]): thứ tự bỏ vào giỏ không đổi được một đồng nào.

mod apply;
pub(crate) mod explain;
mod shipping;

use std::cmp::Reverse;
use std::collections::BTreeSet;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use modules_money::{Policy, TaxTreatment};
use uuid::Uuid;

pub(crate) use shipping::shipping;

/// Một dòng của giỏ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    pub variant_id: Uuid,
    pub product_id: Uuid,
    pub quantity: i64,
    /// Giá cả dòng người mua phải trả khi chưa có khuyến mại nào ở đây, đã gồm thuế.
    pub amount: i64,
    /// Giá cả dòng ngay trước mọi đợt giảm đang chạy: trần của luật tính trên số này. Không bao giờ dưới `amount`.
    pub normal: i64,
    pub from_price_list: bool,
    pub tax: TaxTreatment,
    /// ID biến thể, sản phẩm, thương hiệu, mọi danh mục (cả danh mục trên): thứ chương trình nhắm tới.
    pub tags: BTreeSet<Uuid>,
    /// `false`: luật không cho khuyến mại hàng này.
    pub promotable: bool,
}

/// Giỏ hàng, dòng xếp theo ID biến thể.
#[derive(Debug, Clone)]
pub(crate) struct Basket {
    pub currency: Currency,
    pub policy: Policy,
    pub items: Vec<Item>,
    /// Trần giảm của cả đơn, theo phần vạn tiền hàng; `None`: cửa hàng không đặt.
    pub order_cap: Option<i32>,
    /// Số mã giảm tiền hàng dùng chung được trong một đơn.
    pub max_codes: usize,
    /// `positions[i]`: dòng `items[i]` đứng thứ mấy trong giỏ của bên gọi.
    pub positions: Vec<usize>,
}

impl Basket {
    pub(crate) fn new(currency: Currency, policy: Policy, items: Vec<Item>) -> Basket {
        let mut numbered: Vec<(usize, Item)> = items.into_iter().enumerate().collect();
        numbered.sort_by_key(|(_, item)| item.variant_id);
        let (positions, items) = numbered.into_iter().unzip();
        Basket { currency, policy, items, order_cap: None, max_codes: usize::MAX, positions }
    }
}

/// Giảm thế nào. Phần trăm theo phần vạn: 1000 là 10%.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Benefit {
    /// Trên tổng các dòng được áp dụng.
    Percent(i32),
    /// Một lần cho cả đơn, chia xuống các dòng được áp dụng.
    Amount(i64),
    /// Trên từng món.
    AmountEach(i64),
    /// Cứ mua `buy` món thì `get` món được giảm `percent`.
    BuyGet {
        buy: i64,
        get: i64,
        percent: i32,
        max_sets: Option<i64>,
    },
    Tiers {
        by: CountBy,
        steps: Vec<Tier>,
    },
    /// Phần trăm phí giao.
    ShippingPercent(i32),
    ShippingAmount(i64),
}

impl Benefit {
    pub(crate) fn is_on_shipping(&self) -> bool {
        matches!(self, Benefit::ShippingPercent(_) | Benefit::ShippingAmount(_))
    }
}

/// Đếm số lượng để biết tới bậc nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CountBy {
    Variant,
    /// Mọi biến thể của một sản phẩm cộng lại.
    Product,
    /// Mọi hàng được áp dụng cộng lại.
    All,
}

/// Từ `from` món trở lên.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tier {
    pub from: i64,
    pub price: TierPrice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TierPrice {
    Percent(i32),
    /// Giá mỗi món.
    Each(i64),
}

/// Một chương trình như phép tính thấy nó: điều kiện về người mua, lượt còn lại đã xét xong ([`Rule::closed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rule {
    pub id: Uuid,
    pub title: String,
    pub title_en: Option<String>,
    pub benefit: Benefit,
    /// Trừ nhiều nhất chừng này mỗi đơn.
    pub cap: Option<i64>,
    /// Rỗng: mọi hàng.
    pub include: BTreeSet<Uuid>,
    pub exclude: BTreeSet<Uuid>,
    /// Hàng được tặng; rỗng: tặng trong chính các hàng áp dụng.
    pub gifts: BTreeSet<Uuid>,
    /// Tiền của các dòng áp dụng, trước khuyến mại, phải tới chừng này.
    pub min_amount: i64,
    pub min_quantity: i64,
    pub priority: i32,
    pub exclusive: bool,
    pub group: Option<String>,
    pub with_price_lists: bool,
    /// Mã người mua gõ để có chương trình này; `None`: tự áp dụng.
    pub code: Option<String>,
    /// Dòng của mã đó.
    pub code_id: Option<Uuid>,
    /// Còn được giảm chừng này tiền trong cả chương trình.
    pub budget_left: Option<i64>,
    /// Trần của luật, theo phần vạn giá trước khuyến mại: của từng dòng với giảm giá, của hàng phải mua với quà và phí giao. `None`: không có trần.
    pub legal_cap: Option<i32>,
    /// `false`: vượt trần của luật thì chỉ ghi lại, không hạ xuống.
    pub enforce: bool,
    /// Người mua này không được dùng, hay đã hết lượt.
    pub closed: Option<Reason>,
}

impl Rule {
    /// Nhắm vào một phần hàng thì tính trước chương trình của cả đơn.
    fn is_on_lines(&self) -> bool {
        !self.include.is_empty()
            || matches!(
                self.benefit,
                Benefit::AmountEach(_) | Benefit::BuyGet { .. } | Benefit::Tiers { .. }
            )
    }

    fn order(&self) -> (bool, i32, Uuid) {
        (!self.is_on_lines(), self.priority, self.id)
    }

    /// Luật và cửa hàng cho phép áp vào dòng này.
    fn may_touch(&self, item: &Item) -> bool {
        item.promotable
            && (self.with_price_lists || !item.from_price_list)
            && item.tags.is_disjoint(&self.exclude)
    }

    fn covers(&self, item: &Item) -> bool {
        self.may_touch(item) && (self.include.is_empty() || !item.tags.is_disjoint(&self.include))
    }

    fn gives(&self, item: &Item) -> bool {
        self.may_touch(item) && !item.tags.is_disjoint(&self.gifts)
    }
}

/// Các dòng tính vào điều kiện của `rule`. Có hàng tặng riêng thì chính món đó không tính là hàng phải mua.
fn covered(basket: &Basket, rule: &Rule) -> Vec<usize> {
    let bought = |item: &Item| rule.covers(item) && (rule.gifts.is_empty() || !rule.gives(item));
    (0..basket.items.len()).filter(|at| bought(&basket.items[*at])).collect()
}

/// Điều kiện nào của `rule` mà giỏ này chưa đạt, chưa kể tới các khoản khác hay phí giao. Giá trị đơn tính trước mọi khuyến mại: khoản này không làm khoản kia hụt điều kiện.
pub(crate) fn needs(basket: &Basket, rule: &Rule) -> Result<Option<Reason>, Error> {
    if rule.closed.is_some() {
        return Ok(rule.closed);
    }
    let lines = covered(basket, rule);
    let items = || lines.iter().map(|at| &basket.items[*at]);
    if lines.is_empty() {
        return Ok(Some(Reason::NoGoods));
    }
    if crate::sums::add(basket.currency, items().map(|item| item.amount))? < rule.min_amount {
        return Ok(Some(Reason::BelowMinimum));
    }
    let few = items().map(|item| item.quantity).sum::<i64>() < rule.min_quantity;
    Ok(few.then_some(Reason::BuyMore))
}

/// Vì sao một chương trình không áp dụng.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    /// Không dòng nào là hàng được áp dụng.
    NoGoods,
    BelowMinimum,
    /// Chưa đủ số lượng.
    BuyMore,
    /// Đủ điều kiện nhưng món được tặng chưa có trong giỏ.
    GiftMissing,
    /// Khoản khác lợi hơn và hai khoản không dùng chung.
    NotCombined,
    /// Các khoản trước đã trừ tới trần.
    NothingLeft,
    UsedUp,
    /// Phải đăng nhập mới biết có được dùng không.
    SignIn,
    NotForBuyer,
    NotFirstOrder,
    /// Không có phí giao nào để giảm.
    NoDeliveryFee,
}

impl Reason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Reason::NoGoods => "no_goods",
            Reason::BelowMinimum => "below_minimum",
            Reason::BuyMore => "buy_more",
            Reason::GiftMissing => "gift_missing",
            Reason::NotCombined => "not_combined",
            Reason::NothingLeft => "nothing_left",
            Reason::UsedUp => "used_up",
            Reason::SignIn => "sign_in",
            Reason::NotForBuyer => "not_for_buyer",
            Reason::NotFirstOrder => "not_first_order",
            Reason::NoDeliveryFee => "no_delivery_fee",
        }
    }
}

/// Trần nào đã hạ khoản giảm xuống.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lowered {
    Program,
    Order,
    Law,
}

impl Lowered {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Lowered::Program => "program_cap",
            Lowered::Order => "order_cap",
            Lowered::Law => "legal_cap",
        }
    }
}

/// Khoản giảm đã tính.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cut {
    /// Tính trên số tiền nào.
    pub base: i64,
    pub amount: i64,
    /// Theo dòng của [`Basket::items`], mỗi dòng nhiều nhất một lần, không có dòng 0 đồng. Rỗng khi là phí giao.
    pub lines: Vec<(usize, i64)>,
    pub lowered: Vec<Lowered>,
    /// Số món được giảm, với "mua X tặng Y".
    pub free: i64,
    /// Phần vượt trần của luật khi cửa hàng chọn chỉ cảnh báo.
    pub over: i64,
}

/// Một chương trình đã xét.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Step {
    /// Vị trí trong danh sách chương trình đưa vào.
    pub rule: usize,
    pub result: Result<Cut, Reason>,
}

/// Giá trị quà `amount` của `rule` tính cho từng dòng hàng phải mua. Hạn mức quà của luật là trên MỘT đơn vị hàng, nên quà của các chương trình khác nhau trên cùng dòng phải cộng lại.
fn gift_by_line(basket: &Basket, rule: &Rule, amount: i64) -> Result<Vec<i64>, Error> {
    let mut given = vec![0; basket.items.len()];
    let lines = covered(basket, rule);
    let weights: Vec<i64> = lines.iter().map(|at| basket.items[*at].normal).collect();
    let shares = crate::sums::split(basket.currency, amount, &weights)?;
    for (at, share) in lines.into_iter().zip(shares) {
        given[at] = share;
    }
    Ok(given)
}

/// Số còn lại trong lúc tính.
#[derive(Debug, Clone)]
struct State {
    left: Vec<i64>,
    /// Quà đã tặng trên từng dòng.
    gifts: Vec<i64>,
    /// Trần của cả đơn còn chừng này.
    order_room: Option<i64>,
}

impl State {
    fn new(basket: &Basket) -> Result<State, Error> {
        let currency = basket.currency;
        let whole = crate::sums::add(currency, basket.items.iter().map(|item| item.amount))?;
        let room = basket.order_cap.map(|cap| crate::sums::at_most(currency, whole, cap));
        Ok(State {
            left: basket.items.iter().map(|item| item.amount).collect(),
            gifts: vec![0; basket.items.len()],
            order_room: room.transpose()?,
        })
    }

    fn take(&mut self, basket: &Basket, rule: &Rule, cut: &Cut) -> Result<(), Error> {
        let currency = basket.currency;
        if matches!(rule.benefit, Benefit::BuyGet { .. }) {
            for (total, own) in self.gifts.iter_mut().zip(gift_by_line(basket, rule, cut.amount)?) {
                *total = crate::sums::add(currency, [*total, own])?;
            }
        }
        for (at, off) in &cut.lines {
            self.left[*at] = crate::sums::less(currency, self.left[*at], *off)?;
        }
        if let Some(room) = &mut self.order_room {
            *room = crate::sums::less(currency, *room, cut.amount)?;
        }
        Ok(())
    }
}

/// Các bước áp dụng, đúng thứ tự, rồi tới các chương trình không áp dụng.
pub(crate) fn goods(basket: &Basket, rules: &[Rule]) -> Result<Vec<Step>, Error> {
    let mut order: Vec<usize> =
        (0..rules.len()).filter(|at| !rules[*at].benefit.is_on_shipping()).collect();
    order.sort_by_key(|at| rules[*at].order());
    let start = State::new(basket)?;
    let mut refused = Vec::new();
    // Giá trị của từng chương trình khi đứng một mình: chỉ để so các khoản loại trừ nhau.
    let mut open: Vec<(usize, i64)> = Vec::new();
    for at in order {
        match apply::one(basket, &rules[at], &start)? {
            Ok(cut) => open.push((at, cut.amount)),
            Err(reason) => refused.push(Step { rule: at, result: Err(reason) }),
        }
    }
    let mut drop = |at: usize| refused.push(Step { rule: at, result: Err(Reason::NotCombined) });

    let mut codes: Vec<(usize, i64)> =
        open.iter().copied().filter(|(at, _)| rules[*at].code.is_some()).collect();
    // Sắp ổn định: bằng tiền thì giữ thứ tự áp dụng.
    codes.sort_by_key(|(_, value)| Reverse(*value));
    for (at, _) in codes.into_iter().skip(basket.max_codes) {
        open.retain(|(one, _)| *one != at);
        drop(at);
    }
    let mut kept: Vec<(usize, i64)> = Vec::new();
    for (at, value) in open {
        let same = |(one, _): &(usize, i64)| {
            rules[at].group.is_some() && rules[*one].group == rules[at].group
        };
        match kept.iter().position(same) {
            Some(rival) if kept[rival].1 >= value => drop(at),
            Some(rival) => {
                drop(kept.remove(rival).0);
                kept.push((at, value));
            }
            None => kept.push((at, value)),
        }
    }
    let (alone, together): (Vec<_>, Vec<_>) =
        kept.into_iter().partition(|(at, _)| rules[*at].exclusive);
    let mut order: Vec<usize> = together.into_iter().map(|(at, _)| at).collect();
    order.sort_by_key(|at| rules[*at].order());
    let mut steps = stack(basket, rules, &order, start.clone())?;
    // `max_by_key` lấy cái SAU khi bằng nhau, nên đi ngược để cái đứng trước thắng.
    let best = alone.iter().rev().max_by_key(|(_, value)| *value).copied();
    let total = crate::sums::add(basket.currency, steps.iter().filter_map(amount_of))?;
    match best {
        Some((at, value)) if value > total => {
            let losers = steps.iter().filter(|step| step.result.is_ok()).map(|step| step.rule);
            losers.for_each(&mut drop);
            steps.retain(|step| step.result.is_err());
            alone.iter().map(|(one, _)| *one).filter(|one| *one != at).for_each(&mut drop);
            steps.splice(0..0, stack(basket, rules, &[at], start)?);
        }
        _ => alone.iter().map(|(at, _)| *at).for_each(&mut drop),
    }
    steps.append(&mut refused);
    // Khoản áp dụng trước, giữ thứ tự trừ; còn lại theo thứ tự cố định để câu trả lời không đổi giữa hai lần hỏi.
    steps.sort_by_key(|step| match step.result {
        Ok(_) => (false, (false, 0, Uuid::nil())),
        Err(_) => (true, rules[step.rule].order()),
    });
    Ok(steps)
}

fn amount_of(step: &Step) -> Option<i64> {
    step.result.as_ref().ok().map(|cut| cut.amount)
}

/// Trừ lần lượt các chương trình `order`.
fn stack(
    basket: &Basket,
    rules: &[Rule],
    order: &[usize],
    mut state: State,
) -> Result<Vec<Step>, Error> {
    let mut steps = Vec::with_capacity(order.len());
    for at in order {
        let result = apply::one(basket, &rules[*at], &state)?;
        if let Ok(cut) = &result {
            state.take(basket, &rules[*at], cut)?;
        }
        steps.push(Step { rule: *at, result });
    }
    Ok(steps)
}
