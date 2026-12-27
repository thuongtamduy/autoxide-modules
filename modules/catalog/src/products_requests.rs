//! Thân và tham số của các lệnh trên sản phẩm; câu trả lời ở `products_dto.rs`.

use std::collections::BTreeMap;

use autoxide_kernel::http::{Params, Schema, Validate};
use serde::Deserialize;
use uuid::Uuid;

use crate::options::OptionInput;
use crate::prices::PriceInput;
use crate::products::{Kind, NewProduct, Size, TextInput, VariantInput};
use crate::products_dto::{KindParam, StatusParam, patch};
use crate::products_edit::{Details, Patch, VariantChanges};
use crate::stock::StockChoice;
use crate::variants_facts::{FactChanges, NetInput, TermInput};
use crate::variants_http::{CatalogTermRequest, NetContentRequest};

/// A list price, in the smallest unit of its currency.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PriceRequest {
    /// ISO 4217 code. Omitted: the currency you sell in (`catalog.currency`).
    #[schema(example = "VND")]
    currency: Option<String>,
    /// 0 to 999999999999999, a whole number: 690,000 VND is `690000`, $10.50 is `1050`.
    #[schema(example = 690000)]
    amount_minor: i64,
    /// Not accepted: leave it out. The price shown crossed out is the one really charged just before a temporary price
    /// (`POST /price-changes`).
    compare_at_minor: Option<i64>,
    /// Whether the amount includes tax (default `true`). A product sold in VND needs prices that do.
    #[serde(default = "default_true")]
    tax_included: bool,
}

fn default_true() -> bool {
    true
}

impl From<PriceRequest> for PriceInput {
    fn from(price: PriceRequest) -> Self {
        PriceInput {
            currency: price.currency,
            amount_minor: price.amount_minor,
            compare_at_minor: price.compare_at_minor,
            tax_included: price.tax_included,
        }
    }
}

/// Texts of a product in one language, as you send them. Plain text.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProductTextRequest {
    /// Language code (BCP 47), one enabled for the catalog (`catalog.locales`).
    #[schema(example = "vi")]
    locale: String,
    /// 1 to 200 characters. Always required, also when you only change another text of the language.
    #[schema(example = "Chảo gang")]
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name, with `-2`, `-3`… when it is taken (when
    /// you edit a language that already exists: the slug stays).
    slug: Option<String>,
    /// At most 1000 characters (when you edit: omitted keeps it, an empty string clears it; so for the two below).
    summary: Option<String>,
    /// At most 20000 characters; an empty line separates paragraphs.
    description: Option<String>,
    /// Unit of sale, such as `piece` or `box`, at most 30 characters.
    unit: Option<String>,
    /// AI label of the texts of this language: `none`, `ai_assisted` or `ai_generated`. Omitted: stays (what an AI agent sends
    /// is `ai_generated`). Lowering it takes a person with `catalog.publish` (`catalog.ai_label_locked`).
    #[schema(example = "ai_assisted")]
    ai_label: Option<String>,
}

impl From<ProductTextRequest> for TextInput {
    fn from(text: ProductTextRequest) -> Self {
        TextInput {
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            summary: text.summary,
            description: text.description,
            unit: text.unit,
            ai_label: text.ai_label,
        }
    }
}

/// One value of an option, as you send it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OptionValueRequest {
    /// Stable key: lower-case letters a-z and digits joined by `-`, at most 50 characters. Omitted: made from the first name.
    code: Option<String>,
    /// Name per language, at most 100 characters each.
    #[schema(example = json!({"vi": "26 cm"}))]
    names: BTreeMap<String, String>,
}

/// An option, as you send it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OptionRequest {
    /// Stable key: lower-case letters a-z and digits joined by `-`, at most 30 characters. Omitted: made from the first name.
    code: Option<String>,
    /// Name per language, at most 100 characters each.
    #[schema(example = json!({"vi": "Cỡ", "en": "Size"}))]
    names: BTreeMap<String, String>,
    /// 1 to 100 values in display order.
    values: Vec<OptionValueRequest>,
}

impl From<OptionRequest> for OptionInput {
    fn from(option: OptionRequest) -> Self {
        let values = option.values.into_iter().map(|value| (value.code, value.names));
        OptionInput { code: option.code, names: option.names, values: values.collect() }
    }
}

