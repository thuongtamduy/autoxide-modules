//! Kiểm thân của lệnh đặt giá, trước khi hỏi database.

use std::collections::HashSet;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::time::{Duration, Timestamp};

use super::changes::{ITEMS_MAX, NewPrices, Percent};
use crate::categories::fail_if;
use crate::prices::{self, AMOUNT_MAX};
/// Hẹn xa nhất: chặn gõ nhầm năm.
const YEARS_AHEAD: i64 = 5;

/// Kiểm những gì không cần database.
pub(super) fn check(input: &NewPrices, selling: Currency) -> Result<Currency, Error> {
    let mut problems = Vec::new();
    let currency = prices::currency(input.currency.as_deref(), selling, &mut problems);
    for problem in &mut problems {
        // `prices::currency` gọi tên trường theo thân của sản phẩm.
        problem.field = "currency".to_owned();
    }
    // Giá của một bảng giá chỉ người trong nhóm thấy, không phải giá niêm yết: chưa gồm thuế được, và chỉ áp dụng khi gồm thuế rồi vẫn thấp hơn
    // giá mọi người (`priority::decide`).
    let for_all = input.price_list_id.is_none();
    if for_all && input.tax_included.is_some_and(|given| !prices::chargeable(currency, given)) {
        problems.push(FieldError::new(
            "tax_included",
            "required",
            "must be `true`: a price in VND for every buyer includes tax; only that of a price list may leave it out",
        ));
    }
    let by_percent = input.items.iter().any(|item| item.change_percent.is_some());
    for (field, given) in [
        ("round_to_minor", input.round_to_minor.is_some()),
        ("round_mode", input.round_mode.is_some()),
    ] {
        if given && !by_percent {
            problems.push(FieldError::new(field, "not_allowed", "only goes with `change_percent`"));
        }
    }
    if input.round_to_minor.is_some_and(|step| !(1..=AMOUNT_MAX).contains(&step)) {
        problems.push(
            FieldError::new(
                "round_to_minor",
                "range",
                "must be 1 to {amount_max}, in the smallest unit of the currency",
            )
            .with_param("amount_max", AMOUNT_MAX),
        );
    }
    if !(1..=ITEMS_MAX).contains(&input.items.len()) {
        problems.push(items_length("items"));
    }
    let mut seen = HashSet::new();
    for (at, item) in input.items.iter().enumerate() {
        if !seen.insert(item.variant_id) {
            let field = format!("items[{at}].variant_id");
            problems.push(FieldError::new(field, "duplicate", "lists the same id twice"));
        }
        let given = [
            item.amount_minor.is_some(),
            item.change_minor.is_some(),
            item.change_percent.is_some(),
        ];
        if given.into_iter().filter(|given| *given).count() != 1 {
            problems.push(FieldError::new(
                format!("items[{at}].amount_minor"),
                "required",
                "send exactly one of `amount_minor`, `change_minor` and `change_percent`",
            ));
        }
        if item.change_percent.as_deref().is_some_and(|raw| Percent::parse(raw).is_none()) {
            problems.push(FieldError::new(
                format!("items[{at}].change_percent"),
                "invalid",
                "must be a percentage from -100 to 1000 with at most two decimals, such as `-10` or `7.5`",
            ));
        }
        if item.amount_minor.is_some_and(|amount| !(0..=AMOUNT_MAX).contains(&amount)) {
            problems.push(out_of_range(format!("items[{at}].amount_minor")));
        }
    }
    fail_if(problems)?;
    Ok(currency)
}

pub(super) fn items_length(field: &'static str) -> FieldError {
    FieldError::new(field, "length", "must have 1 to {items_max} entries")
        .with_param("items_max", ITEMS_MAX)
}

pub(super) fn out_of_range(field: String) -> FieldError {
    FieldError::new(
        field,
        "range",
        "must be 0 to {amount_max}, in the smallest unit of the currency",
    )
    .with_param("amount_max", AMOUNT_MAX)
}

/// Kiểm khung giờ so với `now` (giờ sau khi khoá). Trả lúc bắt đầu.
pub(super) fn check_times(input: &NewPrices, now: Timestamp) -> Result<Timestamp, Error> {
    let mut problems = Vec::new();
    let latest = now + Duration::from_days(YEARS_AHEAD * 366);
    if input.starts_at.is_some_and(|start| start <= now) {
        problems.push(FieldError::new(
            "starts_at",
            "past",
            "must be later than now; leave it out to start now",
        ));
    }
    let start = input.starts_at.unwrap_or(now);
    if input.ends_at.is_some_and(|end| end <= start) {
        problems.push(FieldError::new("ends_at", "too_early", "must be later than the start"));
    }
    for (field, at) in [("starts_at", input.starts_at), ("ends_at", input.ends_at)] {
        if at.is_some_and(|at| at > latest) {
            problems.push(
                FieldError::new(field, "range", "must be within {years} years")
                    .with_param("years", YEARS_AHEAD),
            );
        }
    }
    fail_if(problems)?;
    Ok(start)
}
