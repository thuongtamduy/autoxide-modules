//! Câu trả lời của endpoint sản phẩm (thân gửi lên: `products_requests.rs`). Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::collections::BTreeMap;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::trash::Trashed;
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use modules_money::Money;
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use crate::attributes::http::AttributeValueResponse;
use crate::bundles::ComponentResponse;
use crate::categories_http::version;
use crate::digital::DownloadTermsResponse;
use crate::entity::{Price, Variant};
use crate::options::ProductOption;
use crate::price_plans::priority::Decision;
use crate::products::{Kind, ProductFull, Status, VariantFull};
use crate::products_edit::Patch;
use crate::related::RelatedResponse;
use crate::seo::meta::{HasSeo as _, Seo};
use crate::variants_facts::Facts;
use crate::variants_http::{
    CatalogTermResponse, NetContentResponse, VariantTrackingResponse, WarrantyResponse,
};

/// Trường vắng là giữ nguyên (`None`), `null` là bỏ giá trị (`Some(None)`): serde mặc định gộp hai thứ này làm một.
pub(crate) fn patch<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Patch<T>, D::Error> {
    Option::deserialize(input).map(Some)
}

/// Kind of a product. `bundle` cannot be chosen or left any more once the product has been on sale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KindParam {
    /// Goods that are shipped or handed over.
    Physical,
    /// Goods delivered as files.
    Digital,
    /// A service.
    Service,
    /// A set of variants of other products, sold together at a price of its own.
    Bundle,
}

impl From<KindParam> for Kind {
    fn from(kind: KindParam) -> Self {
        match kind {
            KindParam::Physical => Kind::Physical,
            KindParam::Digital => Kind::Digital,
            KindParam::Service => Kind::Service,
            KindParam::Bundle => Kind::Bundle,
        }
    }
}

/// Sale status of a product.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StatusParam {
    /// Never on sale yet.
    Draft,
    /// On sale: the website shows it.
    Active,
    /// No longer on sale.
    Inactive,
}

impl From<StatusParam> for Status {
    fn from(status: StatusParam) -> Self {
        match status {
            StatusParam::Draft => Status::Draft,
            StatusParam::Active => Status::Active,
            StatusParam::Inactive => Status::Inactive,
        }
    }
}

// ---- trả về ------------------------------------------------------------------------------------------------------------

/// What a larger unit of measure costs at a price, to compare packs of different sizes. For display only: rounded, never multiply it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
pub(crate) struct MeasurePriceResponse {
    /// In the smallest unit of the currency, with or without tax like the price.
    #[schema(example = 22727)]
    pub amount_minor: i64,
    /// The price is for one `kg`, `l`, `m3`, `m`, `m2` or `piece`.
    #[schema(example = "l")]
    pub per: String,
}

/// Giá theo đơn vị của biến thể `variant` khi nó giá `amount_minor`.
pub(crate) fn measure_price(
    variant: &Variant,
    currency: Currency,
    amount_minor: i64,
) -> Option<MeasurePriceResponse> {
    let net = Facts::of(variant).net?;
    let (amount_minor, per) = net.price_per(Money::new(amount_minor, currency))?;
    Some(MeasurePriceResponse { amount_minor, per: per.to_owned() })
}

/// A list price: whole numbers in the smallest unit of the currency (`690000` with `VND` is 690,000 VND, `1050` with `USD`
/// is $10.50).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
pub(crate) struct PriceResponse {
    /// ISO 4217 code.
    #[schema(example = "VND")]
    pub currency: String,
    #[schema(example = 690000)]
    pub amount_minor: i64,
    /// The higher price to show crossed out; `null` when there is none.
    pub compare_at_minor: Option<i64>,
    /// Whether `amount_minor` includes tax. It never includes delivery.
    pub tax_included: bool,
    /// The price per kilogram, litre… when the net content of the variant is known; else `null`.
    pub measure_price: Option<MeasurePriceResponse>,
    /// Only for a temporary price a buyer pays now: when it started. Show it with `ends_at`.
    pub starts_at: Option<Timestamp>,
    /// Only for a temporary price a buyer pays now: from this moment another price applies.
    pub ends_at: Option<Timestamp>,
}

