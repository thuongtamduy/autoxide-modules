//! Xem quy ước địa chỉ của các website và thử tiền tố trước khi đặt, như `/content/addresses`. Chỉ đọc: tiền tố đặt bằng cài đặt của
//! khách, mà core chỉ kiểm TỪNG giá trị lúc lưu, nên chỗ trùng giữa hai cài đặt chỉ nói ra được ở đây.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::http::{Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use content::api::Website;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::prefixes::{self, PrefixHistory, UsedPrefix};
use crate::addresses::{self, OwnPrefixes, Page, PrefixProblem, Prefixes};
use crate::categories::fail_if;
use crate::permissions::CATALOG_READ;
use crate::scope;

pub(crate) fn routes(service: Arc<PrefixHistory>) -> Routes {
    routes![get_addresses, check_addresses].with_state(service)
}

/// A prefix used before.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FormerCatalogPrefixResponse {
    /// `product_prefix`, `category_prefix`, `brand_prefix` or `collection_prefix`.
    #[schema(example = "product_prefix")]
    field: String,
    #[schema(example = "/shop")]
    prefix: String,
}

/// Something wrong with the address prefixes of a website.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogAddressProblemResponse {
    /// `catalog.prefix_duplicate`, `catalog.prefix_is_locale`, `catalog.prefix_in_content` or `catalog.prefix_is_page`.
    #[schema(example = "catalog.prefix_duplicate")]
    code: String,
    /// What is wrong, in English.
    message: String,
}

/// How a website builds the addresses of the catalog: a product at `<product_prefix>/<slug>`, a category at
/// `<category_prefix>/<slug>`, a brand at `<brand_prefix>/<slug>`, a collection at
/// `<collection_prefix>/<slug>`; languages other than the default one under `/<language>`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogAddressesResponse {
    /// Key of the website in `content.sites`; `null`: what applies to the whole tenant.
    site: Option<String>,
    /// Unit of the organization tree of the website; the tenant's root for the whole tenant.
    org_id: Uuid,
    #[schema(example = "/san-pham")]
    product_prefix: String,
    #[schema(example = "/danh-muc")]
    category_prefix: String,
    #[schema(example = "/thuong-hieu")]
    brand_prefix: String,
    #[schema(example = "/bo-suu-tap")]
    collection_prefix: String,
    /// Prefixes used before: addresses under them redirect to the ones of today.
    former_prefixes: Vec<FormerCatalogPrefixResponse>,
    /// What is wrong with the settings: prefixes that clash are not used, those shown above apply instead.
    problems: Vec<CatalogAddressProblemResponse>,
}

/// How the websites of the tenant build the addresses of the catalog.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CatalogAddressListResponse {
    /// What applies to the whole tenant first, then each website of the tenant setting `content.sites`.
    websites: Vec<CatalogAddressesResponse>,
}

/// Prefixes to try. A field left out stays as it is now.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckCatalogAddressesRequest {
    /// Key of the website in `content.sites`; left out: the settings of the whole tenant.
    site: Option<String>,
    #[schema(example = "/shop")]
    product_prefix: Option<String>,
    category_prefix: Option<String>,
    brand_prefix: Option<String>,
    collection_prefix: Option<String>,
}

