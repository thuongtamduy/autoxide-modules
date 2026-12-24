//! Kiểu vào / ra của số đo biến thể và bảo hành, và endpoint bảo hành. Số đo đi cùng endpoint của biến thể (`products_http.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ai_label;
use crate::permissions::{CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;
use crate::products_dto::ProductResponse;
use crate::products_edit::Edit;
use crate::products_http::tagged;
use crate::variants_facts::{NetContent, NetInput, Term, TermInput, Tracking};
use crate::variants_warranty::{Warranty, WarrantyEdit, WarrantyTextInput};

pub(crate) fn routes(service: Arc<ProductService>) -> Routes {
    routes![set_warranty, remove_warranty].with_state(service)
}

// ---- trả về ------------------------------------------------------------------------------------------------------------

/// What one variant contains, packaging excluded: `count` packs of `value` `unit` each.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct NetContentResponse {
    #[schema(example = 330)]
    value: i32,
    /// `mg`, `g`, `kg`, `ml`, `l`, `m3`, `mm`, `cm`, `m`, `cm2`, `m2` or `piece`.
    #[schema(example = "ml")]
    unit: String,
    /// Packs inside; 1 for a single one.
    #[schema(example = 6)]
    count: i32,
    /// All of it in `base_unit`, a whole number: compare two sizes, or work out a price per unit, with this.
    #[schema(example = 1980)]
    base_total: i64,
    /// `mg` (mass), `ml` (volume), `mm` (length), `cm2` (area) or `piece`.
    #[schema(example = "ml")]
    base_unit: String,
}

impl From<NetContent> for NetContentResponse {
    fn from(net: NetContent) -> Self {
        NetContentResponse {
            value: net.value,
            unit: net.unit.code.to_owned(),
            count: net.count,
            base_total: net.base_total(),
            base_unit: net.unit.base.to_owned(),
        }
    }
}

/// A length of time.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogTermResponse {
    #[schema(example = 12)]
    value: i32,
    /// `day`, `month` or `year`.
    #[schema(example = "month")]
    unit: String,
}

impl From<Term> for CatalogTermResponse {
    fn from(term: Term) -> Self {
        CatalogTermResponse { value: term.value, unit: term.unit.as_str().to_owned() }
    }
}

/// What a warehouse has to record when the variant comes in and goes out.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct VariantTrackingResponse {
    /// The lot (batch) number.
    lots: bool,
    /// The serial number of each item.
    serials: bool,
    /// The expiry date of the lot or item.
    expiry: bool,
}

impl From<Tracking> for VariantTrackingResponse {
    fn from(tracking: Tracking) -> Self {
        let Tracking { lots, serials, expiry } = tracking;
        VariantTrackingResponse { lots, serials, expiry }
    }
}

/// The warranty in one language. Plain text: escape it when you put it in HTML.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct WarrantyTextResponse {
    #[schema(example = "vi")]
    locale: String,
    /// Where to bring the goods; empty when not set, like the two below.
    #[schema(example = "Trung tâm bảo hành, 1 Phố Mẫu, Hà Nội")]
    place: String,
    /// What the warranty covers and how it is carried out.
    conditions: String,
    /// What it does not cover.
    exclusions: String,
}

/// The warranty of a product.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct WarrantyResponse {
    /// `false`: the seller states that there is none.
    covered: bool,
    /// How long; `null` when `covered` is `false`.
    term: Option<CatalogTermResponse>,
    /// It runs from the `purchase`, the `delivery` or the `activation`; `null` when `covered` is `false`.
    #[schema(example = "delivery")]
    starts: Option<String>,
    /// Ordered by language.
    translations: Vec<WarrantyTextResponse>,
}

impl From<Warranty> for WarrantyResponse {
    fn from(warranty: Warranty) -> Self {
        let translations = warranty.texts.into_iter().map(|(locale, text)| WarrantyTextResponse {
            locale,
            place: text.place,
            conditions: text.conditions,
            exclusions: text.exclusions,
        });
        WarrantyResponse {
            covered: warranty.term.is_some(),
            term: warranty.term.map(|(term, _)| term.into()),
            starts: warranty.term.map(|(_, starts)| starts.as_str().to_owned()),
            translations: translations.collect(),
        }
    }
}

/// What one variant contains, as a page shows it.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PublicNetContentResponse {
    /// In words, in the language asked for.
    #[schema(example = "6 × 330 ml")]
    text: String,
    #[serde(flatten)]
    content: NetContentResponse,
}

impl PublicNetContentResponse {
    pub(crate) fn of(net: NetContent, locale: &str) -> Self {
        PublicNetContentResponse { text: net.words(locale), content: net.into() }
    }
}

/// A length of time, as a page shows it.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PublicDurationResponse {
    /// In words, in the language asked for.
    #[schema(example = "12 tháng")]
    text: String,
    #[serde(flatten)]
    term: CatalogTermResponse,
}

impl PublicDurationResponse {
    pub(crate) fn of(term: Term, locale: &str) -> Self {
        PublicDurationResponse { text: term.words(locale), term: term.into() }
    }
}