impl PriceResponse {
    /// Giá người mua trả tại một nơi bán.
    pub(crate) fn charged(variant: &Variant, currency: Currency, decision: &Decision) -> Self {
        let measure = measure_price(variant, currency, decision.offer.amount_minor);
        PriceResponse { measure_price: measure, ..Self::charged_then(currency, decision) }
    }

    /// Giá người mua đã trả ở một lúc đã qua: lượng tịnh lúc đó có thể khác, nên không nói giá theo đơn vị.
    pub(crate) fn charged_then(currency: Currency, decision: &Decision) -> Self {
        let offer = &decision.offer;
        PriceResponse {
            currency: currency.code().to_owned(),
            amount_minor: offer.amount_minor,
            compare_at_minor: decision.compare_at_minor,
            tax_included: offer.tax_included,
            measure_price: None,
            starts_at: offer.since.filter(|_| offer.temporary),
            ends_at: offer.until.filter(|_| offer.temporary),
        }
    }
}

impl PriceResponse {
    /// Giá niêm yết của biến thể `variant`.
    fn listed(variant: &Variant, price: &Price) -> Self {
        let currency = Currency::parse(&price.currency).ok();
        PriceResponse {
            measure_price: currency
                .and_then(|currency| measure_price(variant, currency, price.amount_minor)),
            currency: price.currency.clone(),
            amount_minor: price.amount_minor,
            compare_at_minor: price.compare_at_minor,
            tax_included: price.tax_included,
            starts_at: None,
            ends_at: None,
        }
    }
}

/// SEO of a page in one language. Everything is plain text: escape it when you put it in HTML.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogSeoResponse {
    /// Title for search engines and the browser tab; empty: the name.
    #[schema(example = "Chảo gang đúc nguyên khối")]
    meta_title: String,
    /// Summary for search results; empty: the summary or description.
    meta_description: String,
    /// The preferred address of the page (a path of the website or an `http(s)` address); empty: its own address.
    canonical_url: String,
    /// `true` asks search engines not to index the page.
    noindex: bool,
}

impl From<Seo> for CatalogSeoResponse {
    fn from(seo: Seo) -> Self {
        CatalogSeoResponse {
            meta_title: seo.meta_title,
            meta_description: seo.meta_description,
            canonical_url: seo.canonical_url,
            noindex: seo.noindex,
        }
    }
}

/// What a picture shows, in each language.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ImageAltsResponse {
    file_id: Uuid,
    /// Plain text per language.
    #[schema(example = json!({"vi": "Chảo gang nhìn từ trên"}))]
    alts: BTreeMap<String, String>,
}

/// Texts of a product in one language. Everything is plain text: escape it when you put it in HTML.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductTextResponse {
    /// Language (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Chảo gang")]
    name: String,
    /// Last part of the address; unique among products in the same language.
    #[schema(example = "chao-gang")]
    slug: String,
    /// Short summary; empty when not set.
    summary: String,
    /// Description, an empty line between paragraphs; empty when not set.
    description: String,
    /// Unit of sale, such as `piece` or `box`; empty when not set.
    unit: String,
    /// SEO in this language; empty fields when not set.
    seo: CatalogSeoResponse,
    /// Whether an AI made these texts: `none`, `ai_assisted` or `ai_generated`. What an AI agent writes in this language makes
    /// it `ai_generated`.
    #[schema(example = "none")]
    ai_label: String,
    /// A person put the product on sale with exactly these AI-labelled texts.
    ai_reviewed: bool,
}

/// One value of an option.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct OptionValueResponse {
    /// Stable key that variants refer to.
    #[schema(example = "26-cm")]
    code: String,
    /// Name per language.
    #[schema(example = json!({"vi": "26 cm"}))]
    names: BTreeMap<String, String>,
}

/// What variants of a product differ in, such as a size or a colour.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct OptionResponse {
    /// Stable key that variants refer to.
    #[schema(example = "size")]
    code: String,
    /// Name per language.
    #[schema(example = json!({"vi": "Cỡ", "en": "Size"}))]
    names: BTreeMap<String, String>,
    /// In display order.
    values: Vec<OptionValueResponse>,
}