impl PrefixHistory {
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<CatalogAddressListResponse, Error> {
        let websites = prefixes::websites(&self.shops, self.content.as_ref(), tenant).await?;
        let read = tenant.db().read();
        let root = root_of(tenant.id()).as_uuid();
        let mut units: Vec<Uuid> = websites.iter().map(|(site, _)| site.org_id).collect();
        units.push(root);
        let used = prefixes::of_units(&read, units).await?;
        // Trang đang đăng đã được tránh; trang nháp ở đó mà người gọi đọc được thì báo: nó không đăng được nữa cho tới khi một bên đổi.
        let paths = websites.iter().flat_map(|(_, settled)| settled.prefixes.all());
        let paths: Vec<String> = paths.map(str::to_owned).collect();
        let pages = self.content.pages_at(tenant, &paths, Some(principal)).await?;
        let mut shown = Vec::new();
        for (site, settled) in websites {
            // Chỉ website của nút người gọi đọc được.
            let hidden = || not_found(site.key.as_deref().unwrap_or_default());
            match scope::read(principal, &read, site.org_id, hidden).await {
                Ok(()) => {
                    let here = prefixes::on_site(tenant, &site, &pages).await?.into_iter();
                    let here = here.filter(|path| settled.prefixes.all().contains(&path.as_str()));
                    let drafts = here.map(|prefix| PrefixProblem::Page { prefix });
                    let problems = settled.problem.iter().cloned().chain(drafts);
                    let problems = problems.map(|problem| problem_error(&problem));
                    shown.push(response(
                        &site,
                        &settled.prefixes,
                        former(&used, &[site.org_id, root], &settled.prefixes),
                        problems.collect(),
                    ));
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Forbidden) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(CatalogAddressListResponse { websites: shown })
    }

    /// Quy ước sẽ có khi đặt `wanted`, hay lỗi nói vì sao không được. Không ghi gì.
    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        wanted: CheckCatalogAddressesRequest,
    ) -> Result<CatalogAddressesResponse, Error> {
        let websites = prefixes::websites(&self.shops, self.content.as_ref(), tenant).await?;
        let key = wanted.site.as_deref().map(str::trim);
        let found = websites.iter().find(|(site, _)| site.key.as_deref() == key);
        let missing = || not_found(key.unwrap_or_default());
        let (site, now) = found.ok_or_else(missing)?.clone();
        let read = tenant.db().read_latest();
        scope::read(principal, &read, site.org_id, missing).await?;
        let mut problems = Vec::new();
        let mut one = |field: &'static str, raw: Option<String>| {
            let raw = raw?;
            let prefix = addresses::parse_prefix(&raw);
            if prefix.is_none() {
                problems.push(FieldError::new(
                    field,
                    "invalid",
                    "must be a path such as `/san-pham`: lowercase letters, digits and `-`, at most 100 characters",
                ));
            }
            prefix
        };
        let own = OwnPrefixes {
            product: one("product_prefix", wanted.product_prefix),
            category: one("category_prefix", wanted.category_prefix),
            brand: one("brand_prefix", wanted.brand_prefix),
            collection: one("collection_prefix", wanted.collection_prefix),
        };
        fail_if(problems)?;
        // Đè lên đúng tầng sẽ đặt rồi tính như lúc đọc: cài đặt khác của tầng đó đang sai thì cả tầng bị bỏ, và phải nói ra ở đây.
        let mut layers = self.shops.layers(tenant, key).await?;
        match key {
            None => layers.tenant = layers.tenant.over(&own),
            Some(_) => layers.site = Some(layers.site.unwrap_or_default().over(&own)),
        }
        // Cả trang nháp người gọi đọc được: nó sẽ được đăng. Trang nháp khác thì không nói ra, và nó không đăng vào đây được. Cài đặt chung thì xét
        // trang của mọi chi nhánh, vì website của chúng dùng theo.
        let pages = self.content.pages_at(tenant, &layers.paths(), Some(principal)).await?;
        let pages = prefixes::on_site(tenant, &site, &pages).await?;
        let after = layers.settle(&site.addresses, &pages);
        // Chỗ đụng có sẵn ở phần không định đổi, mà phần định đổi vẫn có hiệu lực, thì không cản.
        if after.prefixes.with(&own) != after.prefixes
            && let Some(problem) = &after.problem
        {
            return Err(problem_error(problem));
        }
        let prefixes = after.prefixes;
        if key.is_none() {
            // Đổi chung cho cả khách là đổi luôn ở website không đặt riêng: chỗ đụng MỚI ở đó cũng phải nói ra.
            for (other, before) in websites.iter().filter(|(other, _)| other.key.is_some()) {
                let mut layers = self.shops.layers(tenant, other.key.as_deref()).await?;
                layers.tenant = layers.tenant.over(&own);
                let after = layers.settle(&other.addresses, &[]).problem;
                if let Some(problem) = after.filter(|after| before.problem.as_ref() != Some(after))
                {
                    return Err(problem_error(&problem));
                }
            }
        }
        let root = root_of(tenant.id()).as_uuid();
        let used = prefixes::of_units(&tenant.db().read(), vec![site.org_id, root]).await?;
        let mut former = former(&used, &[site.org_id, root], &prefixes);
        // Tiền tố đang dùng sẽ thành tiền tố cũ.
        for page in Page::ALL {
            let old = (page, now.prefixes.of(page).to_owned());
            if old.1 != prefixes.of(page) && !former.contains(&old) {
                former.push(old);
            }
        }
        Ok(response(&site, &prefixes, former, Vec::new()))
    }
}

