//! Khuyến mại cho website, không cần đăng nhập: thông tin luật buộc công khai (Luật Thương mại Điều 97), và giá sau khuyến mại của từng món.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Params, Path, PublicCache, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use content::api::SiteChoice;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::programs::page_of;
use super::views::{BenefitResponse, TargetResponse, targets};
use crate::offers::shop::Shown;
use crate::programs::from_json;
use crate::service::PromotionService;

/// CDN giữ câu trả lời tối đa chừng này; lúc đặt hàng vẫn tính lại.
const FRESH_SECONDS: u32 = 30;
const IDS_MAX: usize = 100;

pub(super) fn routes(service: Arc<PromotionService>) -> Routes {
    routes![list_public_programs, get_public_program, get_public_prices].with_state(service)
}

/// Which website.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicSiteQuery {
    /// Key of the website (tenant setting `content.sites`). Omitted: the website of the domain the request came through, when that domain is
    /// attached to a unit; else the whole tenant.
    site: Option<String>,
}

/// Which prices.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicPricesQuery {
    /// Ids of variants, separated by commas, at most 100.
    #[param(example = "01981f6e-7a00-7000-8000-000000000001")]
    variant_ids: String,
    /// Key of the website (tenant setting `content.sites`). Omitted: the website of the domain the request came through, when that domain is
    /// attached to a unit; else the whole tenant.
    site: Option<String>,
}

/// Who runs a promotion.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicSellerResponse {
    name: Option<String>,
    address: Option<String>,
    phone: Option<String>,
    /// Where the promotion holds.
    area: Option<String>,
}

/// A promotion as buyers may see it. Show them all of it: the law asks for the seller, the area, the dates, the conditions and what is given.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicProgramResponse {
    id: Uuid,
    title: String,
    title_en: Option<String>,
    terms: Option<String>,
    terms_en: Option<String>,
    #[schema(inline)]
    benefit: BenefitResponse,
    #[schema(example = "VND")]
    currency: String,
    /// The goods it is about; empty: all goods except those the law does not let anyone promote.
    include: Vec<TargetResponse>,
    exclude: Vec<TargetResponse>,
    gifts: Vec<TargetResponse>,
    /// `true`: only for some groups of customers.
    for_groups: bool,
    first_order: bool,
    min_amount_minor: i64,
    min_quantity: i64,
    max_uses_per_buyer: Option<i64>,
    /// How many orders may have it in all; `null`: no limit.
    max_uses: Option<i64>,
    /// How many more orders may have it now.
    uses_left: Option<i64>,
    /// `automatic`, or `code`: the buyer types one.
    trigger: String,
    /// Codes everybody may use.
    codes: Vec<String>,
    starts_at: Timestamp,
    ends_at: Timestamp,
    #[schema(inline)]
    seller: PublicSellerResponse,
}

impl TryFrom<Shown> for PublicProgramResponse {
    type Error = Error;

    fn try_from(shown: Shown) -> Result<Self, Error> {
        let Shown { program: row, codes, seller } = shown;
        Ok(PublicProgramResponse {
            benefit: BenefitResponse::of(&row)?,
            include: targets(&row.include)?,
            exclude: targets(&row.exclude)?,
            gifts: targets(&row.gifts)?,
            for_groups: !from_json::<Vec<Uuid>>(&row.group_ids)?.is_empty(),
            uses_left: row.max_uses.map(|most| (most - row.used_count).max(0)),
            id: row.id,
            title: row.title,
            title_en: row.title_en,
            terms: row.terms,
            terms_en: row.terms_en,
            currency: row.currency,
            first_order: row.first_order,
            min_amount_minor: row.min_amount_minor,
            min_quantity: row.min_quantity,
            max_uses_per_buyer: row.max_uses_per_buyer,
            max_uses: row.max_uses,
            trigger: row.trigger,
            codes,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            seller: PublicSellerResponse {
                name: seller.name,
                address: seller.address,
                phone: seller.phone,
                area: seller.area,
            },
        })
    }
}

