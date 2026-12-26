//! Số đo và cách kho theo dõi của một biến thể: lượng tịnh, hạn dùng kể từ ngày sản xuất, theo lô / serial / hạn dùng. Chỉ hàng hữu hình
//! có chúng; combo thì hỏi từng món.
//!
//! - **Số nguyên + đơn vị, không bao giờ số lẻ:** 1,5 lít là 1500 ml. Mỗi đơn vị quy về đơn vị gốc của loại đo bằng một phép nhân nguyên, nên
//!   so được hai cỡ mà không làm tròn. Giá theo đơn vị ([`NetContent::price_per`]) chia tiền bằng `modules_money`, chỉ để hiện.
//! - Cân nặng và kích thước để GIAO HÀNG là cột có từ m0003 (`products::Size`), khác lượng tịnh.
//! - Lô, serial, ngày hết hạn cụ thể là của kho (`inventory`); ở đây chỉ nói kho phải hỏi gì khi nhập.

use autoxide_kernel::error::{Error, FieldError};
use modules_money::{Money, RoundingMode, unit_price};

use crate::entity::Variant;
use crate::prices::AMOUNT_MAX;
use crate::products::{Kind, ProductFull};
use crate::products_edit::Patch;

/// Trần của một số đo và của số gói. Tổng ở đơn vị gốc dưới 2^53 nên JSON giữ đúng.
pub(crate) const VALUE_MAX: i32 = 1_000_000;
pub(crate) const COUNT_MAX: i32 = 1_000;
/// Trần của thời hạn, theo từng đơn vị: 100 năm.
const YEARS_MAX: i32 = 100;

/// Đơn vị của lượng tịnh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unit {
    pub code: &'static str,
    /// Đơn vị gốc của loại đo, và một đơn vị này bằng bao nhiêu đơn vị gốc.
    pub base: &'static str,
    factor: i64,
    /// Đơn vị để nói giá: đồng/kg, đồng/l… cho mọi cỡ, để hai cỡ so được với nhau.
    per: &'static str,
    /// Ký hiệu trên trang tiếng Việt, tiếng Anh.
    vi: &'static str,
    en: &'static str,
}

const fn unit(
    code: &'static str,
    base: &'static str,
    factor: i64,
    per: &'static str,
    vi: &'static str,
    en: &'static str,
) -> Unit {
    Unit { code, base, factor, per, vi, en }
}

pub(crate) const MASS: &str = "mg";

pub(crate) const UNITS: [Unit; 12] = [
    unit("mg", MASS, 1, "kg", "mg", "mg"),
    unit("g", MASS, 1_000, "kg", "g", "g"),
    unit("kg", MASS, 1_000_000, "kg", "kg", "kg"),
    unit("ml", "ml", 1, "l", "ml", "ml"),
    unit("l", "ml", 1_000, "l", "l", "l"),
    unit("m3", "ml", 1_000_000, "m3", "m³", "m³"),
    unit("mm", "mm", 1, "m", "mm", "mm"),
    unit("cm", "mm", 10, "m", "cm", "cm"),
    unit("m", "mm", 1_000, "m", "m", "m"),
    unit("cm2", "cm2", 1, "m2", "cm²", "cm²"),
    unit("m2", "cm2", 10_000, "m2", "m²", "m²"),
    unit("piece", "piece", 1, "piece", "cái", "pcs"),
];

impl Unit {
    pub(crate) fn parse(code: &str) -> Option<&'static Unit> {
        UNITS.iter().find(|unit| unit.code == code)
    }
}

/// Lượng tịnh: `count` gói, mỗi gói `value` đơn vị (`6 × 330 ml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NetContent {
    pub value: i32,
    pub unit: &'static Unit,
    pub count: i32,
}

impl NetContent {
    /// Tổng, ở đơn vị gốc.
    pub(crate) fn base_total(self) -> i64 {
        i64::from(self.value) * i64::from(self.count) * self.unit.factor
    }

    /// Giá của một đơn vị lớn (kg, l, m…) khi cả lượng này giá `amount`, làm tròn nửa lên tới đơn vị nhỏ nhất của tiền, và đơn vị đó. Chỉ để
    /// hiện và so cỡ, nhân ngược lại không ra giá. `None`: quá trần của một số tiền, hay làm tròn thành 0 mà hàng không miễn phí.
    pub(crate) fn price_per(self, amount: Money) -> Option<(i64, &'static str)> {
        let per = Unit::parse(self.unit.per)?;
        let price = unit_price(amount, self.base_total(), per.factor, RoundingMode::HalfUp).ok()?;
        let shown = price.minor() <= AMOUNT_MAX && (amount.is_zero() || !price.is_zero());
        shown.then_some((price.minor(), per.code))
    }