fn response(
    site: &Website,
    prefixes: &Prefixes,
    former: Vec<(Page, String)>,
    problems: Vec<Error>,
) -> CatalogAddressesResponse {
    let former = former.into_iter().map(|(page, prefix)| FormerCatalogPrefixResponse {
        field: page.field().to_owned(),
        prefix,
    });
    let problems = problems.into_iter().map(|error| CatalogAddressProblemResponse {
        code: error.code().to_owned(),
        message: error.to_string(),
    });
    CatalogAddressesResponse {
        site: site.key.clone(),
        org_id: site.org_id,
        product_prefix: prefixes.product.clone(),
        category_prefix: prefixes.category.clone(),
        brand_prefix: prefixes.brand.clone(),
        collection_prefix: prefixes.collection.clone(),
        former_prefixes: former.collect(),
        problems: problems.collect(),
    }
}

/// Tiền tố từng dùng ở `units` mà nay không dùng, mỗi cái một lần.
fn former(used: &[UsedPrefix], units: &[Uuid], now: &Prefixes) -> Vec<(Page, String)> {
    let mut former: Vec<(Page, String)> = Vec::new();
    for row in used.iter().filter(|row| units.contains(&row.org_id)) {
        let Some(page) = Page::parse(&row.kind) else { continue };
        let one = (page, row.prefix.clone());
        if now.of(page) != row.prefix && !former.contains(&one) {
            former.push(one);
        }
    }
    former
}

pub(super) fn problem_error(problem: &PrefixProblem) -> Error {
    match problem {
        PrefixProblem::Duplicate { prefix } => Error::new(
            ErrorKind::Validation,
            "catalog.prefix_duplicate",
            "Products, categories, brands and collections need different address prefixes, but two of them are `{prefix}`.",
        )
        .with_param("prefix", prefix),
        PrefixProblem::Locale { prefix, locale } => Error::new(
            ErrorKind::Validation,
            "catalog.prefix_is_locale",
            "The address prefix `{prefix}` starts with `{locale}`, a language of the catalog: addresses there belong to that \
             language.",
        )
        .with_param("prefix", prefix)
        .with_param("locale", locale),
        PrefixProblem::Content { prefix } => Error::new(
            ErrorKind::Validation,
            "catalog.prefix_in_content",
            "The website already puts its posts, post categories or tags at `{prefix}`.",
        )
        .with_param("prefix", prefix),
        PrefixProblem::Page { prefix } => Error::conflict(
            "catalog.prefix_is_page",
            "A page of the website (`content` module) is at `{prefix}`: it and its subpages would hide what is under this \
             address prefix. Choose another prefix, or change the slug of the page first.",
        )
        .with_param("prefix", prefix),
    }
}

fn not_found(site: &str) -> Error {
    Error::not_found(
        "catalog.website_not_found",
        "The tenant setting `content.sites` has no website `{site}`.",
    )
    .with_param("site", site)
}

/// Show how the websites build the addresses of the catalog.
///
/// Requires `catalog.read`; only the websites of units you may read are listed. The prefixes are tenant settings
/// (`catalog.product_prefix`, `catalog.category_prefix`, `catalog.brand_prefix`, `catalog.collection_prefix`, and those of
/// each website in `catalog.sites`).
#[endpoint(
    get,
    path = "/addresses",
    permission = "catalog.read",
    responses(
        (status = 200, description = "The addresses of the whole tenant and of each website.", body = Data<CatalogAddressListResponse>),
    )
)]
async fn get_addresses(
    State(service): State<Arc<PrefixHistory>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<CatalogAddressListResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(Data { data: service.list(&tenant, &principal).await? })
}

/// Try address prefixes before setting them.
///
/// Requires `catalog.read` at the unit of the website. Changes nothing. Answers what the addresses would be, the prefixes
/// that would redirect included, or what is wrong. Then set them with `PUT /api/v1/kernel/settings/{name}`, which refuses
/// the same mistakes one setting at a time, but does not mention a page that is still a draft.
#[endpoint(
    post,
    path = "/addresses/check",
    permission = "catalog.read",
    request_body = CheckCatalogAddressesRequest,
    responses(
        (status = 200, description = "These prefixes can be used.", body = Data<CatalogAddressesResponse>),
        (status = 404, description = "There is no website with the key `site`; code `catalog.website_not_found`.", body = Problem),
        (status = 409, description = "A page of the website, published or not, is at one of the prefixes (`catalog.prefix_is_page`).", body = Problem),
        (status = 422, description = "A prefix is malformed (see `errors`), two are the same (`catalog.prefix_duplicate`), one starts with a language of the catalog (`catalog.prefix_is_locale`), or posts, post categories or tags are there (`catalog.prefix_in_content`).", body = Problem),
    )
)]
async fn check_addresses(
    State(service): State<Arc<PrefixHistory>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CheckCatalogAddressesRequest>,
) -> Result<Data<CatalogAddressesResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(Data { data: service.check(&tenant, &principal, input).await? })
}