/// The price of one item, bought alone by somebody who is not signed in.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicPriceResponse {
    variant_id: Uuid,
    /// Without promotions, tax included.
    #[schema(example = 100000)]
    amount_minor: i64,
    /// After the promotions that apply by themselves. A cart can get more, for quantity, or less, when promotions exclude each other.
    #[schema(example = 90000)]
    price_minor: i64,
    #[schema(example = "VND")]
    currency: String,
    /// The promotions in it; empty: none.
    program_ids: Vec<Uuid>,
    /// Another price may hold from this moment.
    until: Option<Timestamp>,
}

fn ids(raw: &str) -> Result<Vec<Uuid>, Error> {
    let parsed: Result<BTreeSet<Uuid>, _> =
        raw.split(',').map(str::trim).filter(|one| !one.is_empty()).map(Uuid::parse_str).collect();
    match parsed {
        Ok(ids) if !ids.is_empty() && ids.len() <= IDS_MAX => Ok(ids.into_iter().collect()),
        _ => Err(Error::validation(vec![
            FieldError::new(
                "variant_ids",
                "format",
                "must be 1 to {max} ids of variants separated by commas",
            )
            .with_param("max", IDS_MAX),
        ])),
    }
}

/// List the promotions a website shows.
///
/// No sign-in needed. Those that are listed and hold now. Answers carry `Cache-Control` for shared caches.
#[endpoint(
    get,
    path = "/public/programs",
    public,
    params(PublicSiteQuery, PageQuery),
    responses(
        (status = 200, description = "One page of promotions.", body = Page<PublicProgramResponse>),
        (status = 404, description = "There is no such website; code `promotions.site_not_found`.", body = Problem),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_public_programs(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicSiteQuery>,
    Query(page): Query<PageQuery>,
) -> Result<PublicCache<Page<PublicProgramResponse>>, Error> {
    let page = PageRequest::try_from(page)?;
    let shop = service.shop(&tenant, SiteChoice::of(query.site.as_deref(), &domain)).await?;
    let found = service.shown_programs(&tenant, &shop, None, &page).await?;
    Ok(PublicCache::new(page_of(found)?, FRESH_SECONDS))
}

/// Get a promotion a website shows.
///
/// No sign-in needed. One that is not listed or does not hold now answers `404`.
#[endpoint(
    get,
    path = "/public/programs/{id}",
    public,
    params(("id" = Uuid, Path, description = "Id of the promotion."), PublicSiteQuery),
    responses(
        (status = 200, description = "The promotion.", body = Data<PublicProgramResponse>),
        (status = 404, description = "There is no such website (`promotions.site_not_found`) or promotion (`promotions.program_not_found`).", body = Problem),
    )
)]
async fn get_public_program(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(id): Path<Uuid>,
    Query(query): Query<PublicSiteQuery>,
) -> Result<PublicCache<Data<PublicProgramResponse>>, Error> {
    let shop = service.shop(&tenant, SiteChoice::of(query.site.as_deref(), &domain)).await?;
    let shown = service.shown_program(&tenant, &shop, id).await?;
    Ok(PublicCache::new(Data { data: shown.try_into()? }, FRESH_SECONDS))
}

/// Get what variants cost after promotions.
///
/// No sign-in needed. For product pages and lists: what one item costs when it is bought alone. Variants this website does not sell are left out. The cart has the last word.
#[endpoint(
    get,
    path = "/public/prices",
    public,
    params(PublicPricesQuery),
    responses(
        (status = 200, description = "One entry for each variant on sale.", body = Data<Vec<PublicPriceResponse>>),
        (status = 404, description = "There is no such website; code `promotions.site_not_found`.", body = Problem),
        (status = 422, description = "A parameter is missing or invalid; see `errors`.", body = Problem),
    )
)]
async fn get_public_prices(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicPricesQuery>,
) -> Result<PublicCache<Data<Vec<PublicPriceResponse>>>, Error> {
    let ids = ids(&query.variant_ids)?;
    let shop = service.shop(&tenant, SiteChoice::of(query.site.as_deref(), &domain)).await?;
    let (currency, prices) = service.shown_prices(&tenant, &shop, &ids).await?;
    let data = prices.into_iter().map(|one| PublicPriceResponse {
        variant_id: one.variant_id,
        amount_minor: one.amount,
        price_minor: one.price,
        currency: currency.code().to_owned(),
        program_ids: one.programs,
        until: one.until,
    });
    Ok(PublicCache::new(Data { data: data.collect() }, FRESH_SECONDS))
}
