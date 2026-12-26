//! Cột của file nhập / xuất: MỘT danh sách cho cả hai chiều, nên file xuất ra nhập lại được. Thêm cột (thuộc tính, SEO, giá
//! nâng cao) là thêm ở đây, ở phần đọc dòng (`rows`) và phần ghi dòng (`export`).
//!
//! Mọi cột là chữ: module tự đọc số, đúng / sai để lỗi nói được cách sửa.

use autoxide_kernel::imports::ImportColumn;

macro_rules! column {
    ($name:literal, $description:literal) => {
        ImportColumn::text($name, $description)
    };
}

pub(super) const PRODUCT: [ImportColumn; 42] = [
    column!("sku", "SKU of the variant: the key a row is matched by.").required(),
    column!(
        "slug",
        "Address of the product in the language of the row. A new SKU joins the product that has it."
    ),
    column!("locale", "Language of the texts and names of this row; empty: the default language."),
    column!("name", "Name of the product; needed on every row that creates something."),
    column!("summary", "Short description."),
    column!("description", "Description, plain text."),
    column!("unit", "Sales unit (piece, box, kg)."),
    column!("kind", "`physical` (default), `digital`, `service` or `bundle`."),
    column!("brand", "Slug of the brand."),
    column!("categories", "Keys of the categories, separated by `|`, the main one first."),
    column!(
        "tax_category",
        "Tax category, one of `GET /catalog/tax-categories`, e.g. `vat.standard`."
    ),
    column!("org_id", "Organization unit of a new product; empty: your only unit."),
    column!("option1", "First option, `code|name`."),
    column!("value1", "Value of the first option, `code|name`."),
    column!("option2", "Second option, `code|name`."),
    column!("value2", "Value of the second option, `code|name`."),
    column!("option3", "Third option, `code|name`."),
    column!("value3", "Value of the third option, `code|name`."),
    column!("barcode", "Barcode of the variant."),
    column!("active", "`false`: the variant is not sold."),
    column!("weight_grams", "Shipping weight in grams."),
    column!("length_mm", "Package length in millimetres."),
    column!("width_mm", "Package width in millimetres."),
    column!("height_mm", "Package height in millimetres."),
    column!("currency", "Currency of the price (ISO 4217); empty: the selling currency."),
    column!(
        "price",
        "List price, a whole number in the smallest unit of the currency; empty: unchanged."
    ),
    column!("compare_at_price", "Crossed-out price, in exported files only: ignored on import."),
    column!("tax_included", "Whether `price` includes tax (default `true` for a new price)."),
    column!(
        "attributes",
        "Attribute values of the product, a JSON object by attribute code, e.g. `{\"material\": \"iron\"}`; codes not \
         named are kept, `null` removes."
    ),
    column!("variant_attributes", "Attribute values of the variant, same form as `attributes`."),
    column!("meta_title", "Title for search engines, in the language of the row."),
    column!("meta_description", "Description for search engines, in the language of the row."),
    column!("canonical_url", "Canonical address, in the language of the row."),
    column!("noindex", "`true`: search engines are asked not to list the page of this language."),
    column!(
        "net_content",
        "What the variant contains, packaging excluded: `500 g`, or `6x330 ml` for six packs. Whole numbers only."
    ),
    column!("shelf_life", "How long it keeps from the date of manufacture, e.g. `12 month`."),
    column!(
        "tracking",
        "What a warehouse records: `lots`, `serials`, `expiry` joined by `|`, or `none`."
    ),
    column!(
        "warranty",
        "How long the warranty of the product lasts, e.g. `24 month`, and from when: `24 month|purchase` (or `delivery`, \
         `activation`); `none`: no warranty."
    ),
    column!("warranty_place", "Where to bring the goods, in the language of the row."),
    column!("warranty_conditions", "What the warranty covers, in the language of the row."),
    column!("warranty_exclusions", "What it does not cover, in the language of the row."),
    column!("version", "Version of the product when exported; refuses a row changed since then."),
];

pub(super) const CATEGORY: [ImportColumn; 13] = [
    column!("category", "Key of the category (its slug in the default language).").required(),
    column!("locale", "Language of the texts of this row; empty: the default language."),
    column!("name", "Name; needed for a new category or language."),
    column!("slug", "Address in this language."),
    column!("description", "Description, plain text."),
    column!("parent", "Key of the parent category; a new one without it is at the top."),
    column!("sort_order", "Position among its siblings."),
    column!("visible", "`false`: hidden from the website."),
    column!("org_id", "Organization unit of a new category; empty: your only unit."),
    column!("meta_title", "Title for search engines, in the language of the row."),
    column!("meta_description", "Description for search engines, in the language of the row."),
    column!("canonical_url", "Canonical address, in the language of the row."),
    column!("noindex", "`true`: search engines are asked not to list the page of this language."),
];

pub(super) const BRAND: [ImportColumn; 3] = [
    column!("brand", "Slug of the brand: the key a row is matched by.").required(),
    column!("name", "Name; needed for a new brand."),
    column!("org_id", "Organization unit of a new brand; empty: your only unit."),
];

pub(super) fn names(columns: &[ImportColumn]) -> Vec<&'static str> {
    columns.iter().map(ImportColumn::name).collect()
}
