//! Viết ra cho người mua và nhân viên: khoản giảm này tính thế nào, và vì sao nó không lớn hơn. Tiếng Việt khi người mua dùng tiếng Việt hay không nói gì, không thì tiếng Anh. Câu viết ở đây
//! chứ không ở `locales/vi.json`: nó được CHÉP vào đơn lúc đặt, không dịch lại lúc đọc.

use autoxide_kernel::currency::Currency;

use super::{Benefit, Cut, Lowered, Rule};
use crate::sums::WHOLE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Language {
    Vietnamese,
    English,
}

impl Language {
    pub(crate) fn of(locale: Option<&str>) -> Language {
        let first = locale.map(|locale| locale.split(['-', '_']).next().unwrap_or_default());
        match first {
            None | Some("" | "vi") => Language::Vietnamese,
            Some(_) => Language::English,
        }
    }
}

/// `370.000 đ`, `VND 370,000`, `US$`-kiểu thì ghi mã: `1.234,50 USD`, `USD 1,234.50`.
pub(crate) fn money(minor: i64, currency: Currency, language: Language) -> String {
    let (thousands, decimal) = match language {
        Language::Vietnamese => ('.', ','),
        Language::English => (',', '.'),
    };
    let places = usize::from(currency.minor_units());
    let digits = format!("{:0>width$}", minor.unsigned_abs(), width = places + 1);
    let (whole, rest) = digits.split_at(digits.len() - places);
    let mut text = String::new();
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at).is_multiple_of(3) {
            text.push(thousands);
        }
        text.push(digit);
    }
    if !rest.is_empty() {
        text.push(decimal);
        text.push_str(rest);
    }
    if minor < 0 {
        text.insert(0, '-');
    }
    match (language, currency.code()) {
        (Language::Vietnamese, "VND") => format!("{text} đ"),
        (Language::Vietnamese, code) => format!("{text} {code}"),
        (Language::English, code) => format!("{code} {text}"),
    }
}

/// `1000` là `10%`, `750` là `7,5%`.
pub(crate) fn percent(share: i32, language: Language) -> String {
    let (whole, rest) = (share / 100, share % 100);
    let decimal = if language == Language::Vietnamese { ',' } else { '.' };
    match rest {
        0 => format!("{whole}%"),
        rest if rest % 10 == 0 => format!("{whole}{decimal}{}%", rest / 10),
        rest => format!("{whole}{decimal}{rest:02}%"),
    }
}

/// Câu giải thích của khoản giảm `cut`.
pub(crate) fn sentence(rule: &Rule, cut: &Cut, currency: Currency, language: Language) -> String {
    let vi = language == Language::Vietnamese;
    let sum = |minor: i64| money(minor, currency, language);
    let share = |of: i32| percent(of, language);
    let (base, amount) = (sum(cut.base), sum(cut.amount));
    let mut text = match &rule.benefit {
        Benefit::Percent(of) if vi => {
            format!("Giảm {} trên {base} tiền hàng được áp dụng", share(*of))
        }
        Benefit::Percent(of) => format!("{} off {base} of goods it applies to", share(*of)),
        Benefit::Amount(off) if vi => {
            format!("Giảm {} trên {base} tiền hàng được áp dụng", sum(*off))
        }
        Benefit::Amount(off) => format!("{} off {base} of goods it applies to", sum(*off)),
        Benefit::AmountEach(off) if vi => {
            format!("Giảm {} mỗi món trên {base} tiền hàng được áp dụng", sum(*off))
        }
        Benefit::AmountEach(off) => {
            format!("{} off each item, on {base} of goods it applies to", sum(*off))
        }
        Benefit::BuyGet { buy, get, percent: of, .. } => {
            let free = cut.free;
            let partly = cut.lowered.contains(&Lowered::Law);
            match (vi, *of == WHOLE) {
                (true, true) if partly => {
                    format!(
                        "Mua {buy} tặng {get}: {free} món được tặng một phần giá, chia đều vào giá cả bộ"
                    )
                }
                (false, true) if partly => {
                    format!("Buy {buy} get {get} free: {free} partly free, shared out over the set")
                }
                (true, true) => {
                    format!("Mua {buy} tặng {get}: {free} món được tặng, chia đều vào giá cả bộ")
                }
                (true, false) => {
                    format!(
                        "Mua {buy}, giảm {} cho {get} món: {free} món được giảm, chia đều vào giá cả bộ",
                        share(*of)
                    )
                }
                (false, true) => {
                    format!("Buy {buy} get {get} free: {free} free, shared out over the set")
                }
                (false, false) => {
                    format!(
                        "Buy {buy}, get {get} at {} off: {free} reduced, shared out over the set",
                        share(*of)
                    )
                }
            }
        }
        Benefit::Tiers { .. } if vi => {
            format!("Giá theo số lượng trên {base} tiền hàng được áp dụng")
        }
        Benefit::Tiers { .. } => format!("Quantity price on {base} of goods it applies to"),
        Benefit::ShippingPercent(of) if vi => format!("Giảm {} phí giao {base}", share(*of)),
        Benefit::ShippingPercent(of) => format!("{} off the delivery fee of {base}", share(*of)),
        Benefit::ShippingAmount(off) if vi => format!("Giảm {} trên phí giao {base}", sum(*off)),
        Benefit::ShippingAmount(off) => format!("{} off the delivery fee of {base}", sum(*off)),
    };
    for lowered in &cut.lowered {
        text.push_str(match (lowered, vi) {
            (Lowered::Program, true) => ", tới mức tối đa của chương trình",
            (Lowered::Program, false) => ", up to the most this promotion gives",
            (Lowered::Order, true) => ", tới mức tối đa của một đơn",
            (Lowered::Order, false) => ", up to the most one order may get",
            (Lowered::Law, true) => ", tới hạn mức khuyến mại theo luật",
            (Lowered::Law, false) => ", up to the limit the law sets",
        });
    }
    text.push_str(if vi { ": bớt " } else { ": " });
    text.push_str(&amount);
    if !vi {
        text.push_str(" less");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viet_so_tien_va_phan_tram() {
        let (vi, en) = (Language::Vietnamese, Language::English);
        assert_eq!(money(1_234_567, Currency::VND, vi), "1.234.567 đ");
        assert_eq!(money(999, Currency::VND, en), "VND 999");
        assert_eq!(money(123_450, Currency::USD, vi), "1.234,50 USD");
        assert_eq!(money(5, Currency::USD, en), "USD 0.05");
        assert_eq!(money(-100_000, Currency::VND, vi), "-100.000 đ");
        assert_eq!(
            [1000, 750, 1205, 10_000].map(|one| percent(one, vi)),
            ["10%", "7,5%", "12,05%", "100%"]
        );
        assert_eq!(percent(1205, en), "12.05%");
        assert_eq!(
            ["vi", "vi-VN", "en", "ja"].map(|one| Language::of(Some(one))),
            [vi, vi, en, en]
        );
        assert_eq!(Language::of(None), vi);
    }
}