/// The warranty, as a product page shows it. Texts are plain: escape them when you put them in HTML.
#[derive(Debug, Clone, Serialize, Deserialize, Schema)]
pub(crate) struct PublicWarrantyResponse {
    /// `false`: there is none; say so.
    covered: bool,
    /// How long; `null` when `covered` is `false`.
    term: Option<PublicDurationResponse>,
    /// It runs from the `purchase`, the `delivery` or the `activation`; `null` when `covered` is `false`.
    #[schema(example = "delivery")]
    starts: Option<String>,
    /// Where to bring the goods; empty when not stated, like the two below.
    place: String,
    /// What the warranty covers and how it is carried out.
    conditions: String,
    /// What it does not cover.
    exclusions: String,
}

impl PublicWarrantyResponse {
    pub(crate) fn of(warranty: &Warranty, locale: &str, fallback: &str) -> Self {
        let text = warranty.text_in(locale, fallback).cloned().unwrap_or_default();
        PublicWarrantyResponse {
            covered: warranty.term.is_some(),
            term: warranty.term.map(|(term, _)| PublicDurationResponse::of(term, locale)),
            starts: warranty.term.map(|(_, starts)| starts.as_str().to_owned()),
            place: text.place,
            conditions: text.conditions,
            exclusions: text.exclusions,
        }
    }
}

// ---- gửi lên -----------------------------------------------------------------------------------------------------------

/// What one variant contains, packaging excluded. Whole numbers only: 1.5 litres is `1500` `ml`.
#[derive(Debug, Clone, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NetContentRequest {
    /// 1 to 1000000.
    #[schema(example = 330)]
    value: i32,
    /// `mg`, `g`, `kg`, `ml`, `l`, `m3`, `mm`, `cm`, `m`, `cm2`, `m2` or `piece`.
    #[schema(example = "ml")]
    unit: String,
    /// Packs of that size inside, 1 to 1000: a six-pack of 330 ml is `6`. Omitted: 1.
    #[serde(default = "one")]
    #[schema(example = 6)]
    count: i32,
}

fn one() -> i32 {
    1
}

impl From<NetContentRequest> for NetInput {
    fn from(net: NetContentRequest) -> Self {
        NetInput { value: net.value, unit: net.unit, count: net.count }
    }
}

/// A length of time, at most 100 years.
#[derive(Debug, Clone, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogTermRequest {
    #[schema(example = 12)]
    value: i32,
    /// `day`, `month` or `year`.
    #[schema(example = "month")]
    unit: String,
}

impl From<CatalogTermRequest> for TermInput {
    fn from(term: CatalogTermRequest) -> Self {
        TermInput { value: term.value, unit: term.unit }
    }
}

/// The warranty in one language, as you send it. Plain text.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WarrantyTextRequest {
    /// Language code (BCP 47), one enabled for the catalog (`catalog.locales`).
    #[schema(example = "vi")]
    locale: String,
    /// Where to bring the goods, at most 500 characters.
    #[serde(default)]
    place: String,
    /// What it covers and how it is carried out, at most 3000 characters.
    #[serde(default)]
    conditions: String,
    /// What it does not cover, at most 3000 characters.
    #[serde(default)]
    exclusions: String,
}

/// The warranty of a product.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetWarrantyRequest {
    /// `false` states that there is no warranty; leave the rest out. Default `true`.
    #[serde(default = "yes")]
    covered: bool,
    /// How long it lasts. Required when `covered`.
    term: Option<CatalogTermRequest>,
    /// It runs from the `purchase`, the `delivery` (default) or the `activation`.
    starts: Option<String>,
    /// At most 20 languages.
    #[serde(default)]
    translations: Vec<WarrantyTextRequest>,
}

fn yes() -> bool {
    true
}

impl From<SetWarrantyRequest> for WarrantyEdit {
    fn from(given: SetWarrantyRequest) -> Self {
        if !given.covered && given.term.is_none() && given.translations.is_empty() {
            return WarrantyEdit::NotCovered;
        }
        let texts = given.translations.into_iter().map(|text| WarrantyTextInput {
            locale: text.locale,
            place: Some(text.place),
            conditions: Some(text.conditions),
            exclusions: Some(text.exclusions),
        });
        WarrantyEdit::Covered {
            replace: true,
            covered: given.covered,
            term: given.term.map(TermInput::from),
            starts: given.starts,
            texts: texts.collect(),
        }
    }
}

/// Set the warranty of a product.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. Replaces all of it, every language included. The product page shows it.
#[endpoint(
    put,
    path = "/products/{id}/warranty",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetWarrantyRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 400, description = "A language the warranty does not have yet is not enabled; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "It is on sale and would no longer be fit for it (`catalog.not_ready`, see `errors`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_warranty(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetWarrantyRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let edit = Edit::Warranty(input.into());
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}

/// Remove the warranty of a product.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. The product page then says nothing about a warranty; to state that there is none, set
/// `covered` to `false` instead.
#[endpoint(
    delete,
    path = "/products/{id}/warranty",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "It is on sale and would no longer be fit for it (`catalog.not_ready`, see `errors`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn remove_warranty(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let edit = Edit::Warranty(WarrantyEdit::Remove);
    Ok(tagged(service.edit(&tenant, &principal, id, edit, expected).await?))
}
