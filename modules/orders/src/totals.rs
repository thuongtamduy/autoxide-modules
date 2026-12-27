//! Tính tiền của một đơn: hàm thuần, không database, không đồng hồ. Mọi phép cộng, chia, thuế, giảm giá gọi `modules_money`.
//!
//! - Đơn là một dãy PHẦN; mỗi phần một mức thuế. Combo đã chia thành từng món TRƯỚC khi vào đây, phí giao là phần cuối. Một lời gọi `Policy::total` cho cả
//!   đơn, nên tổng các phần đúng bằng số người mua trả, từng đồng.
//! - Giá trong đơn luôn là giá ĐÃ gồm thuế. Giá sỉ chưa thuế được cộng thuế trước (cùng cách làm tròn của cửa hàng), rồi hạ xuống bằng giá mọi người nếu
//!   làm tròn khiến nó cao hơn.
//! - Chốt thuế ([`retax`]): giữ nguyên số người mua trả của từng phần, chỉ tách lại chưa thuế / thuế theo mức của ngày phát sinh thuế.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Date;
use modules_money::{
    Discount, Line, Money, MoneyError, Policy, PriceBasis, RuleBook, TaxMethod, TaxTreatment, Taxed,
};

/// Số tiền lớn nhất của một đơn: JSON giữ đúng số nguyên tới 2^53.
pub(crate) const AMOUNT_MAX: i64 = 999_999_999_999_999;
/// Số lượng lớn nhất của một phần: trả hàng chia số tiền của phần ra từng cái (`modules_money::MAX_PARTS`).
pub(crate) const PART_QUANTITY_MAX: i64 = 1_000_000;

/// Quy tắc của một ngày ở một cửa hàng.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rules {
    pub day: Date,
    pub method: TaxMethod,
}

/// Một phần trước khi tính.
#[derive(Debug, Clone)]
pub(crate) struct Draft {
    /// Giá × số lượng, gồm thuế hay chưa theo dòng của nó.
    pub amount_minor: i64,
    /// Nhãn trong bảng thuế; `None`, hay nhãn không có trong bảng: chưa biết thuế.
    pub tax_category: Option<String>,
}

/// Một dòng trước khi tính.
#[derive(Debug, Clone)]
pub(crate) struct DraftLine {
    pub price_includes_tax: bool,
    /// Giá mọi người trả cho cả dòng, đã gồm thuế: dòng giá sỉ chưa thuế không được vượt.
    pub ceiling_minor: Option<i64>,
    pub parts: Vec<Draft>,
}

/// Một khoản giảm giá và thứ nó trừ vào.
#[derive(Debug, Clone)]
pub(crate) enum Cut {
    /// Tính trên tổng các dòng hàng này (`None`: mọi dòng hàng) rồi chia xuống chúng. Không bao giờ trừ vào phí giao.
    Goods {
        discount: Discount,
        lines: Option<Vec<usize>>,
    },
    /// Đúng chừng này của từng dòng, bên giảm giá đã chia sẵn; combo thì chia tiếp cho các món theo số tiền.
    Lines(Vec<(usize, i64)>),
    Shipping(Discount),
}

impl Cut {
    pub(crate) fn on_goods(discount: Discount) -> Cut {
        Cut::Goods { discount, lines: None }
    }
}

/// Kết quả của một phần.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PartTotal {
    pub amount_minor: i64,
    pub discount_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
    /// Rỗng: chưa biết thuế.
    pub tax_rate: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Totals {
    /// Theo đúng thứ tự dòng và phần đưa vào.
    pub lines: Vec<Vec<PartTotal>>,
    pub shipping: Option<PartTotal>,
    /// Mỗi khoản giảm đã trừ bao nhiêu.
    pub discounts: Vec<i64>,
    pub goods_minor: i64,
    pub discount_minor: i64,
    pub shipping_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
    /// Mọi phần đều biết thuế.
    pub tax_known: bool,
}

/// Tổng của một dòng hay một đơn, cộng từ các phần.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Sums {
    pub amount_minor: i64,
    pub discount_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
}

