//! Ô số đo của biến thể (`net_content`, `shelf_life`, `tracking`) và bảo hành của sản phẩm (`warranty`, ba cột chữ theo ngôn ngữ). Ô trống
//! là giữ nguyên, như mọi cột.

use autoxide_kernel::error::FieldError;
use autoxide_kernel::unstable::imports::ImportRow;

use super::product_line::cell;
use crate::products::{ProductFull, VariantFull};
use crate::variants_facts::{FactChanges, Facts, NetInput, TermInput};
use crate::variants_warranty::{Warranty, WarrantyEdit, WarrantyTextInput};

/// Ô của bảo hành trong một dòng.
#[derive(Debug, Clone, Default)]
pub(super) struct WarrantyCells {
    none: bool,
    term: Option<TermInput>,
    starts: Option<String>,
    place: Option<String>,
    conditions: Option<String>,
    exclusions: Option<String>,
}

/// `12 month` → (12, `month`).
fn number_and_unit(text: &str) -> Option<(i32, String)> {
    let text = text.trim();
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (value, unit) = text.split_at_checked(digits)?;
    let unit = unit.trim().to_ascii_lowercase();
    Some((value.parse().ok()?, unit))
        .filter(|(_, unit)| unit.starts_with(|c: char| c.is_ascii_alphabetic()))
}

pub(super) fn facts(row: &ImportRow, problems: &mut Vec<FieldError>) -> FactChanges {
    let mut facts = FactChanges::default();
    if let Some(given) = cell(row, "net_content") {
        // `6x330 ml`, `6 × 330 ml`, `500 g`.
        let (count, rest) = match given.split_once(['x', 'X', '×']) {
            Some((count, rest)) => (count.trim().parse().ok(), rest),
            None => (Some(1), given.as_str()),
        };
        match count.zip(number_and_unit(rest)) {
            Some((count, (value, unit))) => facts.net = Some(Some(NetInput { value, unit, count })),
            None => problems.push(FieldError::new(
                "net_content",
                "format",
                "write a whole number and a unit, such as `500 g`, or `6x330 ml` for six packs",
            )),
        }
    }
    if let Some(given) = cell(row, "shelf_life") {
        facts.shelf_life = term("shelf_life", &given, problems).map(Some);
    }
    if let Some(given) = cell(row, "tracking") {
        let given = given.to_ascii_lowercase();
        let named: Vec<&str> = given.split('|').map(str::trim).collect();
        let known = |name: &&str| ["lots", "serials", "expiry"].contains(name);
        if given != "none" && !named.iter().all(known) {
            problems.push(FieldError::new(
                "tracking",
                "invalid",
                "must be `none`, or `lots`, `serials`, `expiry` joined by `|`",
            ));
        }
        facts.track_lots = Some(named.contains(&"lots"));
        facts.track_serials = Some(named.contains(&"serials"));
        facts.track_expiry = Some(named.contains(&"expiry"));
    }
    facts
}

fn term(column: &'static str, given: &str, problems: &mut Vec<FieldError>) -> Option<TermInput> {
    let found = number_and_unit(given).map(|(value, unit)| TermInput { value, unit });
    if found.is_none() {
        problems.push(FieldError::new(
            column,
            "format",
            "write a whole number and `day`, `month` or `year`, such as `12 month`",
        ));
    }
    found
}

pub(super) fn warranty(row: &ImportRow, problems: &mut Vec<FieldError>) -> WarrantyCells {
    let mut cells = WarrantyCells {
        place: cell(row, "warranty_place"),
        conditions: cell(row, "warranty_conditions"),
        exclusions: cell(row, "warranty_exclusions"),
        ..WarrantyCells::default()
    };
    let Some(given) = cell(row, "warranty") else { return cells };
    if given.trim().eq_ignore_ascii_case("none") {
        cells.none = true;
        return cells;
    }
    let (length, starts) = match given.split_once('|') {
        Some((length, starts)) => (length, Some(starts.trim().to_ascii_lowercase())),
        None => (given.as_str(), None),
    };
    cells.term = term("warranty", length, problems);
    cells.starts = starts;
    cells
}

impl WarrantyCells {
    /// Lệnh sửa bảo hành mà dòng đòi; `None`: không ô nào.
    pub(super) fn edit(&self, locale: &str) -> Option<WarrantyEdit> {
        let text =
            [&self.place, &self.conditions, &self.exclusions].iter().any(|one| one.is_some());
        if self.none && !text {
            return Some(WarrantyEdit::NotCovered);
        }
        if !self.none && self.term.is_none() && !text {
            return None;
        }
        let texts = text.then(|| WarrantyTextInput {
            locale: locale.to_owned(),
            place: self.place.clone(),
            conditions: self.conditions.clone(),
            exclusions: self.exclusions.clone(),
        });
        Some(WarrantyEdit::Covered {
            replace: false,
            covered: !self.none,
            term: self.term.clone(),
            starts: self.starts.clone(),
            texts: texts.into_iter().collect(),
        })
    }
}

/// Bảy ô ghi ra file. `variant_row`, `product_row`, `text_row`: dòng này mang phần của biến thể, của sản phẩm, của ngôn ngữ `locale`.
pub(super) fn cells(
    full: &ProductFull,
    variant: &VariantFull,
    locale: &str,
    (variant_row, product_row, text_row): (bool, bool, bool),
) -> [String; 7] {
    let facts = variant_row.then(|| Facts::of(&variant.row));
    let warranty = full.warranty.as_ref();
    let length = |one: &Warranty| match one.term {
        Some((term, starts)) => format!("{}|{}", term.cell(), starts.as_str()),
        None => "none".to_owned(),
    };
    let text = warranty.filter(|_| text_row).and_then(|one| one.texts.get(locale)).cloned();
    let text = text.unwrap_or_default();
    [
        facts.and_then(|facts| facts.net).map(|net| net.cell()).unwrap_or_default(),
        facts.and_then(|facts| facts.shelf_life).map(|term| term.cell()).unwrap_or_default(),
        facts.map(|facts| facts.tracking.cell()).unwrap_or_default(),
        warranty.filter(|_| product_row).map(length).unwrap_or_default(),
        text.place,
        text.conditions,
        text.exclusions,
    ]
}