impl From<ProductOption> for OptionResponse {
    fn from(option: ProductOption) -> Self {
        let values = option
            .values
            .into_iter()
            .map(|value| OptionValueResponse { code: value.code, names: value.names });
        OptionResponse { code: option.code, names: option.names, values: values.collect() }
    }
}

/// What is actually sold: one combination of the options of a product, with its own SKU and price.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductVariantResponse {
    id: Uuid,
    /// Unique in the tenant, without regard to case.
    #[schema(example = "CG26")]
    sku: String,
    /// Unique in the tenant; `null` when it has none.
    barcode: Option<String>,
    /// The value it has of each option, by their codes.
    #[schema(example = json!({"size": "26-cm"}))]
    options: BTreeMap<String, String>,
    /// `false`: not sold, and not on the website.
    active: bool,
    /// Its own picture, one of those of the product; `null`: the first picture of the product.
    image_file_id: Option<Uuid>,
    /// Weight when packed.
    weight_grams: Option<i32>,
    /// Size when packed.
    length_mm: Option<i32>,
    width_mm: Option<i32>,
    height_mm: Option<i32>,
    /// What it contains, packaging excluded; `null` when not stated.
    net_content: Option<NetContentResponse>,
    /// How long it keeps from the date of manufacture; `null` when not stated.
    shelf_life: Option<CatalogTermResponse>,
    tracking: VariantTrackingResponse,
    /// For the kind `digital`: how buyers download it. `null` for any other kind.
    download: Option<DownloadTermsResponse>,
    /// One per currency.
    prices: Vec<PriceResponse>,
    /// Its own attributes; one the product has too replaces that of the product for this variant.
    attributes: Vec<AttributeValueResponse>,
    /// What it contains, in display order; empty unless the product is a bundle.
    components: Vec<ComponentResponse>,
}

impl From<VariantFull> for ProductVariantResponse {
    fn from(full: VariantFull) -> Self {
        let facts = Facts::of(&full.row);
        let prices = full.prices.iter().map(|price| PriceResponse::listed(&full.row, price));
        ProductVariantResponse {
            prices: prices.collect(),
            net_content: facts.net.map(NetContentResponse::from),
            shelf_life: facts.shelf_life.map(CatalogTermResponse::from),
            tracking: facts.tracking.into(),
            download: None,
            id: full.row.id,
            sku: full.row.sku,
            barcode: full.row.barcode,
            options: full.choice,
            active: full.row.active,
            image_file_id: full.row.image_file_id,
            weight_grams: full.row.weight_grams,
            length_mm: full.row.length_mm,
            width_mm: full.row.width_mm,
            height_mm: full.row.height_mm,
            attributes: Vec::new(),
            components: Vec::new(),
        }
    }
}