/// Lỗi của phép tính tiền: số quá lớn là lỗi của người gọi, còn lại là lỗi của máy chủ.
pub(crate) fn unexpected(error: MoneyError) -> Error {
    match error {
        MoneyError::Overflow => too_large(),
        other => Error::internal(other),
    }
}

pub(crate) fn too_large() -> Error {
    Error::conflict("orders.amount_too_large", "The amounts of this order are too large.")
}

/// Cộng các số nguyên cùng tiền tệ, báo khi tràn.
pub(crate) fn add(
    currency: Currency,
    amounts: impl IntoIterator<Item = i64>,
) -> Result<i64, Error> {
    let amounts = amounts.into_iter().map(|minor| Money::new(minor, currency));
    Ok(Money::sum(currency, amounts).map_err(unexpected)?.minor())
}

pub(crate) fn less(currency: Currency, from: i64, taken: i64) -> Result<i64, Error> {
    let left = Money::new(from, currency).minus(Money::new(taken, currency));
    Ok(left.map_err(unexpected)?.minor())
}

pub(crate) fn times(currency: Currency, price: i64, quantity: i64) -> Result<i64, Error> {
    Ok(Money::new(price, currency).times(quantity).map_err(unexpected)?.minor())
}

/// Mức thuế của một nhãn vào ngày `day`; `None`: chưa biết.
fn treatment(category: Option<&str>, day: Date) -> Result<Option<TaxTreatment>, Error> {
    let Some(category) = category else { return Ok(None) };
    match RuleBook::vietnam().map_err(Error::internal)?.treatment_on(category, day) {
        Ok(treatment) => Ok(Some(treatment)),
        Err(MoneyError::NoRule { .. }) => Ok(None),
        Err(other) => Err(Error::internal(other)),
    }
}

/// Chưa biết thuế thì tính như không có thuế: người mua trả đúng giá niêm yết, và đơn nói rõ là chưa biết (`tax_rate` rỗng).
fn computed(known: Option<TaxTreatment>) -> TaxTreatment {
    known.unwrap_or(TaxTreatment::NotSubject)
}

fn policy(rules: Rules) -> Result<Policy, Error> {
    let policy = RuleBook::vietnam().and_then(|book| book.policy_on(rules.day));
    Ok(policy.map_err(Error::internal)?.with_tax_method(rules.method))
}

impl PartTotal {
    fn new(amount: Money, taxed: Taxed, known: Option<TaxTreatment>) -> Result<Self, Error> {
        Ok(PartTotal {
            amount_minor: amount.minor(),
            discount_minor: amount.minus(taxed.gross()).map_err(unexpected)?.minor(),
            net_minor: taxed.net().minor(),
            tax_minor: taxed.tax().minor(),
            total_minor: taxed.gross().minor(),
            tax_rate: known.map(|known| known.to_string()).unwrap_or_default(),
        })
    }
}

impl Sums {
    pub(crate) fn of<'a>(
        currency: Currency,
        parts: impl IntoIterator<Item = &'a PartTotal>,
    ) -> Result<Sums, Error> {
        let parts: Vec<&PartTotal> = parts.into_iter().collect();
        let sum = |pick: fn(&PartTotal) -> i64| add(currency, parts.iter().map(|part| pick(part)));
        Ok(Sums {
            amount_minor: sum(|part| part.amount_minor)?,
            discount_minor: sum(|part| part.discount_minor)?,
            net_minor: sum(|part| part.net_minor)?,
            tax_minor: sum(|part| part.tax_minor)?,
            total_minor: sum(|part| part.total_minor)?,
        })
    }
}

