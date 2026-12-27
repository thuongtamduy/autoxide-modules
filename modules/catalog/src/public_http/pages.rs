//! Câu trả lời công khai: sản phẩm, danh mục, thương hiệu như website hiện chúng, và cách dựng chúng từ thứ đã đọc.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use content::api::{PublicImage, PublicImageSize};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::addresses;
use crate::ai_label::AiLabel;
use crate::attributes::public::{PublicAttributeResponse, shown};
use crate::bundles::public::PublicComponentResponse;
use crate::codes;
use crate::digital::PublicDownloadResponse;
use crate::entity::Brand;
use crate::images::Urls;
use crate::options;
use crate::price_plans::resolve::Prices;
use crate::products::{Kind, ProductFull, VariantFull};
use crate::products_dto::PriceResponse;
use crate::public::{Listing, PublicCategory, PublicProduct, PublicService, View};
use crate::reader;
use crate::rules::public::PublicSaleConditionsResponse;
use crate::seo::edit::Alts;
use crate::seo::meta::{HasSeo as _, Seo};
use crate::variants_facts::Facts;
use crate::variants_http::{
    PublicDurationResponse, PublicNetContentResponse, PublicWarrantyResponse,
};

/// A picture and the smaller versions of it, enough to write a `srcset`: each of `sizes` as `<url> <width>w`, then the picture
/// itself the same way when its `width` is known. Ask again for each page instead of storing it.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PublicImageResponse {
    file_id: Uuid,
    /// Its address, open to everyone; relative to this API when the server has no public address configured.
    url: String,
    /// Width in pixels, as shown; `null` (always with `height`) when it is not known, for example right after the upload.
    #[schema(example = 2400)]
    width: Option<u32>,
    /// Height in pixels, as shown; `null` together with `width`.
    #[schema(example = 1600)]
    height: Option<u32>,
    /// The smaller versions that exist now, narrowest first; empty for a small or animated picture. Do not guess other
    /// addresses.
    sizes: Vec<PublicImageSize>,
    /// What it shows, in the language asked for; empty when nobody wrote it: use the name of the product, category or brand.
    /// Plain text.
    alt: String,
}

pub(crate) fn image(urls: &Urls, id: Uuid, alt: &str) -> Option<PublicImageResponse> {
    let file = PublicImage::from(urls.get(&id)?.clone());
    Some(PublicImageResponse {
        file_id: id,
        url: file.url,
        width: file.width,
        height: file.height,
        sizes: file.sizes,
        alt: alt.to_owned(),
    })
}

/// Ảnh `id` của sản phẩm, với chữ mô tả ở ngôn ngữ đang hỏi.
pub(crate) fn picture(
    full: &ProductFull,
    urls: &Urls,
    view: &View,
    id: Uuid,
) -> Option<PublicImageResponse> {
    let alt = full.image_alts.get(&id).and_then(|alts: &Alts| alts.get(&view.locale));
    image(urls, id, alt.map(String::as_str).unwrap_or_default())
}

/// Whether an AI made the texts of a page.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PublicCatalogAiResponse {
    /// `ai_generated` (an AI made most of it), `ai_assisted` (an AI helped) or `null` (no AI label).
    #[schema(example = "ai_generated")]
    label: Option<String>,
    /// Whether a person put the product on sale with these texts. Always `false` for a category: it shows at once, without a
    /// review step.
    reviewed: bool,
    /// Whether the website must show readers a clear notice that the texts were made by AI, before or where they see them,
    /// kept as long as they are shown (Vietnam: Law on Artificial Intelligence 134/2025/QH15 art. 11(3), Decree
    /// 142/2026/ND-CP art. 18). For `ai_assisted` showing it is up to the website.
    notice_required: bool,
}

impl PublicCatalogAiResponse {
    pub(crate) fn of(label: &str, reviewed: bool) -> Self {
        let label = AiLabel::stored(label);
        PublicCatalogAiResponse {
            label: (label != AiLabel::None).then(|| label.as_str().to_owned()),
            reviewed,
            notice_required: content::api::ai_notice_required(label.as_str(), Timestamp::now()),
        }
    }
}

