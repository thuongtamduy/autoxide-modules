# Money arithmetic (`modules-money`)

One library for every commerce module, so that all of them round, split, tax and discount in exactly the same way. Whole
numbers only: no float, no database, no network, no clock. Vietnamese legal basis and the reasons for each default:
[`DECISIONS.md`](DECISIONS.md), "Thư viện tiền".

The Vietnamese defaults are not legal or tax advice.

## Rules of the library

- An amount is an `i64` count of the smallest unit of its currency (dong, cents) plus the currency. Decimal places come from
  the currency table of the core: VND 0, USD 2, KWD 3.
- Two currencies never mix, and a result that does not fit is an error. Nothing wraps, nothing panics.
- Nothing rounds unless you pass the rounding. Every value is rounded once, from the exact fraction.
- Rounding mirrors around zero, so a refund is the sale with a minus sign.
- When an amount is split, the parts always add up to it.
- Errors are `MoneyError` with a stable `code()` (`money.overflow`…). Turn them into an error of your own module before
  answering a client.

## Use

```toml
modules-money = { path = "../../modules-money" }
```

```rust
use modules_money::{Discount, Line, Money, MoneyError, OrderTotals, RuleBook};
use autoxide_kernel::{currency::Currency, time::Timestamp};

fn total(taxed_at: Timestamp) -> Result<OrderTotals, MoneyError> {
    let rules = RuleBook::vietnam()?;
    let day = rules.day_of(taxed_at); // the calendar day in Vietnam, not in UTC
    let line = Line {
        amount: Money::new(185_000, Currency::VND).times(2)?,
        tax: rules.treatment_on("vat.standard_reducible", day)?,
    };
    let code = Discount::percent("10%".parse()?)?.with_cap(Money::new(50_000, Currency::VND))?;
    rules.policy_on(day)?.total(&[line], &[code])
}
```

`taxed_at` is the moment VAT arises, not the moment of the order. For goods it is delivery: ordered on 31 December and delivered on
2 January means the rate of January. For a service it is completion, or the payment when the buyer pays earlier.

Store the numbers of `OrderTotals` with the order. Do not compute an old order again: rules change.

| Need | Call |
| --- | --- |
| Add, subtract, compare | `plus`, `minus`, `compare`, `Money::sum` |
| Quantity, percentage, fraction | `times`, `times_ratio` |
| Round to a step (100 or 500 dong) | `rounded` with `Rounding::to_step` |
| Split by weight, split equally | `allocate`, `split` |
| Price with tax ↔ without tax | `Taxed::from_gross`, `Taxed::from_net` |
| Return part of a line | `Taxed::from_parts` with the stored totals, then `Taxed::split` |
| Whole order: discounts, tax, totals | `Policy::total` |
| Cash to collect | `Policy::cash_due` |
| Price per kilogram, price of a weighed quantity | `unit_price`, `price_of_quantity` |
| Another currency, with a rate you supply | `ExchangeRate::convert` |
| Tax rate and policy of a day | `RuleBook` |

**Rounding modes:** `HalfUp` (a tie goes away from zero), `HalfEven` (a tie goes to the even neighbour), `Down` (towards zero),
`Up` (away from zero).

## Choices of a policy

| Field | Choices | Default for Vietnam |
| --- | --- | --- |
| `prices` | `TaxIncluded`, `TaxExcluded` | `TaxIncluded` |
| `tax_method` | `PerRate`: round once per tax rate, then share out to the lines. `PerLine`: round every line | `PerRate` |
| `tax_rounding` | a mode; always to one smallest unit | `HalfUp` |
| `discount_timing` | `BeforeTax`: tax on the lowered price. `AfterTax`: tax unchanged, only the amount to pay goes down | `BeforeTax` |
| `discount_rounding` | a mode and a step | `HalfUp`, 1 dong |
| `cash_rounding` | a mode and a step | `Down`, 1 dong (no rounding) |

A shop whose e-invoice provider checks tax line by line switches with a setting: `policy.with_tax_method(TaxMethod::PerLine)`, and
`TaxMethod::parse` reads `per_rate` or `per_line`. The module that totals orders owns that setting.