/// A new variant.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VariantRequest {
    /// At most 64 letters, digits or `-`, `_`, `.`, `/`, `+`, `#`; unique in the tenant, without regard to case. Omitted: one
    /// is made.
    #[schema(example = "CG26")]
    sku: Option<String>,
    /// At most 64 characters, unique in the tenant. A number of 8, 12, 13 or 14 digits must have a right GTIN check digit.
    barcode: Option<String>,
    /// One value of every option of the product, by their codes. Omitted for a product without options, which has one variant.
    #[serde(default)]
    #[schema(example = json!({"size": "26-cm"}))]
    options: BTreeMap<String, String>,
    /// `false`: not sold for now.
    #[serde(default = "default_true")]
    active: bool,
    /// Weight when packed, 1 to 10000000.
    weight_grams: Option<i32>,
    /// Size when packed, each 1 to 100000.
    length_mm: Option<i32>,
    width_mm: Option<i32>,
    height_mm: Option<i32>,
    /// What it contains, packaging excluded. The label on the product page takes it from here. For the kind `physical` only, like
    /// the four below.
    net_content: Option<NetContentRequest>,
    /// How long it keeps from the date of manufacture.
    shelf_life: Option<CatalogTermRequest>,
    /// A warehouse records the lot (batch) number.
    #[serde(default)]
    track_lots: bool,
    /// A warehouse records the serial number of each item.
    #[serde(default)]
    track_serials: bool,
    /// A warehouse records the expiry date; needs `track_lots` or `track_serials`.
    #[serde(default)]
    track_expiry: bool,
    /// Its list price. Needs `catalog.prices.write` too.
    price: Option<PriceRequest>,
}

impl From<VariantRequest> for VariantInput {
    fn from(variant: VariantRequest) -> Self {
        VariantInput {
            sku: variant.sku,
            barcode: variant.barcode,
            choice: variant.options,
            active: variant.active,
            size: Size {
                weight_grams: variant.weight_grams,
                length_mm: variant.length_mm,
                width_mm: variant.width_mm,
                height_mm: variant.height_mm,
            },
            facts: FactChanges {
                net: variant.net_content.map(|net| Some(net.into())),
                shelf_life: variant.shelf_life.map(|term| Some(term.into())),
                track_lots: Some(variant.track_lots),
                track_serials: Some(variant.track_serials),
                track_expiry: Some(variant.track_expiry),
            },
            price: variant.price.map(PriceInput::from),
        }
    }
}

/// A new product, saved as a draft.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateProductRequest {
    /// Unit of the organization tree (website). Left out: the only unit where you may create products (the tenant's root when
    /// you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
    kind: KindParam,
    /// A brand of the same unit or of one above it.
    brand_id: Option<Uuid>,
    /// Label of its tax rate group: at most 50 lower-case letters, digits, `.`, `_` or `-`. It is not looked up.
    #[schema(example = "vat.standard")]
    tax_category: Option<String>,
    /// At most 20 categories of the same unit or of units above it; the first one is the main one.
    #[serde(default)]
    category_ids: Vec<Uuid>,
    /// At most 3 options.
    #[serde(default)]
    options: Vec<OptionRequest>,
    /// 1 to 20 languages.
    translations: Vec<ProductTextRequest>,
    /// At most 100 variants; more can be added later. A product needs one to be sold.
    #[serde(default)]
    variants: Vec<VariantRequest>,
}

impl From<CreateProductRequest> for NewProduct {
    fn from(product: CreateProductRequest) -> Self {
        NewProduct {
            org_id: product.org_id,
            kind: product.kind.into(),
            brand_id: product.brand_id,
            tax_category: product.tax_category,
            category_ids: product.category_ids,
            options: product.options.into_iter().map(OptionInput::from).collect(),
            texts: product.translations.into_iter().map(TextInput::from).collect(),
            variants: product.variants.into_iter().map(VariantInput::from).collect(),
        }
    }
}

/// Changes to a product; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateProductRequest {
    kind: Option<KindParam>,
    /// `null` removes the brand.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<Uuid>)]
    brand_id: Patch<Uuid>,
    /// `null` removes the label.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<String>)]
    tax_category: Patch<String>,
    /// Replaces the whole list of categories, at most 20; the first one is the main one.
    category_ids: Option<Vec<Uuid>>,
    /// Replaces the whole list of options (matched by `code`, so send the codes you read). Existing variants take the first
    /// value of an option you add and lose one you remove; a value a variant has cannot be removed
    /// (`catalog.option_value_in_use`), and two variants cannot become the same (`catalog.option_combination_taken`).
    options: Option<Vec<OptionRequest>>,
    /// Languages to add or change (matched by `locale`).
    #[serde(default)]
    translations: Vec<ProductTextRequest>,
    /// Languages to remove. At least one stays.
    #[serde(default)]
    remove_locales: Vec<String>,
}

