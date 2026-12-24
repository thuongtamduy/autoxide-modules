//! Một dòng của file sản phẩm, phần không cần database: đọc và kiểm từng ô. Ghi dòng đó: `product_rows.rs`.

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::imports::{ImportColumn, ImportRow};
use uuid::Uuid;

use super::attribute_cells::{self, Values};
use super::cells::{self, Named};
use super::columns;
use super::measure_cells::{self, WarrantyCells};
use super::seo_cells::SeoCells;
use crate::categories::fail_if;
use crate::config::{Shop, canonical};
use crate::products::{Kind, Size};
use crate::variants_facts::FactChanges;

/// Một dòng đã đọc xong phần không cần database.
#[derive(Debug, Clone)]
pub(super) struct ProductLine {
    pub(super) shop: Shop,
    /// Số dòng trong file.
    pub(super) number: u64,
    pub(super) sku: String,
    pub(super) slug: Option<String>,
    pub(super) locale: String,
    pub(super) name: Option<String>,
    pub(super) summary: Option<String>,
    pub(super) description: Option<String>,
    pub(super) unit: Option<String>,
    pub(super) kind: Option<Kind>,
    pub(super) brand: Option<String>,
    pub(super) categories: Option<Vec<String>>,
    pub(super) tax_category: Option<String>,
    pub(super) org_id: Option<Uuid>,
    /// (tuỳ chọn, giá trị) của các cặp cột có điền.
    pub(super) options: Vec<(Named, Named)>,
    pub(super) barcode: Option<String>,
    pub(super) active: Option<bool>,
    pub(super) size: Size,
    pub(super) facts: FactChanges,
    pub(super) warranty: WarrantyCells,
    pub(super) currency: Option<String>,
    pub(super) price: Option<i64>,
    pub(super) tax_included: Option<bool>,
    pub(super) version: Option<String>,
    pub(super) attributes: Option<Values>,
    pub(super) variant_attributes: Option<Values>,
    pub(super) seo: SeoCells,
}

/// Ô của cột `column`, đã gỡ dấu chặn công thức.
pub(super) fn cell(row: &ImportRow, column: &str) -> Option<String> {
    row.text(column).map(cells::unguard).filter(|value| !value.is_empty())
}

pub(super) fn uuid_cell(
    row: &ImportRow,
    column: &'static str,
    problems: &mut Vec<FieldError>,
) -> Option<Uuid> {
    let value = cell(row, column)?;
    let parsed = Uuid::parse_str(&value).ok();
    if parsed.is_none() {
        problems.push(FieldError::new(
            column,
            "uuid",
            "must be the id of an organization unit; leave it empty for your only unit",
        ));
    }
    parsed
}

/// Ô có ký tự điều khiển (trừ xuống dòng, tab) bị từ chối TRƯỚC mọi việc khác: PostgreSQL không nhận ký tự NUL, và một
/// câu tra hay một câu báo lỗi mang nó sẽ làm cả lượt hỏng.
pub(super) fn plain_cells(row: &ImportRow, columns: &[ImportColumn]) -> Result<(), Error> {
    let bad_cells = columns.iter().filter(|column| {
        row.text(column.name()).is_some_and(|value| {
            value.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        })
    });
    fail_if(
        bad_cells
            .map(|column| {
                FieldError::new(column.name(), "characters", "must not contain control characters")
            })
            .collect(),
    )
}

pub(super) fn locale_cell(row: &ImportRow, shop: &Shop) -> String {
    cell(row, "locale").map_or_else(|| shop.default_locale.clone(), |given| canonical(&given))
}

/// Phiên bản như ghi trong file. Có chữ `v` để bảng tính không coi là số (16 chữ số thì Excel làm tròn).
pub(super) fn version_cell(updated_at: Timestamp) -> String {
    format!("v{}", updated_at.as_unix_micros())
}

pub(super) fn parse(row: &ImportRow, shop: Shop, seo: SeoCells) -> Result<ProductLine, Error> {
    plain_cells(row, &columns::PRODUCT)?;
    let mut problems = Vec::new();
    let number = |column: &'static str, problems: &mut Vec<FieldError>| {
        cells::whole(column, cell(row, column).as_deref(), problems)
    };
    let small = |column: &'static str, problems: &mut Vec<FieldError>| {
        number(column, problems).map(|value| i32::try_from(value).unwrap_or(i32::MAX))
    };
    let size = Size {
        weight_grams: small("weight_grams", &mut problems),
        length_mm: small("length_mm", &mut problems),
        width_mm: small("width_mm", &mut problems),
        height_mm: small("height_mm", &mut problems),
    };
    let price = number("price", &mut problems);
    let tax_included =
        cells::yes_no("tax_included", cell(row, "tax_included").as_deref(), &mut problems);
    if price.is_none() && cell(row, "price").is_none() && tax_included.is_some() {
        problems.push(FieldError::new(
            "tax_included",
            "needs_price",
            "goes with `price`: fill the price of the row too",
        ));
    }
    let kind = cell(row, "kind").and_then(|given| {
        let kind = Kind::parse(&given.to_ascii_lowercase());
        if kind.is_none() {
            problems.push(FieldError::new(
                "kind",
                "invalid",
                "must be `physical`, `digital`, `service` or `bundle`",
            ));
        }
        kind
    });
    let mut options = Vec::new();
    for (option, value) in [("option1", "value1"), ("option2", "value2"), ("option3", "value3")] {
        match (cell(row, option), cell(row, value)) {
            (Some(named), Some(chosen)) => {
                options.push((Named::parse(&named), Named::parse(&chosen)));
            }
            (None, None) => {}
            (given, _) => problems.push(FieldError::new(
                if given.is_some() { value } else { option },
                "required",
                "an option and its value go together: fill both cells or neither",
            )),
        }
    }
    let sku = cell(row, "sku").unwrap_or_default();
    let barcode = cell(row, "barcode");
    for (column, value) in [("sku", Some(&sku)), ("barcode", barcode.as_ref())] {
        if value.is_some_and(|value| cells::mangled_by_spreadsheet(value)) {
            problems.push(FieldError::new(
                column,
                "spreadsheet_number",
                "the spreadsheet turned this code into a number: format the column as text and type it again",
            ));
        }
    }
    let categories = cell(row, "categories").map(|given| {
        given.split('|').map(str::trim).filter(|key| !key.is_empty()).map(str::to_owned).collect()
    });
    let line = ProductLine {
        sku,
        slug: cell(row, "slug"),
        locale: locale_cell(row, &shop),
        name: cell(row, "name"),
        summary: cell(row, "summary"),
        description: cell(row, "description"),
        unit: cell(row, "unit"),
        kind,
        brand: cell(row, "brand"),
        categories,
        tax_category: cell(row, "tax_category"),
        org_id: uuid_cell(row, "org_id", &mut problems),
        options,
        barcode,
        active: cells::yes_no("active", cell(row, "active").as_deref(), &mut problems),
        size,
        facts: measure_cells::facts(row, &mut problems),
        warranty: measure_cells::warranty(row, &mut problems),
        currency: cell(row, "currency"),
        price,
        tax_included,
        version: cell(row, "version"),
        attributes: attribute_cells::parse(
            "attributes",
            cell(row, "attributes").as_deref(),
            &mut problems,
        ),
        variant_attributes: attribute_cells::parse(
            "variant_attributes",
            cell(row, "variant_attributes").as_deref(),
            &mut problems,
        ),
        seo,
        shop,
        number: row.number(),
    };
    fail_if(problems)?;
    Ok(line)
}