Discounts before tax come first, then tax, then discounts after tax; inside each group they apply in the order given, each to what the one
before left. A discount is computed on the total of the lines it covers,
then shared out by amount. A unit left over goes to the line with the largest remainder, then to the larger line, then
to the lower tax rate, then to the earlier line. With prices that include tax, the buyer always pays the sum of the prices
minus the discounts, to the last dong.

With prices that include tax, the amount before tax is `price / (1 + rate)` rounded, and tax is the rest. Going back
(`net × (1 + rate)`) can differ from the price by one unit (rates up to 100%), so keep all three numbers. With a directed mode the
difference has a known sign: `Down` then `Up` is never above the price, `Up` then `Down` never below it.

## Rule data

[`modules-money/rules/vn.json`](../modules-money/rules/vn.json) holds tax rates by category and the policy, each with
`effective_from`, `effective_to` (last day included; `null` while no end is known) and its legal basis. Two rules for one day are
refused when the file is read; a day or category without a rule is an error, never a guess. Another country or shop: `RuleBook::from_json`.

| Category | Treatment |
| --- | --- |
| `vat.standard` | 10%: goods and services outside the temporary cut |
| `vat.standard_reducible` | 8% until 31 December 2026, 10% from 1 January 2027 |
| `vat.reduced` | 5% |
| `vat.zero` | 0% (exports) |
| `vat.not_subject` | Not subject to VAT; not the same as 0% |
| `vat.not_declared` | Neither declared nor paid by the seller: unprocessed farm products traded between companies; from 1 January 2026 |

In the data a rate needs its `%` sign: a bare `8` is refused, because it would mean 800%.

Which category a product belongs to is the seller's decision; the library does not check it.

## Examples

Each one is a test in `modules-money/src/tests/examples.rs`. Amounts in dong unless another currency is named.

### 1. Three lines, two tax rates, one code

31 December 2026, prices include tax, code "10% off, at most 50,000". The lines add up to 605,500; 10% is 60,550, so the cap applies.

| Line | Price | Discount | Before tax | Tax | To pay |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2 flasks × 185,000, 8% | 370,000 | 30,553 | 314,303 | 25,144 | 339,447 |
| 1 book × 99,000, 5% | 99,000 | 8,175 | 86,500 | 4,325 | 90,825 |
| 3 boxes of tea × 45,500, 8% | 136,500 | 11,272 | 115,952 | 9,276 | 125,228 |
| **Total** | **605,500** | **50,000** | **516,755** | **38,745** | **555,500** |

By rate: 5% on 86,500 is 4,325; 8% on 430,255 is 34,420.

### 2. The same basket one day later

On 1 January 2027 the 8% lines are at 10%. The buyer still pays 555,500; the 10% part is 422,432 plus 42,243 tax.

### 3. Refund

The same lines with negative amounts give the same table with minus signs: −555,500, tax −38,745. Returning the three boxes of tea one at a time
splits the stored line (`Taxed::split`): 41,743 + 41,743 + 41,742 = 125,228, tax 3,092 each time, the rest is the amount before tax. Do not split the
three numbers one by one: a piece would no longer add up.

### 4. Tax per rate or per line

| Three lines at 8% | Per rate | Per line |
| --- | --- | --- |
| 3,333 each, tax on top | 9,999 + 800 = 10,799 (lines: 267, 267, 266) | 9,999 + 801 = 10,800 |
| 10,000 each, tax included | 27,778 + 2,222 = 30,000 | 27,777 + 2,223 = 30,000 |

### 5. Discount before or after tax

One item at 108,000 including 8%, 20,000 off. The buyer pays 88,000 either way.

| | Before tax | Tax |
| --- | ---: | ---: |
| `BeforeTax` | 81,481 | 6,519 |
| `AfterTax` | 100,000 | 8,000 |

### 6. Bundle with different tax rates

A bundle at 299,000 holds items sold alone at 150,000 (8%), 120,000 (5%) and 80,000 (8%). Shared out by those prices: 128,143, 102,514,
68,343. Tax: 4,882 at 5% and 14,555 at 8%. Returning one item refunds its share.

### 7. Price per unit

Six cans of 330 ml at 45,000 cost 22,727 per litre. 1,235 g of meat at 189,000 per kilogram cost 233,415.

### 8. Another currency

19.99 USD at 26,345.5 is 526,647 dong; rounded up to thousands, 527,000. The rate is yours: the library knows none.
