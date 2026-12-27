//! Tính khuyến mại cho một giỏ hàng: hàm thuần, không database, không đồng hồ, nên cùng đầu vào luôn ra cùng kết quả. Mọi phép tính tiền gọi `modules_money`.
//!
//! **Thứ tự:** (1) khuyến mại trên dòng / nhóm hàng, (2) trên cả đơn, (3) phí giao. Trong một bước: `priority` nhỏ trước, rồi chương trình lập trước. Mỗi khoản tính trên số CÒN LẠI
//! sau khoản trước.
//!
//! **Loại trừ nhau** (`choose.rs`): chỉ giữa các khoản trên tiền hàng. Phí giao đứng riêng, vì nó chỉ biết sau khi tiền hàng đã chốt: mỗi đơn nhiều nhất một khoản, dùng chung được với
//! mọi khoản trên tiền hàng.
//!
//! **Trần**, theo thứ tự: trần của chương trình, trần của cả đơn, rồi trần của luật trên từng dòng (`law.rs`). Trần của luật áp cuối nên không gì vượt qua nó được.
//!
//! Dòng hàng xếp theo ID biến thể trước khi tính ([`Basket::new`]): thứ tự bỏ vào giỏ không đổi được một đồng nào.

mod apply;
mod choose;
pub(crate) mod explain;
mod shipping;