/// Tính cả đơn. `shipping`: phí giao đã gồm thuế. Các khoản giảm trừ lần lượt, mỗi khoản vào số còn lại sau khoản trước.
pub(crate) fn total(
    currency: Currency,
    lines: &[DraftLine],
    shipping: Option<&Draft>,
    cuts: &[Cut],
    rules: Rules,
) -> Result<Totals, Error> {
    let policy = Policy { prices: PriceBasis::TaxIncluded, ..policy(rules)? };
    let mut known = Vec::new();
    for draft in lines.iter().flat_map(|line| &line.parts).chain(shipping) {
        known.push(treatment(draft.tax_category.as_deref(), rules.day)?);
    }
    let goods = known.len() - usize::from(shipping.is_some());
    let mut amounts = with_tax(currency, lines, &known, policy)?;
    amounts.extend(shipping.map(|fee| Money::new(fee.amount_minor, currency)));
    let given: Vec<Line> = amounts
        .iter()
        .zip(&known)
        .map(|(amount, known)| Line { amount: *amount, tax: computed(*known) })
        .collect();
    // Vị trí phần đầu tiên của từng dòng, để đổi "dòng" của khoản giảm thành "phần" của phép tính.
    let mut starts = vec![0];
    for line in lines {
        starts.push(starts.last().copied().unwrap_or_default() + line.parts.len());
    }
    let span = |at: usize| Some(*starts.get(at)?..*starts.get(at + 1)?);
    // Khoản giảm đã chia sẵn theo dòng thành mỗi dòng một phép trừ; `owners` nhớ phép nào của khoản nào để cộng lại.
    let (mut owners, mut discounts) = (Vec::new(), Vec::new());
    for (owner, cut) in cuts.iter().enumerate() {
        let before = discounts.len();
        match cut {
            Cut::Goods { discount, lines: None } => {
                discounts.push(discount.clone().on_lines(0..goods));
            }
            Cut::Goods { discount, lines: Some(chosen) } => {
                let spans = chosen.iter().filter_map(|at| span(*at));
                discounts.push(discount.clone().on_lines(spans.flatten()));
            }
            Cut::Lines(amounts) => {
                for (at, minor) in amounts {
                    let off = Discount::amount(Money::new(*minor, currency)).map_err(unexpected)?;
                    discounts.push(off.on_lines(span(*at).into_iter().flatten()));
                }
            }
            Cut::Shipping(discount) => {
                discounts.push(discount.clone().on_lines(goods..known.len()));
            }
        }
        owners.resize(owners.len() + discounts.len() - before, owner);
    }
    let answer = policy.total(&given, &discounts).map_err(unexpected)?;
    let mut taken = vec![0; cuts.len()];
    for (owner, off) in owners.into_iter().zip(&answer.discounts) {
        taken[owner] = add(currency, [taken[owner], off.minor()])?;
    }
    let mut parts = Vec::with_capacity(given.len());
    for ((line, amount), known) in answer.lines.iter().zip(&amounts).zip(&known) {
        parts.push(PartTotal::new(*amount, line.taxed, *known)?);
    }
    let fee = shipping.and_then(|_| parts.pop());
    let sums = Sums::of(currency, &parts)?;
    let all = Sums::of(currency, parts.iter().chain(&fee))?;
    if all.total_minor > AMOUNT_MAX || sums.amount_minor > AMOUNT_MAX {
        return Err(too_large());
    }
    let mut parts = parts.into_iter();
    Ok(Totals {
        lines: lines.iter().map(|line| parts.by_ref().take(line.parts.len()).collect()).collect(),
        shipping_minor: fee.as_ref().map_or(0, |fee| fee.total_minor),
        shipping: fee,
        discounts: taken,
        goods_minor: sums.amount_minor,
        discount_minor: sums.discount_minor,
        net_minor: all.net_minor,
        tax_minor: all.tax_minor,
        total_minor: all.total_minor,
        tax_known: known.iter().all(Option::is_some),
    })
}

