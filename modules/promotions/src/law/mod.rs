//! Luật về khuyến mại, dạng dữ liệu có ngày hiệu lực đi kèm chương trình (`vn.json`): không cửa hàng nào sửa được, và đổi luật là một bản phát hành có người xem lại. Căn cứ, cách hiểu
//! và mốc phải tra lại: `docs/DECISIONS.md`, mục Module `promotions`.
//!
//! Ngày luôn là ngày ở Việt Nam. Ngày không có dòng nào là lỗi, không đoán.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Date;
use serde::Deserialize;

use crate::engine::Benefit;

/// Câu chữ theo ngôn ngữ: `vi`, `en`.
pub(crate) type Names = BTreeMap<String, String>;

/// Hình thức khuyến mại theo luật: hạn mức khác nhau.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Form {
    /// Bán với giá thấp hơn giá trước đó.
    PriceCut,
    /// Hàng hay dịch vụ (cả giao hàng) không thu tiền, kèm việc mua.
    Gift,
}

impl Form {
    pub(crate) fn of(benefit: &Benefit) -> Form {
        match benefit {
            Benefit::Percent(_)
            | Benefit::Amount(_)
            | Benefit::AmountEach(_)
            | Benefit::Tiers { .. } => Form::PriceCut,
            Benefit::BuyGet { .. } | Benefit::ShippingPercent(_) | Benefit::ShippingAmount(_) => {
                Form::Gift
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Source {
    pub code: String,
    pub title: String,
    pub url: String,
}

/// Căn cứ của một điều.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Basis {
    pub source: String,
    pub article: String,
    pub names: Names,
}

#[derive(Debug, Clone, Deserialize)]
struct Span {
    from: String,
    /// Tới hết ngày này; `None`: chưa có hạn.
    to: Option<String>,
}

impl Span {
    fn has(&self, day: &str) -> bool {
        self.from.as_str() <= day && self.to.as_deref().is_none_or(|to| day <= to)
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Cap {
    form: Form,
    share: String,
    #[serde(flatten)]
    span: Span,
    #[serde(flatten)]
    basis: Basis,
}

/// Trường hợp được vượt hạn mức.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Exemption {
    pub code: String,
    forms: Vec<Form>,
    /// `None`: không còn hạn mức.
    share: Option<String>,
    /// Chỉ trong các đợt có tên trong gói.
    pub within_periods: bool,
    pub needs_reference: bool,
    #[serde(flatten)]
    span: Span,
    #[serde(flatten)]
    pub basis: Basis,
}

/// Một đợt khuyến mại tập trung.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Period {
    #[serde(flatten)]
    span: Span,
    #[serde(flatten)]
    pub basis: Basis,
}

impl Period {
    pub(crate) fn from(&self) -> &str {
        &self.span.from
    }

    pub(crate) fn to(&self) -> &str {
        self.span.to.as_deref().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Procedure {
    forms: Vec<Form>,
    needs_notice: bool,
    #[serde(flatten)]
    span: Span,
    #[serde(flatten)]
    basis: Basis,
}

/// Nhóm hàng không được khuyến mại, cũng không được dùng để khuyến mại.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Banned {
    groups: Vec<String>,
    #[serde(flatten)]
    span: Span,
    #[serde(flatten)]
    pub basis: Basis,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Duties {
    pub disclosure: Basis,
    pub limits: Basis,
    pub early_stop: Basis,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Pack {
    pub reviewed: String,
    pub sources: Vec<Source>,
    caps: Vec<Cap>,
    pub exemptions: Vec<Exemption>,
    pub periods: Vec<Period>,
    procedures: Vec<Procedure>,
    pub banned: Vec<Banned>,
    pub duties: Duties,
}

/// Không khai trường hợp nào.
pub(crate) const NO_EXEMPTION: &str = "none";

pub(crate) fn pack() -> Result<&'static Pack, Error> {
    static PACK: OnceLock<Result<Pack, String>> = OnceLock::new();
    let read = || serde_json::from_str(include_str!("vn.json")).map_err(|error| error.to_string());
    PACK.get_or_init(read).as_ref().map_err(|error| Error::internal(error.clone()))
}

fn text(day: Date) -> String {
    day.format("%Y-%m-%d")
}

fn share(raw: &str) -> Result<i32, Error> {
    let share = crate::text::percent("share", raw, &mut Vec::new());
    share.ok_or_else(|| Error::internal("a limit of the law pack is not a percentage"))
}

/// Hạn mức thường của hình thức `form` vào ngày `day`, và căn cứ của nó.
pub(crate) fn plain_cap(form: Form, day: Date) -> Result<(i32, &'static Basis), Error> {
    let day = text(day);
    let cap = pack()?.caps.iter().find(|cap| cap.form == form && cap.span.has(&day));
    let cap = cap.ok_or_else(|| Error::internal("the law pack sets no limit for this day"))?;
    Ok((share(&cap.share)?, &cap.basis))
}

pub(crate) fn exemption(code: &str) -> Result<Option<&'static Exemption>, Error> {
    Ok(pack()?.exemptions.iter().find(|one| one.code == code))
}

/// Ngày `day` nằm trong một đợt khuyến mại tập trung.
pub(crate) fn in_period(day: Date) -> Result<bool, Error> {
    let day = text(day);
    Ok(pack()?.periods.iter().any(|period| period.span.has(&day)))
}

/// Hạn mức áp dụng vào ngày `day` cho chương trình khai `code`, theo phần vạn; `None`: không có hạn mức.
pub(crate) fn cap(form: Form, code: &str, day: Date) -> Result<Option<i32>, Error> {
    let usual = plain_cap(form, day)?.0;
    let known = exemption(code)?.filter(|one| one.forms.contains(&form));
    let Some(known) = known.filter(|one| one.span.has(&text(day))) else { return Ok(Some(usual)) };
    if known.within_periods && !in_period(day)? {
        return Ok(Some(usual));
    }
    known.share.as_deref().map(share).transpose()
}

pub(crate) fn banned_groups(day: Date) -> Result<BTreeSet<&'static str>, Error> {
    let day = text(day);
    let open = pack()?.banned.iter().filter(|one| one.span.has(&day));
    Ok(open.flat_map(|one| &one.groups).map(String::as_str).collect())
}

/// Vì sao hàng thuộc các nhóm `groups` không được khuyến mại.
pub(crate) fn ban_of(groups: &[String], day: Date) -> Result<Option<&'static Basis>, Error> {
    let day = text(day);
    let mut open = pack()?.banned.iter().filter(|one| one.span.has(&day));
    Ok(open.find(|one| one.groups.iter().any(|group| groups.contains(group))).map(|one| &one.basis))
}

/// Có phải thông báo cho cơ quan nhà nước trước khi chạy không, và căn cứ.
pub(crate) fn notice(form: Form, day: Date) -> Result<(bool, &'static Basis), Error> {
    let day = text(day);
    let mut open = pack()?.procedures.iter().filter(|one| one.span.has(&day));
    let found = open.find(|one| one.forms.contains(&form));
    let found =
        found.ok_or_else(|| Error::internal("the law pack sets no procedure for this day"))?;
    Ok((found.needs_notice, &found.basis))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> Date {
        Date::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn han_muc_theo_ngay_va_loi_khai() {
        let of = |form: Form, code: &str, on: &str| cap(form, code, day(on)).unwrap();
        assert_eq!(
            of(Form::PriceCut, "none", "2026-12-20"),
            Some(5000),
            "trong đợt mà không khai thì vẫn 50%"
        );
        for (on, share) in [
            ("2026-11-30", 5000),
            ("2026-12-01", 10_000),
            ("2027-01-05", 10_000),
            ("2027-01-06", 5000),
            ("2027-01-07", 10_000),
            ("2027-02-05", 10_000),
            ("2027-02-06", 5000),
        ] {
            assert_eq!(of(Form::PriceCut, "concentrated_period", on), Some(share), "{on}");
            assert_eq!(of(Form::Gift, "concentrated_period", on), Some(share), "{on}");
        }
        assert_eq!(of(Form::Gift, "official_program", "2027-01-06"), Some(10_000));
        // Thực phẩm tươi sống chỉ được miễn hạn mức GIẢM GIÁ; giá vốn món tặng chỉ nói về quà.
        assert_eq!(
            [
                of(Form::PriceCut, "fresh_food", "2027-03-01"),
                of(Form::Gift, "fresh_food", "2027-03-01")
            ],
            [None, Some(5000)]
        );
        assert_eq!(
            [
                of(Form::PriceCut, "gift_at_cost", "2027-03-01"),
                of(Form::Gift, "gift_at_cost", "2027-03-01")
            ],
            [Some(5000), None]
        );
        assert!(
            cap(Form::PriceCut, "none", day("2020-01-01")).is_err(),
            "không đoán ngày chưa có quy định trong gói"
        );
    }

    #[test]
    fn goi_luat_day_du_va_nhat_quan() {
        let pack = pack().unwrap();
        let known: BTreeSet<&str> = pack.sources.iter().map(|one| one.code.as_str()).collect();
        let duties = [&pack.duties.disclosure, &pack.duties.limits, &pack.duties.early_stop];
        let all = pack
            .caps
            .iter()
            .map(|one| &one.basis)
            .chain(pack.exemptions.iter().map(|one| &one.basis))
            .chain(pack.periods.iter().map(|one| &one.basis))
            .chain(pack.procedures.iter().map(|one| &one.basis))
            .chain(pack.banned.iter().map(|one| &one.basis))
            .chain(duties);
        for basis in all {
            assert!(known.contains(basis.source.as_str()), "{basis:?}");
            assert_eq!(basis.names.keys().map(String::as_str).collect::<Vec<_>>(), ["en", "vi"]);
        }
        for period in &pack.periods {
            assert!(period.from() <= period.to(), "{period:?}");
        }
        for one in &pack.exemptions {
            assert!(one.share.as_deref().is_none_or(|raw| share(raw).is_ok()));
        }
        // Nhóm hàng phải đúng mã của gói luật bên `catalog`: gõ sai một chữ là hàng cấm lại được khuyến mại.
        let groups = include_str!("../../../catalog/src/rules/pack/vn.json");
        let labels = include_str!("../../../catalog/src/rules/pack/vn-labels.json");
        for group in pack.banned.iter().flat_map(|one| &one.groups) {
            let code = format!("\"code\": \"{group}\"");
            assert!(groups.contains(&code) || labels.contains(&code), "{group}");
        }
        assert!(!notice(Form::Gift, day("2026-12-26")).unwrap().0);
    }
}
