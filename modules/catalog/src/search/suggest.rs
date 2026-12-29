//! Gợi ý khi gõ ở website: vài sản phẩm và thương hiệu khớp chữ đang gõ dở. Cùng bộ tìm và cùng điều kiện "đang bán" với danh sách, nên không
//! gợi ý thứ mà danh sách không cho thấy.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::PageQuery;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::search::word_key;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Brand, Product};
use crate::public::{PublicFilter, PublicService, View};
use crate::public_http::{
    Public, PublicBrandResponse, PublicProductSummary, PublicQuery, answer_until, summaries, view,
};
use crate::public_list::{Asked, Sort};
use crate::text;

const PRODUCTS_MAX: usize = 8;
const BRANDS_MAX: usize = 4;
/// Số thương hiệu khớp chữ được xét mỗi lô.
const BRANDS_BATCH: u64 = 200;
/// Dưới chừng này chữ thì gần như thứ gì cũng khớp: không tìm.
const LETTERS_MIN: usize = 2;
/// Gợi ý trễ hơn thì người gõ đã gõ tiếp.
const TIME_LIMIT: Duration = Duration::from_secs(1);

pub(super) fn routes(service: Arc<PublicService>) -> Routes {
    routes![suggest_products].with_state(service)
}

/// What the buyer has typed so far.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SuggestQuery {
    /// Each word (the first 8 count) has to start a word of the name, summary, brand, SKUs, barcodes or synonyms of a product. At
    /// most 100 characters; with fewer than 2 letters or digits nothing is suggested.
    #[param(example = "chao g")]
    q: String,
}

/// Suggestions for a search box.
#[derive(Debug, Default, Serialize, Deserialize, Schema)]
pub(crate) struct SuggestionsResponse {
    /// Best match first, at most 8: the same products `GET /public/products` finds with this `q`.
    products: Vec<PublicProductSummary>,
    /// Brands with this in their name that have a product on sale here, A to Z, at most 4.
    brands: Vec<PublicBrandResponse>,
}

/// Suggest products and brands while a buyer types.
///
/// No sign-in needed. For the box where a buyer searches: call it when they pause typing, and list with
/// `GET /public/products?q=` when they send it. Answers carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/product-suggestions",
    public,
    params(PublicQuery, SuggestQuery),
    responses(
        (status = 200, description = "The suggestions; empty lists when nothing matches.", body = Data<SuggestionsResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website does not have this language (`catalog.public_locale_not_found`), or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 422, description = "A parameter is missing or invalid; see `errors`.", body = Problem),
        (status = 503, description = "The search took too long; code `db.query_timeout`. Show no suggestions.", body = Problem),
    )
)]
async fn suggest_products(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicQuery>,
    Query(typed): Query<SuggestQuery>,
) -> Public<Data<SuggestionsResponse>> {
    let q = text::query(Some(&typed.q))?;
    let letters = |q: &String| q.chars().filter(|one| one.is_alphanumeric()).count();
    let q = q.filter(|q| letters(q) >= LETTERS_MIN);
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        match q {
            Some(q) => service.suggest(&tenant, &view, q).await,
            None => Ok((Data { data: SuggestionsResponse::default() }, None)),
        }
    };
    answer_until(found.await)
}

impl PublicService {
    async fn suggest(
        &self,
        tenant: &TenantContext,
        view: &View,
        q: String,
    ) -> Result<(Data<SuggestionsResponse>, Option<Timestamp>), Error> {
        let brands = self.suggest_brands(tenant, view, &q).await?;
        let filter = PublicFilter { q: Some(q), ..PublicFilter::default() };
        let page = PageQuery::new(Some(PRODUCTS_MAX.to_string()), None, None);
        let asked = Asked::new(Sort::Relevance, page)?;
        let (listing, _) = self.products_within(tenant, view, &filter, &asked, TIME_LIMIT).await?;
        let products = summaries(self, tenant, view, &listing).await?;
        let logos = self.urls(tenant, brands.iter().filter_map(|brand| brand.logo_file_id)).await?;
        let brands = brands.iter().map(|brand| PublicBrandResponse::of(brand, view, &logos));
        let data = SuggestionsResponse { products, brands: brands.collect() };
        Ok((Data { data }, listing.prices.next_change))
    }

    /// Thương hiệu khớp chữ mà website này đang bán ít nhất một sản phẩm: tên của hãng sắp mở bán không được lộ ra.
    async fn suggest_brands(
        &self,
        tenant: &TenantContext,
        view: &View,
        q: &str,
    ) -> Result<Vec<Brand>, Error> {
        let read = tenant.db().read();
        let key = word_key(q);
        // `name_folded` không có khoảng trắng ở đầu.
        let named = key.split_whitespace().fold(Cond::all(), |all, word| {
            let starts = Brand::NAME_FOLDED.starts_with_verbatim(word);
            let inside = Brand::NAME_FOLDED.contains_verbatim(&format!(" {word}"));
            all.with(Cond::any().with(starts).with(inside))
        });
        // Xét từng lô tới khi đủ: nhiều hãng khớp chữ mà chưa bán gì thì hãng đang bán đứng sau vẫn phải ra. Hết giờ thì trả phần đã tìm được.
        let started = Instant::now();
        let mut after: Option<(String, Uuid)> = None;
        let mut found = Vec::new();
        loop {
            let left = TIME_LIMIT.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Ok(found);
            }
            let mut find = read.find::<Brand>().filter(named.clone());
            if let Some(units) = &view.units {
                find = find.filter(Brand::ORG_ID.is_in(units.clone()));
            }
            if let Some((name, id)) = &after {
                let same =
                    Cond::all().with(Brand::NAME_FOLDED.eq(name.clone())).with(Brand::ID.gt(*id));
                let later = Brand::NAME_FOLDED.gt(name.clone());
                find = find.filter(Cond::any().with(later).with(same));
            }
            let find = find.order_asc(Brand::NAME_FOLDED).order_asc(Brand::ID).limit(BRANDS_BATCH);
            let brands = find.within(left).all().await?;
            let Some(last) = brands.last() else { return Ok(found) };
            after = Some((last.name_folded.clone(), last.id));
            let whole = brands.len() as u64 == BRANDS_BATCH;
            let ids: Vec<Option<Uuid>> = brands.iter().map(|brand| Some(brand.id)).collect();
            let find = read.find::<Product>().filter(view.on_sale(&read, None, &[]));
            let find = find.filter(Product::BRAND_ID.is_in(ids)).within(left);
            let sold = find.select((Product::BRAND_ID,)).group_by(Product::BRAND_ID).all().await?;
            let sold: BTreeSet<Uuid> = sold.into_iter().filter_map(|(id,)| id).collect();
            found.extend(brands.into_iter().filter(|brand| sold.contains(&brand.id)));
            found.truncate(BRANDS_MAX);
            if !whole || found.len() == BRANDS_MAX {
                return Ok(found);
            }
        }
    }
}