    /// Bằng chữ cho người mua.
    pub(crate) fn words(self, locale: &str) -> String {
        let unit = if is_vietnamese(locale) { self.unit.vi } else { self.unit.en };
        match self.count {
            1 => format!("{} {unit}", self.value),
            count => format!("{count} × {} {unit}", self.value),
        }
    }

    /// Ô của file: `500 g`, `6x330 ml`.
    pub(crate) fn cell(self) -> String {
        match self.count {
            1 => format!("{} {}", self.value, self.unit.code),
            count => format!("{count}x{} {}", self.value, self.unit.code),
        }
    }
}

pub(crate) fn is_vietnamese(locale: &str) -> bool {
    locale == "vi" || locale.starts_with("vi-")
}

/// Đơn vị của một khoảng thời gian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Period {
    Day,
    Month,
    Year,
}

impl Period {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Period::Day => "day",
            Period::Month => "month",
            Period::Year => "year",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        [Period::Day, Period::Month, Period::Year].into_iter().find(|one| one.as_str() == raw)
    }

    fn max(self) -> i32 {
        match self {
            Period::Day => YEARS_MAX * 365,
            Period::Month => YEARS_MAX * 12,
            Period::Year => YEARS_MAX,
        }
    }
}

/// Khoảng thời gian: 12 tháng.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Term {
    pub value: i32,
    pub unit: Period,
}

impl Term {
    pub(crate) fn words(self, locale: &str) -> String {
        let value = self.value;
        if is_vietnamese(locale) {
            let unit = match self.unit {
                Period::Day => "ngày",
                Period::Month => "tháng",
                Period::Year => "năm",
            };
            return format!("{value} {unit}");
        }
        let plural = if value == 1 { "" } else { "s" };
        format!("{value} {}{plural}", self.unit.as_str())
    }

    pub(crate) fn cell(self) -> String {
        format!("{} {}", self.value, self.unit.as_str())
    }

    /// Kiểm khoảng gửi lên; trường lỗi: `field`.
    pub(crate) fn check(
        field: &'static str,
        given: &TermInput,
        problems: &mut Vec<FieldError>,
    ) -> Option<Term> {
        let Some(unit) = Period::parse(&given.unit) else {
            problems.push(FieldError::new(
                field,
                "unit",
                "the unit must be `day`, `month` or `year`",
            ));
            return None;
        };
        if !(1..=unit.max()).contains(&given.value) {
            let error = FieldError::new(field, "range", "must be 1 to {max}");
            problems.push(error.with_param("max", unit.max()));
            return None;
        }
        Some(Term { value: given.value, unit })
    }
}

/// Kho phải theo dõi gì khi nhập, xuất hàng.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tracking {
    pub lots: bool,
    pub serials: bool,
    pub expiry: bool,
}

impl Tracking {
    /// Ô của file: `lots|expiry`; không theo dõi gì là `none`.
    pub(crate) fn cell(self) -> String {
        let all = [(self.lots, "lots"), (self.serials, "serials"), (self.expiry, "expiry")];
        let on: Vec<&str> = all.into_iter().filter(|(on, _)| *on).map(|(_, name)| name).collect();
        if on.is_empty() { "none".to_owned() } else { on.join("|") }
    }
}

/// Mọi số đo của một biến thể, đã kiểm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub net: Option<NetContent>,
    pub shelf_life: Option<Term>,
    pub tracking: Tracking,
}

impl Facts {
    pub(crate) fn of(row: &Variant) -> Facts {
        let net = || {
            let unit = Unit::parse(row.net_unit.as_deref()?)?;
            Some(NetContent { value: row.net_value?, unit, count: row.net_count.unwrap_or(1) })
        };
        let shelf_life = || {
            let unit = Period::parse(row.shelf_life_unit.as_deref()?)?;
            Some(Term { value: row.shelf_life_value?, unit })
        };
        let (lots, serials) = (row.track_lots, row.track_serials);
        let tracking = Tracking { lots, serials, expiry: row.track_expiry };
        Facts { net: net(), shelf_life: shelf_life(), tracking }
    }

    fn store(self, row: &mut Variant) {
        row.net_value = self.net.map(|net| net.value);
        row.net_unit = self.net.map(|net| net.unit.code.to_owned());
        row.net_count = self.net.map(|net| net.count);
        row.shelf_life_value = self.shelf_life.map(|term| term.value);
        row.shelf_life_unit = self.shelf_life.map(|term| term.unit.as_str().to_owned());
        row.track_lots = self.tracking.lots;
        row.track_serials = self.tracking.serials;
        row.track_expiry = self.tracking.expiry;
    }
}