use std::collections::BTreeSet;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use modules_money::{Policy, RoundingMode, TaxTreatment};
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

    /// Theo luật là quà (không thu tiền), không phải bán giá thấp hơn. "Mua A thì B giảm 90%" vẫn thu tiền của B, nên là giảm giá của B.
    pub(crate) fn is_gift(&self) -> bool {
        match self {
            Benefit::BuyGet { percent, .. } => *percent >= crate::sums::WHOLE,
            other => other.is_on_shipping(),
        }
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
    /// Cũng số tiền đó nhưng tính vào hạn mức của luật ở dòng nào: quà thì ở hàng phải mua, giảm giá thì ở món được giảm. Khác `lines` khi "mua X tặng Y" chia tiền trên cả bộ.
    pub counted: Vec<(usize, i64)>,
    /// Số món được tặng hẳn của từng dòng.
    pub given: Vec<(usize, i64)>,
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

/// Số còn lại trong lúc tính.
#[derive(Debug, Clone)]
struct State {
    left: Vec<i64>,
    /// Giá trước mọi đợt giảm của phần hàng mà tiền ở dòng này trả cho, và đã giảm GIÁ của nó chừng nào (kể cả đợt giảm sẵn của `catalog`, không kể quà). Hạn mức giảm giá đo trên cặp này.
    base: Vec<i64>,
    cuts: Vec<i64>,
    /// Quà đã tặng nhờ mua từng dòng. Hạn mức quà của luật là trên MỘT đơn vị hàng, nên quà của các chương trình khác nhau trên cùng dòng phải cộng lại.
    gifts: Vec<i64>,
    /// Số món của từng dòng đã được tặng hẳn.
    given: Vec<i64>,
    /// Trần của cả đơn còn chừng này.
    order_room: Option<i64>,
}

impl State {
    fn new(basket: &Basket) -> Result<State, Error> {
        let currency = basket.currency;
        let whole = crate::sums::add(currency, basket.items.iter().map(|item| item.amount))?;
        let room = basket.order_cap.map(|cap| crate::sums::at_most(currency, whole, cap));
        let cuts = basket.items.iter();
        let cuts = cuts.map(|item| crate::sums::less(currency, item.normal, item.amount));
        Ok(State {
            left: basket.items.iter().map(|item| item.amount).collect(),
            base: basket.items.iter().map(|item| item.normal).collect(),
            cuts: cuts.collect::<Result<_, _>>()?,
            gifts: vec![0; basket.items.len()],
            given: vec![0; basket.items.len()],
            order_room: room.transpose()?,
        })
    }

    /// Còn giảm giá được bao nhiêu trên dòng `at`.
    fn room(&self, basket: &Basket, at: usize, cap: i32) -> Result<i64, Error> {
        let most = crate::sums::at_most(basket.currency, self.base[at], cap)?;
        Ok(crate::sums::less(basket.currency, most, self.cuts[at])?.max(0))
    }

    fn take(&mut self, basket: &Basket, rule: &Rule, cut: &Cut) -> Result<(), Error> {
        let currency = basket.currency;
        let before = self.left.clone();
        for (at, off) in &cut.lines {
            self.left[*at] = crate::sums::less(currency, self.left[*at], *off)?;
        }
        if let Some(room) = &mut self.order_room {
            *room = crate::sums::less(currency, *room, cut.amount)?;
        }
        let gift = rule.benefit.is_gift();
        let counts = if gift { &mut self.gifts } else { &mut self.cuts };
        for (at, off) in &cut.counted {
            counts[*at] = crate::sums::add(currency, [counts[*at], *off])?;
        }
        if gift {
            self.pool(basket, rule, cut, &before)?;
        }
        Ok(())
    }

    /// Sau khi tặng: tiền còn lại của cả bộ là tiền trả cho hàng phải MUA, dù một phần nằm ở dòng món tặng. Mọi dòng của bộ vì vậy mang chung mức đã giảm của hàng phải mua, lấy dòng giảm
    /// sâu nhất. Nhờ thế tặng trước hay giảm giá trước cũng dừng ở cùng một số, và không ai giảm tiếp "món tặng" để hàng phải mua xuống dưới giá thấp nhất luật cho.
    fn pool(
        &mut self,
        basket: &Basket,
        rule: &Rule,
        cut: &Cut,
        before: &[i64],
    ) -> Result<(), Error> {
        let currency = basket.currency;
        let mut paid: BTreeSet<usize> = covered(basket, rule).into_iter().collect();
        for (at, units) in &cut.given {
            self.given[*at] += units;
            // Quà bị trần hạ xuống thì người mua vẫn trả một phần cho chính nó.
            if !cut.lowered.is_empty() {
                paid.insert(*at);
            }
        }
        // (đã giảm, còn lại) của dòng giảm sâu nhất: so hai phân số bằng nhân chéo.
        let deeper = |one: &(i64, i64), other: &(i64, i64)| {
            let cross = |a: i64, b: i64| i128::from(a) * i128::from(b);
            cross(one.0, other.1).cmp(&cross(other.0, one.1))
        };
        let depths = paid.iter().map(|at| (self.cuts[*at], before[*at])).filter(|one| one.0 > 0);
        let deepest = depths.max_by(deeper);
        for at in cut.lines.iter().map(|(at, _)| *at).chain(paid) {
            let left = self.left[at];
            let own = match deepest {
                None => 0,
                // Hàng phải mua đã giảm hết tiền: không còn chỗ nào.
                Some((_, 0)) => {
                    (self.base[at], self.cuts[at]) = (left, left);
                    continue;
                }
                Some(depth) => crate::sums::part(currency, left, depth, RoundingMode::Up)?,
            };
            (self.base[at], self.cuts[at]) = (crate::sums::add(currency, [left, own])?, own);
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
    // Giá trị của từng chương trình khi đứng một mình.
    let mut open: Vec<(usize, i64)> = Vec::new();
    for at in order {
        match apply::one(basket, &rules[at], &start)? {
            Ok(cut) => open.push((at, cut.amount)),
            Err(reason) => refused.push(Step { rule: at, result: Err(reason) }),
        }
    }
    let mut steps = choose::best(basket, rules, &open, &start)?;
    let taken: BTreeSet<usize> = steps.iter().map(|step| step.rule).collect();
    let lost = open.iter().map(|(at, _)| *at).filter(|at| !taken.contains(at));
    refused.extend(lost.map(|at| Step { rule: at, result: Err(Reason::NotCombined) }));
    steps.append(&mut refused);
    // Khoản áp dụng trước, giữ thứ tự trừ; còn lại theo thứ tự cố định để câu trả lời không đổi giữa hai lần hỏi.
    steps.sort_by_key(|step| match step.result {
        Ok(_) => (false, (false, 0, Uuid::nil())),
        Err(_) => (true, rules[step.rule].order()),
    });
    Ok(steps)
}

fn total_of(basket: &Basket, steps: &[Step]) -> Result<i64, Error> {
    let amounts = steps.iter().filter_map(|step| step.result.as_ref().ok());
    crate::sums::add(basket.currency, amounts.map(|cut| cut.amount))
}

/// Trừ lần lượt các chương trình `order`.
fn stack(
    basket: &Basket,
    rules: &[Rule],
    order: &[usize],
    start: &State,
) -> Result<Vec<Step>, Error> {
    let mut state = start.clone();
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