/// Số tiền đã gồm thuế của từng phần hàng. Các dòng giá chưa thuế được cộng thuế CÙNG nhau, theo cách làm tròn của cửa hàng.
fn with_tax(
    currency: Currency,
    lines: &[DraftLine],
    known: &[Option<TaxTreatment>],
    policy: Policy,
) -> Result<Vec<Money>, Error> {
    let mut amounts: Vec<Money> = lines
        .iter()
        .flat_map(|line| line.parts.iter().map(|part| Money::new(part.amount_minor, currency)))
        .collect();
    let basis = lines.iter().flat_map(|line| line.parts.iter().map(|_| line.price_includes_tax));
    let untaxed: Vec<usize> =
        basis.enumerate().filter(|(_, included)| !included).map(|(at, _)| at).collect();
    if untaxed.is_empty() {
        return Ok(amounts);
    }
    let given: Vec<Line> =
        untaxed.iter().map(|at| Line { amount: amounts[*at], tax: computed(known[*at]) }).collect();
    let added = Policy { prices: PriceBasis::TaxExcluded, ..policy };
    let added = added.total(&given, &[]).map_err(unexpected)?;
    for (at, line) in untaxed.into_iter().zip(&added.lines) {
        amounts[at] = line.taxed.gross();
    }
    let mut from = 0;
    for line in lines {
        let own = from..from + line.parts.len();
        from = own.end;
        let (false, Some(ceiling)) = (line.price_includes_tax, line.ceiling_minor) else {
            continue;
        };
        let ceiling = Money::new(ceiling, currency);
        let whole =
            Money::sum(currency, amounts[own.clone()].iter().copied()).map_err(unexpected)?;
        if whole.compare(ceiling).map_err(unexpected)?.is_gt() {
            let weights: Vec<i64> = amounts[own.clone()].iter().map(|one| one.minor()).collect();
            let shares = ceiling.allocate(&weights).map_err(unexpected)?;
            amounts[own].copy_from_slice(&shares);
        }
    }
    Ok(amounts)
}

/// Một phần đã lưu, để chốt thuế.
#[derive(Debug, Clone)]
pub(crate) struct Settled {
    pub total_minor: i64,
    pub tax_category: Option<String>,
}

/// (chưa thuế, thuế, mức) của từng phần theo quy tắc của ngày phát sinh thuế. Số người mua trả của từng phần không đổi.
pub(crate) fn retax(
    currency: Currency,
    parts: &[Settled],
    rules: Rules,
) -> Result<Vec<(i64, i64, String)>, Error> {
    let policy = Policy { prices: PriceBasis::TaxIncluded, ..policy(rules)? };
    let mut known = Vec::with_capacity(parts.len());
    for part in parts {
        known.push(treatment(part.tax_category.as_deref(), rules.day)?);
    }
    let given: Vec<Line> = parts
        .iter()
        .zip(&known)
        .map(|(part, known)| Line {
            amount: Money::new(part.total_minor, currency),
            tax: computed(*known),
        })
        .collect();
    let answer = policy.total(&given, &[]).map_err(unexpected)?;
    let rows = answer.lines.iter().zip(&known).map(|(line, known)| {
        let rate = known.map(|known| known.to_string()).unwrap_or_default();
        (line.taxed.net().minor(), line.taxed.tax().minor(), rate)
    });
    Ok(rows.collect())
}

/// Giá trị của `count` cái, bắt đầu từ cái thứ `from`, trong một phần `quantity` cái đã lưu ba số này. Trả hết từng cái một thì cộng lại đúng bằng cả phần.
pub(crate) fn share(
    currency: Currency,
    (net, tax): (i64, i64),
    quantity: i64,
    from: i64,
    count: i64,
) -> Result<Sums, Error> {
    let whole = |value: i64| usize::try_from(value).map_err(Error::internal);
    let (quantity, from, count) = (whole(quantity)?, whole(from)?, whole(count)?);
    let stored = Taxed::from_parts(Money::new(net, currency), Money::new(tax, currency));
    let stored = stored.map_err(unexpected)?;
    let pieces = stored.split(quantity).map_err(unexpected)?;
    let picked = pieces.get(from..from + count).ok_or_else(|| Error::internal("no such piece"))?;
    let sum = |pick: fn(Taxed) -> Money| add(currency, picked.iter().map(|one| pick(*one).minor()));
    let total_minor = sum(Taxed::gross)?;
    Ok(Sums {
        amount_minor: total_minor,
        discount_minor: 0,
        net_minor: sum(Taxed::net)?,
        tax_minor: sum(Taxed::tax)?,
        total_minor,
    })
}