/// Lượng tịnh gửi lên, chưa kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NetInput {
    pub value: i32,
    pub unit: String,
    pub count: i32,
}

/// Khoảng thời gian gửi lên, chưa kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TermInput {
    pub value: i32,
    pub unit: String,
}

/// Số đo gửi lên. Trường vắng là giữ nguyên (biến thể mới: chưa khai).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FactChanges {
    pub net: Patch<NetInput>,
    pub shelf_life: Patch<TermInput>,
    pub track_lots: Option<bool>,
    pub track_serials: Option<bool>,
    pub track_expiry: Option<bool>,
}

fn check_net(given: &NetInput, problems: &mut Vec<FieldError>) -> Option<NetContent> {
    let before = problems.len();
    if !(1..=VALUE_MAX).contains(&given.value) {
        let error = FieldError::new("variants.net_content", "range", "must be 1 to {max}");
        problems.push(error.with_param("max", VALUE_MAX));
    }
    if !(1..=COUNT_MAX).contains(&given.count) {
        let error =
            FieldError::new("variants.net_content", "count", "must have 1 to {max} packs inside");
        problems.push(error.with_param("max", COUNT_MAX));
    }
    let unit = Unit::parse(&given.unit);
    if unit.is_none() {
        let codes: Vec<&str> = UNITS.iter().map(|unit| unit.code).collect();
        problems.push(
            FieldError::new("variants.net_content", "unit", "the unit must be one of {units}")
                .with_param("units", codes.join(", ")),
        );
    }
    let unit = unit.filter(|_| problems.len() == before)?;
    Some(NetContent { value: given.value, unit, count: given.count })
}

/// Áp `changes` vào dòng biến thể `row`.
pub(crate) fn apply(row: &mut Variant, changes: &FactChanges, problems: &mut Vec<FieldError>) {
    let mut facts = Facts::of(row);
    if let Some(net) = &changes.net {
        facts.net = net.as_ref().and_then(|net| check_net(net, problems));
    }
    if let Some(term) = &changes.shelf_life {
        let term = term.as_ref();
        facts.shelf_life = term.and_then(|term| Term::check("variants.shelf_life", term, problems));
    }
    let tracking = &mut facts.tracking;
    tracking.lots = changes.track_lots.unwrap_or(tracking.lots);
    tracking.serials = changes.track_serials.unwrap_or(tracking.serials);
    tracking.expiry = changes.track_expiry.unwrap_or(tracking.expiry);
    // Ngày hết hạn là của một lô hay của một chiếc: không theo dõi hai thứ đó thì kho không có chỗ ghi nó.
    if tracking.expiry && !tracking.lots && !tracking.serials {
        problems.push(FieldError::new(
            "variants.track_expiry",
            "needs_lots",
            "needs `track_lots` or `track_serials`: an expiry date belongs to a lot or to one item",
        ));
    }
    facts.store(row);
}

/// Chỉ hàng hữu hình có số đo và cách theo dõi: dịch vụ, hàng số không vào kho, combo thì kho trừ theo món.
pub(crate) fn ensure_fits(full: &ProductFull) -> Result<(), Error> {
    if full.product.kind == Kind::Physical.as_str() {
        return Ok(());
    }
    let stated = full.variants.iter().find(|one| Facts::of(&one.row) != Facts::default());
    let Some(variant) = stated else { return Ok(()) };
    Err(Error::conflict(
        "catalog.physical_only",
        "Only a product of the kind `physical` has a net content, a shelf life or tracking of lots, serials and expiry; \
         the variant `{sku}` has one of them.",
    )
    .with_param("sku", &variant.row.sku))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quy_ve_don_vi_goc_khong_lam_tron() {
        let net =
            |value, unit, count| NetContent { value, unit: Unit::parse(unit).unwrap(), count };
        assert_eq!(net(1, "kg", 1).base_total(), net(1000, "g", 1).base_total());
        assert_eq!(net(330, "ml", 6).base_total(), 1_980);
        assert_eq!(net(2, "m2", 1).base_total(), 20_000);
        for unit in &UNITS {
            let most = net(VALUE_MAX, unit.code, COUNT_MAX).base_total();
            assert!(most > 0 && most < 1 << 53, "{}", unit.code);
            assert_eq!(Unit::parse(unit.base).unwrap().factor, 1, "{}", unit.code);
        }
        assert_eq!(net(330, "ml", 6).words("vi"), "6 × 330 ml");
        assert_eq!(
            (net(3, "piece", 1).words("vi"), net(3, "piece", 1).words("en")),
            ("3 cái".into(), "3 pcs".into())
        );
        assert_eq!(Term { value: 1, unit: Period::Year }.words("en"), "1 year");
    }
}