impl From<UpdateProductRequest> for Details {
    fn from(changes: UpdateProductRequest) -> Self {
        Details {
            kind: changes.kind.map(Kind::from),
            brand_id: changes.brand_id,
            tax_category: changes.tax_category,
            options: changes
                .options
                .map(|options| options.into_iter().map(OptionInput::from).collect()),
            category_ids: changes.category_ids,
            upsert: changes.translations.into_iter().map(TextInput::from).collect(),
            remove_locales: changes.remove_locales,
        }
    }
}

/// Changes to a variant; omitted fields stay as they are, `null` removes a value.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateVariantRequest {
    /// New SKU, same rules as on creation.
    sku: Option<String>,
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<String>)]
    barcode: Patch<String>,
    /// One value of every option of the product, by their codes.
    options: Option<BTreeMap<String, String>>,
    active: Option<bool>,
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<i32>)]
    weight_grams: Patch<i32>,
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<i32>)]
    length_mm: Patch<i32>,
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<i32>)]
    width_mm: Patch<i32>,
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<i32>)]
    height_mm: Patch<i32>,
    /// What it contains, packaging excluded.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<NetContentRequest>)]
    net_content: Patch<NetContentRequest>,
    /// How long it keeps from the date of manufacture.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<CatalogTermRequest>)]
    shelf_life: Patch<CatalogTermRequest>,
    track_lots: Option<bool>,
    track_serials: Option<bool>,
    /// Needs `track_lots` or `track_serials`.
    track_expiry: Option<bool>,
    /// One of the pictures of the product.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<Uuid>)]
    image_file_id: Patch<Uuid>,
}

impl From<UpdateVariantRequest> for VariantChanges {
    fn from(changes: UpdateVariantRequest) -> Self {
        VariantChanges {
            sku: changes.sku,
            barcode: changes.barcode,
            choice: changes.options,
            active: changes.active,
            weight_grams: changes.weight_grams,
            length_mm: changes.length_mm,
            width_mm: changes.width_mm,
            height_mm: changes.height_mm,
            image_file_id: changes.image_file_id,
            facts: FactChanges {
                net: changes.net_content.map(|net| net.map(NetInput::from)),
                shelf_life: changes.shelf_life.map(|term| term.map(TermInput::from)),
                track_lots: changes.track_lots,
                track_serials: changes.track_serials,
                track_expiry: changes.track_expiry,
            },
        }
    }
}

/// The pictures of a product.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetImagesRequest {
    /// Ids of image files (PNG, JPEG, GIF, WebP, AVIF) you may see, at most 20, in display order; the first one stands for
    /// the product. An empty list removes them all. Make the files public for readers to see them.
    pub(crate) file_ids: Vec<Uuid>,
}

/// Filters of the list of products.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ProductListQuery {
    /// Only products of exactly this unit.
    pub(crate) org_id: Option<Uuid>,
    #[param(inline)]
    pub(crate) status: Option<StatusParam>,
    #[param(inline)]
    pub(crate) kind: Option<KindParam>,
    pub(crate) brand_id: Option<Uuid>,
    /// Only products of this category or of one below it.
    pub(crate) category_id: Option<Uuid>,
    /// Only products with this tax category, e.g. `vat.standard`; empty: only those without one.
    pub(crate) tax_category: Option<String>,
    /// Only products with this text in a name (in any language), a SKU or a barcode, ignoring case and Vietnamese
    /// diacritics; `%` and `_` match themselves. At most 100 characters.
    pub(crate) q: Option<String>,
    /// `in_stock`: only products with an active variant that some open warehouse has. `out_of_stock`: only products that were in a
    /// warehouse and of which none has an active variant now. Counts the warehouses (module `inventory`) of the units where you
    /// have `catalog.read`; goods that never were in one, digital goods, services and bundles are in neither. A moment behind.
    #[param(inline)]
    pub(crate) stock: Option<StockParam>,
}

/// Whether warehouses have a product.
#[derive(Debug, Clone, Copy, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StockParam {
    InStock,
    OutOfStock,
}

impl From<StockParam> for StockChoice {
    fn from(param: StockParam) -> Self {
        match param {
            StockParam::InStock => StockChoice::In,
            StockParam::OutOfStock => StockChoice::Out,
        }
    }
}

/// Which price of a variant.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PriceCurrencyQuery {
    /// ISO 4217 code. Omitted: the currency you sell in (`catalog.currency`).
    pub(crate) currency: Option<String>,
}
