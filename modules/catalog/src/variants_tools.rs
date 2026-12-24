//! Tool MCP của số đo biến thể và bảo hành: cùng service, permission, mã lỗi với REST. Đầu vào phẳng, như `crate::tools`.

use std::sync::Arc;

use autoxide_kernel::error::FieldError;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use serde::Deserialize;
use uuid::Uuid;

use crate::permissions::{CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;
use crate::products_edit::{Edit, VariantChanges};
use crate::tools::{edit_tool, invalid};
use crate::variants_facts::{FactChanges, NetInput, TermInput};
use crate::variants_warranty::{WarrantyEdit, WarrantyTextInput};

/// Measures of a variant; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetVariantMeasuresInput {
    /// Id of the product, of the kind `physical`.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    variant_id: Uuid,
    /// What it contains, packaging excluded: a whole number, 1 to 1000000 (1.5 litres is `1500` with `ml`). Goes with
    /// `net_unit`.
    net_value: Option<i32>,
    /// `mg`, `g`, `kg`, `ml`, `l`, `m3`, `mm`, `cm`, `m`, `cm2`, `m2` or `piece`.
    net_unit: Option<String>,
    /// Packs of that size inside; omitted: 1.
    net_count: Option<i32>,
    /// How long it keeps from the date of manufacture. Goes with `shelf_life_unit`.
    shelf_life_value: Option<i32>,
    /// `day`, `month` or `year`.
    shelf_life_unit: Option<String>,
    /// The warehouse records the lot number.
    track_lots: Option<bool>,
    /// The warehouse records the serial number of each item.
    track_serials: Option<bool>,
    /// The warehouse records the expiry date; needs `track_lots` or `track_serials`.
    track_expiry: Option<bool>,
}

/// The warranty of a product; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetWarrantyInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    /// `false` states that there is no warranty; leave the rest out.
    covered: Option<bool>,
    /// How long it lasts. Goes with `term_unit`; required the first time.
    term_value: Option<i32>,
    /// `day`, `month` or `year`.
    term_unit: Option<String>,
    /// It runs from the `purchase`, the `delivery` (default) or the `activation`.
    starts: Option<String>,
    /// Language of the texts below, e.g. `vi`. Required when you send one.
    locale: Option<String>,
    /// Where to bring the goods.
    place: Option<String>,
    /// What it covers and how it is carried out.
    conditions: Option<String>,
    /// What it does not cover.
    exclusions: Option<String>,
}

fn term(
    field: &'static str,
    value: Option<i32>,
    unit: Option<String>,
) -> Result<Option<TermInput>, autoxide_kernel::error::Error> {
    match (value, unit) {
        (None, None) => Ok(None),
        (Some(value), Some(unit)) => Ok(Some(TermInput { value, unit })),
        _ => Err(invalid(FieldError::new(field, "required", "a number and its unit go together"))),
    }
}

pub(crate) fn all(service: &Arc<ProductService>) -> Vec<Tool> {
    vec![
        edit_tool(
            service,
            "set_variant_measures",
            "Set the net content, the shelf life and what the warehouse records (lots, serial numbers, expiry dates) of a \
             variant. The label on the product page takes them from here: do not also fill in the attributes `dinh-luong` or \
             `han-dung`. Send the `version` you read. Returns the product with its new `version`.",
            |input: SetVariantMeasuresInput| {
                let net = term("net_value", input.net_value, input.net_unit)?;
                if net.is_none() && input.net_count.is_some() {
                    return Err(invalid(FieldError::new("net_value", "required", "a number and its unit go together")));
                }
                let count = input.net_count.unwrap_or(1);
                let net = net.map(|net| NetInput { value: net.value, unit: net.unit, count });
                let shelf_life =
                    term("shelf_life_value", input.shelf_life_value, input.shelf_life_unit)?;
                let facts = FactChanges {
                    net: net.map(Some),
                    shelf_life: shelf_life.map(Some),
                    track_lots: input.track_lots,
                    track_serials: input.track_serials,
                    track_expiry: input.track_expiry,
                };
                let changes = VariantChanges { facts, ..VariantChanges::default() };
                Ok((input.id, input.version, Edit::Variant(input.variant_id, changes)))
            },
        )
        .idempotent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
        edit_tool(
            service,
            "set_warranty",
            "Set the warranty of a product: how long, from when, and in one language where, what it covers and what it does \
             not. The product page shows it. Send the `version` you read. Returns the product with its new `version`.",
            |input: SetWarrantyInput| {
                let term = term("term_value", input.term_value, input.term_unit)?;
                let texts = [&input.place, &input.conditions, &input.exclusions];
                let any = texts.iter().any(|text| text.is_some());
                if any && input.locale.is_none() {
                    return Err(invalid(FieldError::new("locale", "required", "is required with a text: the language of it")));
                }
                let edit = if input.covered == Some(false) && term.is_none() && !any {
                    WarrantyEdit::NotCovered
                } else {
                    let text = input.locale.filter(|_| any).map(|locale| WarrantyTextInput {
                        locale,
                        place: input.place,
                        conditions: input.conditions,
                        exclusions: input.exclusions,
                    });
                    WarrantyEdit::Covered {
                        replace: false,
                        covered: input.covered.unwrap_or(true),
                        term,
                        starts: input.starts,
                        texts: text.into_iter().collect(),
                    }
                };
                Ok((input.id, input.version, Edit::Warranty(edit)))
            },
        )
        .idempotent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
    ]
}