/// A product with everything that belongs to it. All of it has one version: a change to a text, a variant, a price, the
/// categories or the pictures gives the product a new `version`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductResponse {
    id: Uuid,
    /// Unit of the organization tree (website) it belongs to; the tenant's root unit when shared by the whole tenant.
    org_id: Uuid,
    /// `physical`, `digital`, `service` or `bundle`.
    #[schema(example = "physical")]
    kind: String,
    /// `draft`, `active` (on sale) or `inactive`.
    #[schema(example = "draft")]
    status: String,
    brand_id: Option<Uuid>,
    /// Label of its tax rate group, as typed. It is only a label: no rate is looked up.
    #[schema(example = "vat.standard")]
    tax_category: Option<String>,
    /// Ids of its categories; the first one is the main one.
    category_ids: Vec<Uuid>,
    /// At most 3.
    options: Vec<OptionResponse>,
    /// Ordered by language.
    translations: Vec<ProductTextResponse>,
    /// At most 100, in the order of the option values.
    variants: Vec<ProductVariantResponse>,
    /// Ids of its pictures (files of `files`), in display order. Readers see those whose file is public.
    image_file_ids: Vec<Uuid>,
    /// Attributes such as the material or the origin, ordered by code.
    attributes: Vec<AttributeValueResponse>,
    /// What the pictures show (`alt` in HTML), for those that have such a text.
    image_alts: Vec<ImageAltsResponse>,
    /// Its warranty; `null`: nothing is stated about one.
    warranty: Option<WarrantyResponse>,
    /// The products suggested next to it.
    related: RelatedResponse,
    /// When it was first put on sale; `null`: never.
    first_active_at: Option<Timestamp>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the product: the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<ProductFull> for ProductResponse {
    fn from(full: ProductFull) -> Self {
        let translations = full.texts.into_iter().map(|text| ProductTextResponse {
            seo: text.seo().into(),
            ai_label: text.ai_label,
            ai_reviewed: text.ai_reviewed,
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            summary: text.summary,
            description: text.description,
            unit: text.unit,
        });
        let attributes = AttributeValueResponse::of(&full.attributes, full.product.id);
        let kind = full.product.kind.clone();
        let variants = full.variants.into_iter().map(|variant| ProductVariantResponse {
            attributes: AttributeValueResponse::of(&full.attributes, variant.row.id),
            components: ComponentResponse::of(&full.components, variant.row.id),
            download: DownloadTermsResponse::of(&kind, &variant.row, &full.digital),
            ..ProductVariantResponse::from(variant)
        });
        ProductResponse {
            attributes,
            id: full.product.id,
            org_id: full.product.org_id,
            kind: full.product.kind,
            status: full.product.status,
            brand_id: full.product.brand_id,
            tax_category: full.product.tax_category,
            category_ids: full.category_ids,
            options: full.options.into_iter().map(OptionResponse::from).collect(),
            translations: translations.collect(),
            variants: variants.collect(),
            image_alts: full
                .image_file_ids
                .iter()
                .filter_map(|file| {
                    let alts = full.image_alts.get(file)?.clone();
                    Some(ImageAltsResponse { file_id: *file, alts })
                })
                .collect(),
            image_file_ids: full.image_file_ids,
            warranty: full.warranty.map(WarrantyResponse::from),
            related: full.related.into(),
            first_active_at: full.product.first_active_at,
            created_at: full.product.created_at,
            updated_at: full.product.updated_at,
            version: version(full.product.updated_at),
        }
    }
}

/// Name of a product in one language, in a list.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductNameResponse {
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Chảo gang")]
    name: String,
    #[schema(example = "chao-gang")]
    slug: String,
}

/// A product in a list; read the product for the rest.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductSummary {
    id: Uuid,
    /// Unit of the organization tree (website) it belongs to.
    org_id: Uuid,
    /// `physical`, `digital`, `service` or `bundle`.
    kind: String,
    /// `draft`, `active` (on sale) or `inactive`.
    status: String,
    brand_id: Option<Uuid>,
    tax_category: Option<String>,
    category_ids: Vec<Uuid>,
    /// Its name in each language.
    names: Vec<ProductNameResponse>,
    /// SKU of each variant, in the order of the option values.
    skus: Vec<String>,
    /// Its first picture.
    image_file_id: Option<Uuid>,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the product: the `ETag` of the product, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<ProductFull> for ProductSummary {
    fn from(full: ProductFull) -> Self {
        let names = full.texts.into_iter().map(|text| ProductNameResponse {
            locale: text.locale,
            name: text.name,
            slug: text.slug,
        });
        ProductSummary {
            id: full.product.id,
            org_id: full.product.org_id,
            kind: full.product.kind,
            status: full.product.status,
            brand_id: full.product.brand_id,
            tax_category: full.product.tax_category,
            category_ids: full.category_ids,
            names: names.collect(),
            skus: full.variants.into_iter().map(|variant| variant.row.sku).collect(),
            image_file_id: full.image_file_ids.first().copied(),
            created_at: full.product.created_at,
            updated_at: full.product.updated_at,
            version: version(full.product.updated_at),
        }
    }
}

/// A product in the trash.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct TrashedProductResponse {
    pub(crate) product: ProductSummary,
    pub(crate) trash: Trashed,
}
