//! Giá niêm yết: kiểm và so. Mọi phép tính tiền (cộng, phần trăm, làm tròn, thuế, chia, giá theo đơn vị) gọi thư viện `modules_money`; ở đây
//! chỉ so sánh hai số nguyên CÙNG tiền tệ. Giá tại một nút bán, giá hẹn giờ, bảng giá: `price_plans.rs`. Thuế: `taxes.rs`.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::FieldError;

use crate::price_plans::compare_at;

/// Trần của một số tiền: JSON (số thực 64 bit của JavaScript) giữ đúng số nguyên tới 2^53, trần này dưới mức đó.
pub(crate) const AMOUNT_MAX: i64 = 999_999_999_999_999;

/// Giá gửi lên, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct PriceInput {
    /// `None`: tiền tệ bán của khách.
    pub currency: Option<String>,
    pub amount_minor: i64,
    pub compare_at_minor: Option<i64>,
    pub tax_included: bool,
}

/// Giá chưa gồm thuế có làm giá cho MỌI người mua bằng tiền tệ này được không. Luật Giá 16/2023/QH15 Điều 29 khoản 1: giá niêm yết phải gồm
/// thuế, phí. Chỉ áp cho VND: bán bằng tiền khác là bán ở nơi có luật khác. Mọi chỗ hỏi "giá này bán được không" đi qua đây hay [`chargeable`].
/// Giá của một bảng giá không niêm yết công khai nên chưa gồm thuế được (suy luận, `docs/DECISIONS.md`; `price_plans/changes.rs`).
pub(crate) fn untaxed_allowed(currency: Currency) -> bool {
    currency != Currency::VND
}

pub(crate) fn chargeable(currency: Currency, tax_included: bool) -> bool {
    tax_included || untaxed_allowed(currency)
}

/// Giá đã kiểm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Amount {
    pub currency: Currency,
    pub amount_minor: i64,
    pub compare_at_minor: Option<i64>,
    pub tax_included: bool,
}

/// Mã tiền tệ gửi lên, `None` là tiền tệ bán của khách. Sai: `None` và một lỗi.
pub(crate) fn currency(
    given: Option<&str>,
    selling: Currency,
    problems: &mut Vec<FieldError>,
) -> Currency {
    let Some(given) = given else { return selling };
    Currency::parse(given).unwrap_or_else(|_| {
        problems.push(FieldError::new(
            "price.currency",
            "invalid",
            "must be an ISO 4217 currency code such as `VND`",
        ));
        selling
    })
}

pub(crate) fn check(
    input: &PriceInput,
    selling: Currency,
    problems: &mut Vec<FieldError>,
) -> Amount {
    let currency = currency(input.currency.as_deref(), selling, problems);
    let mut range = |field: &'static str, amount: i64| {
        if !(0..=AMOUNT_MAX).contains(&amount) {
            problems.push(
                FieldError::new(
                    field,
                    "range",
                    "must be 0 to {amount_max}, in the smallest unit of the currency",
                )
                .with_param("amount_max", AMOUNT_MAX),
            );
        }
    };
    range("price.amount_minor", input.amount_minor);
    if let Some(compare_at) = input.compare_at_minor {
        range("price.compare_at_minor", compare_at);
    }
    problems.extend(compare_at::check(
        compare_at::TYPED,
        input.compare_at_minor,
        input.amount_minor,
    ));
    Amount {
        currency,
        amount_minor: input.amount_minor,
        compare_at_minor: input.compare_at_minor,
        tax_included: input.tax_included,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kiem_gia() {
        let codes = |amount_minor: i64, compare_at_minor: Option<i64>, currency: Option<&str>| {
            let input = PriceInput {
                currency: currency.map(str::to_owned),
                amount_minor,
                compare_at_minor,
                tax_included: true,
            };
            let mut problems = Vec::new();
            let price = check(&input, Currency::VND, &mut problems);
            let codes: Vec<String> = problems.into_iter().map(|problem| problem.code).collect();
            (price.currency, codes.join(","))
        };
        assert_eq!(codes(690_000, None, None), (Currency::VND, String::new()));
        assert_eq!(codes(0, None, Some("usd")), (Currency::USD, String::new()));
        assert_eq!(codes(-1, None, None).1, "range");
        assert_eq!(codes(AMOUNT_MAX, None, None).1, "");
        assert_eq!(codes(AMOUNT_MAX + 1, None, None).1, "range");
        assert_eq!(codes(100, Some(200), None).1, "not_allowed");
        assert_eq!(codes(100, Some(i64::MAX), None).1, "range,not_allowed");
        assert_eq!(codes(100, None, Some("đồng")).1, "invalid");
    }
}
