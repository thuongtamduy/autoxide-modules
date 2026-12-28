//! Tính khuyến mại cho một giỏ hàng: hàm thuần, không database, không đồng hồ, nên cùng đầu vào luôn ra cùng kết quả. Mọi phép tính tiền gọi `modules_money`.
//!
//! **Thứ tự:** (1) khuyến mại trên dòng / nhóm hàng, (2) trên cả đơn, (3) phí giao. Trong một bước: `priority` nhỏ trước, rồi chương trình lập trước. Mỗi khoản tính trên số CÒN LẠI
//! sau khoản trước.
//!
//! **Loại trừ nhau** (`choose.rs`): chỉ giữa các khoản trên tiền hàng. Phí giao đứng riêng, vì nó chỉ biết sau khi tiền hàng đã chốt: mỗi đơn nhiều nhất một khoản, dùng chung được với
//! mọi khoản trên tiền hàng.
//!
//! **Hai sổ.** Lúc tính, mỗi khoản trừ vào ĐÚNG món nó giảm hay tặng ([`State`]): hạn mức của luật đo ở đó. Tính xong mới chia tiền của "mua X tặng Y" xuống cả bộ ([`share_sets`]): trả lại
//! món nào thì hoàn đúng phần món đó, không ai trả hàng mua, lấy lại đủ tiền mà giữ quà. Trộn hai việc thì tiền của món này thành khoản giảm của món kia, và hạn mức sai.
//!
//! **Trần**, theo thứ tự: trần của chương trình, trần của cả đơn, rồi trần của luật trên từng dòng (`law.rs`). Trần của luật áp cuối nên không gì vượt qua nó được.
//!
//! Dòng hàng xếp theo ID biến thể trước khi tính ([`Basket::new`]): thứ tự bỏ vào giỏ không đổi được một đồng nào.

mod apply;
mod choose;
pub(crate) mod explain;
mod shipping;

use std::collections::{BTreeMap, BTreeSet};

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
    /// Giá mọi người đang trả cho cả dòng, khi người mua này có giá riêng của hạng hội viên: giá trị của món quà theo luật.
    pub market: Option<i64>,
    /// Giá cửa hàng đã trả để có cả dòng, gồm thuế; `None`: chưa hỏi, hay không biết. Bí mật kinh doanh: không con số nào tính từ nó được ra khỏi phép tính.
    pub cost: Option<i64>,
    /// Giá sỉ của một nhóm khách. Giá của hạng hội viên thì không: nó là quyền lợi, không thay cho khuyến mại.
    pub from_price_list: bool,
    pub tax: TaxTreatment,
    /// ID biến thể, sản phẩm, thương hiệu, mọi danh mục (cả danh mục trên): thứ chương trình nhắm tới.
    pub tags: BTreeSet<Uuid>,
    /// Như `tags`, của những món nằm TRONG combo này: chỉ dùng để loại trừ. Loại bia ra thì bia trong hộp quà cũng không được giảm.
    pub inside: BTreeSet<Uuid>,
    /// `false`: luật không cho khuyến mại hàng này.
    pub promotable: bool,
}

impl Item {
    /// Giá mọi người đang trả cho cả dòng ([`Self::market`]); cũng là giá trị của nó khi đem tặng.
    pub(crate) fn public_price(&self) -> i64 {
        self.market.map_or(self.amount, |everyone| everyone.max(self.amount))
    }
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
    /// Công nhiều nhất để tìm bộ khuyến mại lợi nhất cho giỏ này. Nhiều giỏ trong một request thì chia nhau.
    pub work: usize,
}