/// Search engine data of a page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicCatalogSeoResponse {
    /// Title for search engines; empty: use the name. Plain text.
    meta_title: String,
    /// Description for search engines; empty: use the summary or description. Plain text.
    meta_description: String,
    /// Canonical address; empty: the page's own address. Escape it when you put it in HTML.
    canonical_url: String,
    /// Ask search engines not to index the page.
    noindex: bool,
}

impl From<Seo> for PublicCatalogSeoResponse {
    fn from(seo: Seo) -> Self {
        PublicCatalogSeoResponse {
            meta_title: seo.meta_title,
            meta_description: seo.meta_description,
            canonical_url: seo.canonical_url,
            noindex: seo.noindex,
        }
    }
}

/// A brand.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PublicBrandResponse {
    id: Uuid,
    #[schema(example = "Bếp Mộc")]
    name: String,
    #[schema(example = "bep-moc")]
    slug: String,
    /// Address within the website, without the language prefix.
    #[schema(example = "/thuong-hieu/bep-moc")]
    path: String,
    /// `path` with the language prefix (none for the default language of the website): put it in links.
    #[schema(example = "/thuong-hieu/bep-moc")]
    href: String,
    /// Its logo; `null`: none, or its file is not public.
    logo: Option<PublicImageResponse>,
}

impl PublicBrandResponse {
    pub(crate) fn of(brand: &Brand, view: &View, urls: &Urls) -> Self {
        let place = view.place(addresses::Page::Brand, &brand.slug, &view.locale);
        PublicBrandResponse {
            id: brand.id,
            name: brand.name.clone(),
            slug: brand.slug.clone(),
            path: place.path,
            href: place.href,
            logo: brand.logo_file_id.and_then(|id| image(urls, id, "")),
        }
    }
}

/// A category. Texts are plain: escape them when you put them in HTML.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicCategoryResponse {
    id: Uuid,
    parent_id: Option<Uuid>,
    #[schema(example = "Chảo")]
    name: String,
    #[schema(example = "chao")]
    slug: String,
    /// Empty when not set.
    description: String,
    /// Address within the website, without the language prefix.
    #[schema(example = "/danh-muc/chao")]
    path: String,
    /// `path` with the language prefix (none for the default language of the website): put it in links.
    #[schema(example = "/danh-muc/chao")]
    href: String,
    /// Its picture; `null`: none, or its file is not public.
    image: Option<PublicImageResponse>,
    /// AI disclosure of the texts of the category.
    ai: PublicCatalogAiResponse,
}

impl PublicCategoryResponse {
    pub(super) fn of(found: PublicCategory, view: &View, urls: &Urls) -> Self {
        let place = view.place(addresses::Page::Category, &found.text.slug, &view.locale);
        PublicCategoryResponse {
            id: found.category.id,
            parent_id: found.category.parent_id,
            name: found.text.name,
            slug: found.text.slug,
            description: found.text.description,
            path: place.path,
            href: place.href,
            image: found
                .category
                .image_file_id
                .and_then(|id| image(urls, id, &found.text.image_alt)),
            ai: PublicCatalogAiResponse::of(&found.text.ai_label, false),
        }
    }
}

/// A category page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicCategoryPageResponse {
    category: PublicCategoryResponse,
    /// The categories above it, from the root down; empty for a root category.
    parents: Vec<PublicCategoryResponse>,
    seo: PublicCatalogSeoResponse,
}

/// A product in a list. Texts are plain: escape them when you put them in HTML.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PublicProductSummary {
    id: Uuid,
    /// `physical`, `digital`, `service` or `bundle`.
    kind: String,
    #[schema(example = "Chảo gang")]
    name: String,
    #[schema(example = "chao-gang")]
    slug: String,
    /// Address within the website, without the language prefix.
    #[schema(example = "/san-pham/chao-gang")]
    path: String,
    /// `path` with the language prefix (none for the default language of the website): put it in links.
    #[schema(example = "/san-pham/chao-gang")]
    href: String,
    summary: String,
    /// Unit of sale; empty when not set.
    unit: String,
    brand: Option<PublicBrandResponse>,
    /// The first picture that is public.
    image: Option<PublicImageResponse>,
    /// How many variants can be chosen.
    variant_count: usize,
    /// The price of the cheapest variant; in a list filtered by `attributes` or by price, of the cheapest one that fits. The
    /// list is sorted and filtered by this same number.
    price_from: PriceResponse,
    /// `amount_minor` of the dearest variant (that fits): the same as in `price_from` when all cost the same.
    price_to_minor: i64,
    /// AI disclosure of the texts of the product.
    ai: PublicCatalogAiResponse,
    /// Buyers must be at least this old: ask their age before you show the product. `null`: no such rule.
    min_age: Option<i32>,
    /// `true`: visitors state their name and age before they see or find the product.
    age_declaration: bool,
}

/// One value of an option.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicOptionValueResponse {
    #[schema(example = "26-cm")]
    code: String,
    #[schema(example = "26 cm")]
    name: String,
}

/// What the variants of the product differ in.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicOptionResponse {
    #[schema(example = "size")]
    code: String,
    #[schema(example = "Cỡ")]
    name: String,
    /// In display order, only the values some variant on sale has.
    values: Vec<PublicOptionValueResponse>,
}

/// A variant on sale.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicVariantResponse {
    id: Uuid,
    #[schema(example = "CG26")]
    sku: String,
    barcode: Option<String>,
    /// The barcode when it is a GTIN (EAN, UPC): `gtin` of schema.org.
    #[schema(example = "4006381333931")]
    gtin: Option<String>,
    /// The value it has of each option, by their codes.
    #[schema(example = json!({"size": "26-cm"}))]
    options: std::collections::BTreeMap<String, String>,
    /// Its options in words, such as `26 cm / Black`; empty when the product has none.
    label: String,
    /// Weight when packed.
    weight_grams: Option<i32>,
    /// Size when packed.
    length_mm: Option<i32>,
    width_mm: Option<i32>,
    height_mm: Option<i32>,
    /// What it contains, packaging excluded; `null` when not stated.
    net_content: Option<PublicNetContentResponse>,
    /// How long it keeps from the date of manufacture; `null` when not stated.
    shelf_life: Option<PublicDurationResponse>,
    /// For the kind `digital`: what the buyer gets to download. `null` for any other kind.
    download: Option<PublicDownloadResponse>,
    /// Its own picture, when it has one that is public.
    image: Option<PublicImageResponse>,
    /// Its own attributes. One the product has too replaces that of the product for this variant.
    attributes: Vec<PublicAttributeResponse>,
    /// What it contains, in display order: tell buyers. Empty unless the product is a bundle.
    components: Vec<PublicComponentResponse>,
    price: PriceResponse,
}

/// Whether a product can be bought.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SaleStatus {
    /// It is sold. Whether it is in stock is not known here.
    OnSale,
    /// No longer sold (`Discontinued` of schema.org): say so, and offer no way to buy it. It is in no list and not in the
    /// sitemap.
    Discontinued,
    /// A bundle nobody can buy now, because something in it is not sold (`OutOfStock` of schema.org): offer no way to buy it. It
    /// is in no list and not in the sitemap until it can be bought again.
    Unavailable,
}

/// The page of a product in another language.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicCatalogTranslationResponse {
    #[schema(example = "en")]
    locale: String,
    path: String,
    href: String,
}

impl PublicCatalogTranslationResponse {
    pub(crate) fn new(locale: String, place: addresses::Place) -> Self {
        PublicCatalogTranslationResponse { locale, path: place.path, href: place.href }
    }
}