impl Basket {
    pub(crate) fn new(currency: Currency, policy: Policy, items: Vec<Item>) -> Basket {
        let mut numbered: Vec<(usize, Item)> = items.into_iter().enumerate().collect();
        numbered.sort_by_key(|(_, item)| item.variant_id);
        let (positions, items) = numbered.into_iter().unzip();
        Basket {
            currency,
            policy,
            items,
            order_cap: None,
            max_codes: usize::MAX,
            positions,
            work: choose::MOST_WORK,
        }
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
    /// Tiền của các dòng áp dụng, trước khuyến mại và theo giá mọi người đang trả ([`Item::public_price`]), phải tới chừng này.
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
    /// Trần giảm GIÁ của luật cho chương trình này. Khác `legal_cap` chỉ khi chương trình là quà: quà bị hạ xuống, không còn tặng hẳn, thì là giảm giá của món đó.
    pub cut_cap: Option<i32>,
    /// Trần của luật cho quà khai theo giá vốn: so với giá vốn của những món biết giá vốn ([`Item::cost`]). `None`: chương trình không khai như vậy.
    pub cost_cap: Option<i32>,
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

    /// Quà khai theo giá vốn: luật vẫn chặn ở 50% giá hàng phải mua. Món nào biết giá vốn thì phép tính kiểm ([`Rule::cost_cap`]), món chưa biết thì cửa hàng tự lo. Các dòng hàng của
    /// chương trình này không mang thêm quà nào khác: cộng lại có quá hay không thì không phải lúc nào cũng nói được, và phần còn chỗ sẽ làm lộ giá vốn.
    fn is_at_cost(&self) -> bool {
        self.enforce && self.says_at_cost()
    }

    /// Như trên, kể cả khi cửa hàng chọn chỉ cảnh báo: giá trị quà là lời cửa hàng tự khai, nên không tính nó vào hạn mức của quà khác theo giá bán.
    fn says_at_cost(&self) -> bool {
        self.benefit.is_gift() && self.legal_cap.is_none() && self.cut_cap.is_some()
    }

    /// Luật và cửa hàng cho phép áp vào dòng này.
    fn may_touch(&self, item: &Item) -> bool {
        item.promotable
            && (self.with_price_lists || !item.from_price_list)
            && item.tags.is_disjoint(&self.exclude)
            && item.inside.is_disjoint(&self.exclude)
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
    // Theo giá mọi người trả: có giá riêng của hạng thì không vì thế mà hụt mức của một chương trình ai mua chừng ấy hàng cũng được.
    if crate::sums::add(basket.currency, items().map(Item::public_price))? < rule.min_amount {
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
    /// Trừ bao nhiêu ở dòng nào của [`Basket::items`]: thứ đơn hàng ghi. Mỗi dòng nhiều nhất một lần, không có dòng 0 đồng. Rỗng khi là phí giao.
    pub lines: Vec<(usize, i64)>,
    /// Cũng số tiền đó, ở đúng món được giảm hay được tặng. Chỉ khác `lines` với "mua X tặng Y".
    pub own: Vec<(usize, i64)>,
    /// Riêng "mua X tặng Y": những món phải mua, những món được giảm, và số món trong đó được tặng hẳn, theo dòng.
    pub bought: Vec<(usize, i64)>,
    pub reduced: Vec<(usize, i64)>,
    pub given: Vec<(usize, i64)>,
    /// Giá trị quà tính vào hạn mức của từng dòng phải mua.
    pub charged: Vec<(usize, i64)>,
    /// Các dòng hàng của một quà khai theo giá vốn: từ đó chúng không mang thêm quà khác.
    pub closed: Vec<usize>,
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

/// Sổ của từng dòng trong lúc tính: hàng nào còn trả bao nhiêu. Tiền của món này không bao giờ nằm ở dòng của món khác.
#[derive(Debug, Clone)]
struct State {
    /// Còn phải trả chừng này cho các món KHÔNG được tặng của dòng.
    price: Vec<i64>,
    /// Số món của dòng đã được tặng hẳn.
    given: Vec<i64>,
    /// Giá trị quà đã tặng nhờ mua hàng của dòng. Hạn mức quà của luật là trên MỘT đơn vị hàng, nên quà của các chương trình khác nhau trên cùng hàng phải cộng lại.
    charged: Vec<i64>,
    /// Trần chặt nhất trong các chương trình đã tính quà vào dòng.
    tight: Vec<Option<i32>>,
    /// Số món của dòng mà một chương trình trước đòi phải mua: chúng không được tặng đi, không thì người ta giữ quà mà không mua gì.
    bound: Vec<i64>,
    /// Dòng đã dùng cho một quà khai theo giá vốn.
    closed: Vec<bool>,
    /// Trần của cả đơn còn chừng này.
    order_room: Option<i64>,
}

impl State {
    fn new(basket: &Basket) -> Result<State, Error> {
        let currency = basket.currency;
        let whole = crate::sums::add(currency, basket.items.iter().map(|item| item.amount))?;
        let room = basket.order_cap.map(|cap| crate::sums::at_most(currency, whole, cap));
        Ok(State {
            price: basket.items.iter().map(|item| item.amount).collect(),
            given: vec![0; basket.items.len()],
            charged: vec![0; basket.items.len()],
            tight: vec![None; basket.items.len()],
            bound: vec![0; basket.items.len()],
            closed: vec![false; basket.items.len()],
            order_room: room.transpose()?,
        })
    }

    /// Số món của dòng `at` còn phải trả tiền.
    fn paid(&self, basket: &Basket, at: usize) -> i64 {
        (basket.items[at].quantity - self.given[at]).max(0)
    }

    /// Còn giảm giá được bao nhiêu trên dòng `at`: các món phải trả tiền không được dưới giá thấp nhất luật cho, tính cả đợt giảm sẵn của `catalog`.
    fn room(&self, basket: &Basket, at: usize, cap: i32) -> Result<i64, Error> {
        let currency = basket.currency;
        let normal = normal_of(basket, at, self.paid(basket, at))?;
        let used = crate::sums::less(currency, normal, self.price[at])?.max(0);
        let room = crate::sums::less(currency, crate::sums::at_most(currency, normal, cap)?, used)?;
        Ok(room.clamp(0, self.price[at].max(0)))
    }

    /// Số món phải trả tiền của dòng `at` cần có để quà nó đang mang không quá hạn mức. Chia rồi lấy lên: thiếu một phần của một món cũng cần cả món đó.
    fn loaded(&self, basket: &Basket, at: usize) -> i64 {
        let item = &basket.items[at];
        let Some(cap) = self.tight[at].filter(|_| self.charged[at] > 0) else { return 0 };
        let worth = i128::from(item.normal) * i128::from(cap);
        let whole = i128::from(crate::sums::WHOLE);
        let carried = i128::from(self.charged[at]) * i128::from(item.quantity) * whole;
        if worth == 0 {
            return item.quantity;
        }
        i64::try_from(carried / worth + i128::from(carried % worth > 0)).unwrap_or(i64::MAX)
    }

    /// Hàng mà một quà khai theo giá vốn dựa vào được: còn phải trả tiền, không mang quà nào, và cộng lại vẫn đủ điều kiện của chương trình. Rỗng: không có.
    fn clean(&self, basket: &Basket, rule: &Rule) -> Result<Vec<usize>, Error> {
        let mut lines = covered(basket, rule);
        lines.retain(|at| self.price[*at] > 0 && self.charged[*at] == 0 && !self.closed[*at]);
        let (mut amount, mut units) = (0, 0);
        for at in &lines {
            let (item, paid) = (&basket.items[*at], self.paid(basket, *at));
            let share = (paid, item.quantity.max(1));
            let own =
                crate::sums::part(basket.currency, item.public_price(), share, RoundingMode::Down)?;
            (amount, units) = (crate::sums::add(basket.currency, [amount, own])?, units + paid);
        }
        if amount < rule.min_amount || units < rule.min_quantity {
            lines.clear();
        }
        Ok(lines)
    }

    fn take(&mut self, basket: &Basket, rule: &Rule, cut: &Cut) -> Result<(), Error> {
        let currency = basket.currency;
        for (at, off) in &cut.own {
            self.price[*at] = crate::sums::less(currency, self.price[*at], *off)?;
        }
        for (at, units) in &cut.given {
            self.given[*at] += units;
        }
        for (at, value) in &cut.charged {
            self.charged[*at] = crate::sums::add(currency, [self.charged[*at], *value])?;
            if let Some(cap) = rule.legal_cap.filter(|_| rule.enforce) {
                self.tight[*at] = Some(self.tight[*at].map_or(cap, |known| known.min(cap)));
            }
        }
        // Hai chương trình cùng dựa vào một món mua được, nên lấy số lớn nhất chứ không cộng.
        for (at, units) in &cut.bought {
            self.bound[*at] = self.bound[*at].max(*units);
        }
        for at in &cut.closed {
            self.closed[*at] = true;
        }
        if let Some(room) = &mut self.order_room {
            *room = crate::sums::less(currency, *room, cut.amount)?;
        }
        Ok(())
    }
}

/// Giá trước khuyến mại của `units` món ở dòng `at`. Làm tròn xuống: trần tính trên nó không lớn hơn luật cho.
fn normal_of(basket: &Basket, at: usize, units: i64) -> Result<i64, Error> {
    let item = &basket.items[at];
    let share = (units, item.quantity.max(1));
    crate::sums::part(basket.currency, item.normal, share, RoundingMode::Down)
}

/// Chia tiền của từng khoản "mua X tặng Y" xuống cả bộ của nó (món phải mua và món được giảm), theo giá cuối cùng của chúng. Hàng ngoài bộ không mang đồng nào của quà.
fn share_sets(basket: &Basket, steps: &mut [Step], end: &State) -> Result<(), Error> {
    let currency = basket.currency;
    // Tiền cuối cùng ghi ở từng dòng.
    let mut net = end.price.clone();
    for cut in steps.iter_mut().filter_map(|step| step.result.as_mut().ok()) {
        if cut.reduced.is_empty() {
            continue;
        }
        let mut units = vec![0; net.len()];
        for (at, count) in cut.bought.iter().chain(&cut.reduced) {
            units[*at] += count;
        }
        for (at, count) in &cut.given {
            units[*at] -= count;
        }
        let mut own = vec![0; net.len()];
        for (at, off) in &cut.own {
            own[*at] = *off;
        }
        let mut weights = own.clone();
        for (at, units) in units.into_iter().enumerate().filter(|(_, units)| *units > 0) {
            let paid = end.paid(basket, at);
            if paid > 0 {
                let share = (units.min(paid), paid);
                let mine = crate::sums::part(currency, net[at], share, RoundingMode::Down)?;
                weights[at] = crate::sums::add(currency, [weights[at], mine])?;
            }
        }
        let shares = crate::sums::split(currency, cut.amount, &weights)?;
        for (at, share) in shares.iter().enumerate() {
            let back = crate::sums::add(currency, [net[at], own[at]])?;
            net[at] = crate::sums::less(currency, back, *share)?;
        }
        cut.lines = shares.into_iter().enumerate().filter(|(_, share)| *share > 0).collect();
    }
    Ok(())
}

/// Lý do này còn đổi được khi `rule` đứng sau các khoản khác không.
fn may_change(rule: &Rule, reason: Reason) -> bool {
    rule.closed.is_none()
        && match reason {
            Reason::UsedUp => true,
            // Bớt vài món thì "mua X tặng Y" chọn món khác, và giá theo số lượng về bậc khác.
            Reason::NothingLeft => {
                matches!(rule.benefit, Benefit::BuyGet { .. } | Benefit::Tiers { .. })
            }
            _ => false,
        }
}

/// Các bước áp dụng, đúng thứ tự, rồi tới các chương trình không áp dụng.
pub(crate) fn goods(basket: &Basket, rules: &[Rule]) -> Result<Vec<Step>, Error> {
    let mut order: Vec<usize> =
        (0..rules.len()).filter(|at| !rules[*at].benefit.is_on_shipping()).collect();
    order.sort_by_key(|at| rules[*at].order());
    let start = State::new(basket)?;
    let mut refused = Vec::new();
    // Giá trị của từng chương trình khi đứng một mình. Ngân sách không đủ cho nó khi đứng một mình thì có thể vẫn đủ khi đứng sau khoản khác; "mua X tặng Y" không
    // giảm được món rẻ nhất thì có thể giảm được món kế khi món đó đã được khoản khác tặng.
    let mut open: Vec<(usize, i64)> = Vec::new();
    let mut alone: BTreeMap<usize, Reason> = BTreeMap::new();
    for at in order {
        match apply::one(basket, &rules[at], &start)? {
            Ok(cut) => open.push((at, cut.amount)),
            Err(reason) if may_change(&rules[at], reason) => {
                open.push((at, 0));
                alone.insert(at, reason);
            }
            Err(reason) => refused.push(Step { rule: at, result: Err(reason) }),
        }
    }
    let mut steps = choose::best(basket, rules, &open, &start)?;
    let taken: BTreeSet<usize> = steps.iter().map(|step| step.rule).collect();
    let lost = open.iter().map(|(at, _)| *at).filter(|at| !taken.contains(at));
    refused.extend(lost.map(|at| Step { rule: at, result: Err(Reason::NotCombined) }));
    // Đứng một mình thì không dùng được: nói lý do đó. Dùng được mà rồi không giảm gì: thua khoản khác, chứ không phải người mua thiếu điều kiện nào.
    for step in steps.iter_mut().chain(&mut refused) {
        if let Err(reason) = &mut step.result {
            let own = alone.get(&step.rule).copied();
            let late = open.iter().any(|(at, _)| *at == step.rule);
            *reason = match (own, late, *reason) {
                (Some(own), _, _) => own,
                (None, true, Reason::NothingLeft) => Reason::NothingLeft,
                (None, true, _) => Reason::NotCombined,
                (None, false, reason) => reason,
            };
        }
    }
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

/// Áp lại đúng các chương trình `chosen`, không chọn gì nữa: các khoản mà đơn đang có.
pub(crate) fn again(
    basket: &Basket,
    rules: &[Rule],
    chosen: impl Fn(&Rule) -> bool,
) -> Result<Vec<Step>, Error> {
    let mut order: Vec<usize> = (0..rules.len())
        .filter(|at| !rules[*at].benefit.is_on_shipping() && chosen(&rules[*at]))
        .collect();
    order.sort_by_key(|at| rules[*at].order());
    stack(basket, rules, &order, &State::new(basket)?)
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
    share_sets(basket, &mut steps, &state)?;
    Ok(steps)
}