/// A product page. Texts are plain: escape them when you put them in HTML.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicProductResponse {
    id: Uuid,
    /// `physical`, `digital`, `service` or `bundle`.
    kind: String,
    #[schema(inline)]
    sale_status: SaleStatus,
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Chảo gang")]
    name: String,
    #[schema(example = "chao-gang")]
    slug: String,
    /// Address within the website, without the language prefix.
    #[schema(example = "/san-pham/chao-gang")]
    path: String,
    /// `path` with the language prefix (none for the default language of the website): put it in links.
    #[schema(example = "/san-pham/chao-gang")]
    href: String,
    summary: String,
    /// An empty line separates paragraphs.
    description: String,
    /// Unit of sale; empty when not set.
    unit: String,
    brand: Option<PublicBrandResponse>,
    /// From the root category down to its main one; empty when the website shows none of its categories.
    breadcrumbs: Vec<PublicCategoryResponse>,
    /// Those that are public, in display order.
    images: Vec<PublicImageResponse>,
    options: Vec<PublicOptionResponse>,
    /// Attributes such as the material or the origin, in display order.
    attributes: Vec<PublicAttributeResponse>,
    /// Those that can be bought, in the order of the option values. A price never includes delivery: say so next to it. For
    /// a discontinued product: those last sold, with their last price; may be empty.
    variants: Vec<PublicVariantResponse>,
    /// Its warranty: show it before people buy. `null`: the seller states nothing about one.
    warranty: Option<PublicWarrantyResponse>,
    /// The same page in the other languages of the website.
    translations: Vec<PublicCatalogTranslationResponse>,
    seo: PublicCatalogSeoResponse,
    /// AI disclosure of the texts of the product.
    ai: PublicCatalogAiResponse,
    /// What the law has you tell or ask buyers: age, quantity, warnings, origin, who is responsible.
    conditions: PublicSaleConditionsResponse,
    /// Last change of the product, for `dateModified` or `article:modified_time`.
    updated_at: Timestamp,
}

/// Các biến thể bán được (đang bật, có giá người mua trả được) kèm giá tại website này.
fn sold<'a>(
    full: &'a ProductFull,
    prices: &Prices,
    currency: Currency,
) -> Vec<(&'a VariantFull, PriceResponse)> {
    let active = full.variants.iter().filter(|variant| variant.row.active);
    active
        .filter_map(|one| {
            let charged = prices.of(one.row.id)?;
            Some((one, PriceResponse::charged(&one.row, currency, charged)))
        })
        .collect()
}

impl PublicProductSummary {
    pub(crate) fn id(&self) -> Uuid {
        self.id
    }
}

/// Các sản phẩm của `listing` như danh sách công khai hiện chúng, cùng thứ tự.
pub(crate) async fn summaries(
    service: &PublicService,
    tenant: &TenantContext,
    view: &View,
    listing: &Listing,
) -> Result<Vec<PublicProductSummary>, Error> {
    // Mọi ảnh của trang, không chỉ ảnh đầu: ảnh đầu có thể không công khai.
    let logos = listing.brands.values().filter_map(|brand| brand.logo_file_id);
    let ids = listing.products.iter().flat_map(|full| full.image_file_ids.iter().copied());
    let urls = service.urls(tenant, ids.chain(logos)).await?;
    let shown = listing.products.iter().filter_map(|full| {
        let brand = full.product.brand_id.and_then(|id| listing.brands.get(&id));
        let summary = summary(full, brand, listing, &urls, view)?;
        let gate = listing.age_gates.get(&full.product.id).copied().unwrap_or_default();
        Some(PublicProductSummary {
            min_age: gate.min_age,
            age_declaration: gate.declaration,
            ..summary
        })
    });
    Ok(shown.collect())
}

fn sale_status(full: &ProductFull, sold: &[(&VariantFull, PriceResponse)]) -> SaleStatus {
    let bundle = full.product.kind == Kind::Bundle.as_str();
    if !full.is_active() {
        SaleStatus::Discontinued
    } else if bundle && !sold.iter().any(|(variant, _)| full.parts_sellable(variant.row.id)) {
        SaleStatus::Unavailable
    } else {
        SaleStatus::OnSale
    }
}

fn summary(
    full: &ProductFull,
    brand: Option<&Brand>,
    listing: &Listing,
    urls: &Urls,
    view: &View,
) -> Option<PublicProductSummary> {
    let text = full.texts.iter().find(|text| text.locale == view.locale)?;
    let sold = sold(full, &listing.prices, view.currency);
    let fits = |id| listing.fits.as_ref().is_none_or(|fits| fits.contains(&id));
    let fitting = || sold.iter().filter(|(one, _)| fits(one.row.id)).map(|(_, price)| price);
    let price_from = fitting().min_by_key(|price| price.amount_minor)?;
    let price_to = fitting().map(|price| price.amount_minor).max()?;
    let place = view.place(addresses::Page::Product, &text.slug, &view.locale);
    Some(PublicProductSummary {
        id: full.product.id,
        kind: full.product.kind.clone(),
        name: text.name.clone(),
        slug: text.slug.clone(),
        path: place.path,
        href: place.href,
        summary: text.summary.clone(),
        unit: text.unit.clone(),
        brand: brand.map(|brand| PublicBrandResponse::of(brand, view, urls)),
        image: full.image_file_ids.iter().find_map(|id| picture(full, urls, view, *id)),
        variant_count: sold.len(),
        price_from: price_from.clone(),
        price_to_minor: price_to,
        ai: PublicCatalogAiResponse::of(&text.ai_label, text.ai_reviewed),
        min_age: None,
        age_declaration: false,
    })
}

fn page(
    found: PublicProduct,
    conditions: PublicSaleConditionsResponse,
    urls: &Urls,
    view: &View,
) -> Option<PublicProductResponse> {
    let allowed = found.conditions.allowed;
    let full = found.full;
    let text = full.texts.iter().find(|text| text.locale == view.locale)?;
    let sold = sold(&full, &found.prices, view.currency);
    let options = full.options.iter().map(|option| {
        let used = |code: &String| {
            sold.iter().any(|(variant, _)| variant.choice.get(&option.code) == Some(code))
        };
        let values = option.values.iter().filter(|value| used(&value.code)).map(|value| {
            PublicOptionValueResponse {
                code: value.code.clone(),
                name: options::name_in(&value.names, &view.locale, &view.fallback).to_owned(),
            }
        });
        PublicOptionResponse {
            code: option.code.clone(),
            name: options::name_in(&option.names, &view.locale, &view.fallback).to_owned(),
            values: values.collect(),
        }
    });
    let options = options.collect();
    // Từ 0 giờ hôm nay bị cấm mà job đầu ngày chưa tới lượt: không chờ nó.
    let sale_status = match sale_status(&full, &sold) {
        SaleStatus::OnSale if !allowed => SaleStatus::Unavailable,
        status => status,
    };
    let variants = sold.into_iter().map(|(variant, price)| PublicVariantResponse {
        id: variant.row.id,
        sku: variant.row.sku.clone(),
        barcode: variant.row.barcode.clone(),
        gtin: variant.row.barcode.clone().filter(|code| codes::is_gtin(code)),
        options: variant.choice.clone(),
        label: reader::label(&full.options, &variant.choice, &view.locale, &view.fallback),
        weight_grams: variant.row.weight_grams,
        attributes: shown(&found.attributes, &full.attributes, variant.row.id, view),
        length_mm: variant.row.length_mm,
        width_mm: variant.row.width_mm,
        height_mm: variant.row.height_mm,
        net_content: Facts::of(&variant.row)
            .net
            .map(|net| PublicNetContentResponse::of(net, &view.locale)),
        shelf_life: Facts::of(&variant.row)
            .shelf_life
            .map(|term| PublicDurationResponse::of(term, &view.locale)),
        image: variant.row.image_file_id.and_then(|id| picture(&full, urls, view, id)),
        download: PublicDownloadResponse::of(&full, &variant.row),
        components: found.contents.of(&full, variant.row.id, view, urls),
        price,
    });
    let place = view.place(addresses::Page::Product, &text.slug, &view.locale);
    let translations = found.translations.into_iter();
    let translations =
        translations.map(|(locale, place)| PublicCatalogTranslationResponse::new(locale, place));
    let breadcrumbs = found.breadcrumbs.into_iter();
    Some(PublicProductResponse {
        id: full.product.id,
        kind: full.product.kind.clone(),
        sale_status,
        locale: text.locale.clone(),
        name: text.name.clone(),
        slug: text.slug.clone(),
        path: place.path,
        href: place.href,
        summary: text.summary.clone(),
        description: text.description.clone(),
        unit: text.unit.clone(),
        brand: found.brand.as_ref().map(|brand| PublicBrandResponse::of(brand, view, urls)),
        breadcrumbs: breadcrumbs.map(|one| PublicCategoryResponse::of(one, view, urls)).collect(),
        images: full
            .image_file_ids
            .iter()
            .filter_map(|id| picture(&full, urls, view, *id))
            .collect(),
        options,
        attributes: shown(&found.attributes, &full.attributes, full.product.id, view),
        variants: variants.collect(),
        warranty: full
            .warranty
            .as_ref()
            .map(|one| PublicWarrantyResponse::of(one, &view.locale, &view.fallback)),
        translations: translations.collect(),
        seo: text.seo().into(),
        ai: PublicCatalogAiResponse::of(&text.ai_label, text.ai_reviewed),
        conditions,
        updated_at: full.product.updated_at,
    })
}

/// Trang sản phẩm `found` kèm địa chỉ ảnh của nó, của thương hiệu và các danh mục. `slug`: slug được hỏi, để báo lỗi.
pub(crate) async fn product_page(
    service: &PublicService,
    tenant: &TenantContext,
    view: &View,
    found: PublicProduct,
    slug: &str,
) -> Result<PublicProductResponse, Error> {
    let logo = found.brand.as_ref().and_then(|brand| brand.logo_file_id);
    let above = found.breadcrumbs.iter().filter_map(|one| one.category.image_file_id);
    let ids = found.full.image_file_ids.iter().copied().chain(logo).chain(above);
    let ids = ids.chain(found.contents.pictures());
    let urls = service.urls(tenant, ids).await?;
    let (locale, fallback) = (&view.locale, &view.fallback);
    let conditions = PublicSaleConditionsResponse::of(&found.conditions, locale, fallback)?;
    // Câu truy vấn đã đòi có chữ ở ngôn ngữ này; thiếu là nó vừa bị bỏ giữa hai lần đọc.
    page(found, conditions, &urls, view).ok_or_else(|| crate::public::product_not_found(slug))
}

/// Trang danh mục cuối `path` (từ danh mục gốc xuống nó).
pub(crate) async fn category_page(
    service: &PublicService,
    tenant: &TenantContext,
    view: &View,
    path: Vec<PublicCategory>,
) -> Result<PublicCategoryPageResponse, Error> {
    let seo = path.last().map(|last| last.text.seo()).unwrap_or_default();
    let urls =
        service.urls(tenant, path.iter().filter_map(|one| one.category.image_file_id)).await?;
    let mut path: Vec<PublicCategoryResponse> =
        path.into_iter().map(|one| PublicCategoryResponse::of(one, view, &urls)).collect();
    let category = path.pop().ok_or_else(crate::public::category_not_found)?;
    Ok(PublicCategoryPageResponse { category, parents: path, seo: seo.into() })
}

pub(crate) async fn brand_page(
    service: &PublicService,
    tenant: &TenantContext,
    view: &View,
    brand: &Brand,
) -> Result<PublicBrandResponse, Error> {
    let urls = service.urls(tenant, brand.logo_file_id).await?;
    Ok(PublicBrandResponse::of(brand, view, &urls))
}
