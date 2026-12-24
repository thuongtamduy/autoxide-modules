//! Endpoint REST và tool MCP của quy ước địa chỉ (`addresses_view.rs`), dưới `/api/v1/content/addresses`. Chỉ đọc: tiền tố và
//! danh sách website đặt bằng cài đặt của khách (`PUT /api/v1/kernel/settings/{name}`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::addresses_view::{AddressView, AddressViews, Wanted, field_of};
use crate::permissions::CONTENT_READ;

pub(crate) fn routes(service: Arc<AddressViews>) -> Routes {
    routes![get_addresses, check_addresses].with_state(service)
}

/// How the websites of the tenant build their addresses.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AddressesResponse {
    /// What applies to the whole tenant first, then each website of the tenant setting `content.sites`.
    websites: Vec<WebsiteAddressesResponse>,
}

/// How a website builds its addresses: a post at `<post_prefix>/<slug>`, a category at `<category_prefix>/<slug>`, a tag at
/// `<tag_prefix>/<slug>`, a page at its own path; languages other than the default one under `/<language>`.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct WebsiteAddressesResponse {
    /// Key of the website in `content.sites`; `null`: what applies to the whole tenant.
    #[schema(example = "ha-noi")]
    site: Option<String>,
    /// Unit of the organization tree of the website; the tenant's root for the whole tenant.
    org_id: Uuid,
    /// Prefix of posts; `/`: none.
    #[schema(example = "/bai-viet")]
    post_prefix: String,
    #[schema(example = "/chuyen-muc")]
    category_prefix: String,
    #[schema(example = "/the")]
    tag_prefix: String,
    /// Languages of the website (BCP 47).
    locales: Vec<String>,
    /// The language without a prefix.
    #[schema(example = "vi")]
    default_locale: String,
    /// Prefixes used before: addresses under them redirect to the ones of today.
    former_prefixes: Vec<FormerPrefixResponse>,
    /// What is wrong with the settings. Prefixes that clash with each other or with a language are not used: the ones
    /// shown above apply instead.
    problems: Vec<AddressProblemResponse>,
}

/// A prefix used before.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FormerPrefixResponse {
    /// `post_prefix`, `category_prefix` or `tag_prefix`.
    #[schema(example = "post_prefix")]
    field: String,
    #[schema(example = "/blog")]
    prefix: String,
}

/// Something wrong with the addresses of a website.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AddressProblemResponse {
    /// `content.prefix_duplicate`, `content.prefix_is_locale`, `content.prefix_is_page` or
    /// `content.site_locale_not_enabled`.
    #[schema(example = "content.prefix_is_page")]
    code: String,
    /// What is wrong, in English.
    message: String,
}

/// `""` (không tiền tố) viết như trong cài đặt.
fn shown(prefix: &str) -> String {
    if prefix.is_empty() { "/".to_owned() } else { prefix.to_owned() }
}

impl From<AddressView> for WebsiteAddressesResponse {
    fn from(view: AddressView) -> Self {
        let (prefixes, locales) = (view.address.prefixes, view.address.locales);
        WebsiteAddressesResponse {
            site: view.site,
            org_id: view.org,
            post_prefix: shown(&prefixes.post),
            category_prefix: prefixes.category,
            tag_prefix: prefixes.tag,
            default_locale: locales.default_locale().to_owned(),
            locales: locales.list().to_vec(),
            former_prefixes: view
                .former
                .into_iter()
                .map(|(scope, prefix)| FormerPrefixResponse {
                    field: field_of(&scope).to_owned(),
                    prefix: shown(&prefix),
                })
                .collect(),
            problems: view
                .problems
                .into_iter()
                .map(|problem| AddressProblemResponse {
                    code: problem.code().to_owned(),
                    message: problem.to_string(),
                })
                .collect(),
        }
    }
}

/// Prefixes and languages to try. A field left out stays as it is now.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckAddressesRequest {
    /// Key of the website in `content.sites`; left out: the settings of the whole tenant.
    site: Option<String>,
    /// Prefix of posts, or `/` for none.
    #[schema(example = "/tin-tuc")]
    post_prefix: Option<String>,
    /// Prefix of categories.
    category_prefix: Option<String>,
    /// Prefix of tags.
    tag_prefix: Option<String>,
    /// Languages of the website (BCP 47), some of those of the tenant; only together with `site`. Left out: as they are
    /// now.
    #[schema(example = json!(["vi", "en"]))]
    locales: Option<Vec<String>>,
    /// The language of the website without a prefix, one of `locales`.
    #[schema(example = "vi")]
    default_locale: Option<String>,
}

impl From<CheckAddressesRequest> for Wanted {
    fn from(input: CheckAddressesRequest) -> Self {
        Wanted {
            site: input.site,
            post: input.post_prefix,
            category: input.category_prefix,
            tag: input.tag_prefix,
            locales: input.locales,
            default_locale: input.default_locale,
        }
    }
}

/// Show how the websites build their addresses.
///
/// Requires `content.read`; only the websites of units you may read are listed. The prefixes are tenant settings
/// (`content.post_prefix`, `content.category_prefix`, `content.tag_prefix`, and those of each website in `content.sites`).
#[endpoint(
    get,
    path = "/addresses",
    permission = "content.read",
    responses(
        (status = 200, description = "The addresses of the whole tenant and of each website.", body = Data<AddressesResponse>),
    )
)]
async fn get_addresses(
    State(service): State<Arc<AddressViews>>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<AddressesResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let websites = service.all(&tenant, &principal).await?.into_iter().map(Into::into).collect();
    Ok(Data { data: AddressesResponse { websites } })
}

/// Try address prefixes and languages of a website before setting them.
///
/// Requires `content.read` at the unit of the website. Changes nothing. Answers what the website's addresses would be, the
/// prefixes that would redirect included, or what is wrong. Then set them with `PUT /api/v1/kernel/settings/{name}`, which
/// refuses the same mistakes one setting at a time, but does not mention a page that is still a draft.
#[endpoint(
    post,
    path = "/addresses/check",
    permission = "content.read",
    request_body = CheckAddressesRequest,
    responses(
        (status = 200, description = "These prefixes can be used.", body = Data<WebsiteAddressesResponse>),
        (status = 404, description = "There is no website with the key `site`; code `content.site_not_found`.", body = Problem),
        (status = 409, description = "A page is at one of the prefixes; code `content.prefix_is_page`.", body = Problem),
        (status = 422, description = "A prefix is malformed (see `errors`), two are the same (code `content.prefix_duplicate`), one starts with a language of the tenant (code `content.prefix_is_locale`), the website asks for a language the tenant has not enabled (code `content.site_locale_not_enabled`), or another module puts its pages there (code `content.prefix_in_module`).", body = Problem),
    )
)]
async fn check_addresses(
    State(service): State<Arc<AddressViews>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CheckAddressesRequest>,
) -> Result<Data<WebsiteAddressesResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let view = service.check(&tenant, &principal, input.into()).await?;
    Ok(Data { data: view.into() })
}

/// Tool MCP: cùng service và permission với REST.
pub(crate) fn tools(service: &Arc<AddressViews>) -> Vec<Tool> {
    let (all, check) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "get_addresses",
            "Show how the websites build their addresses: prefixes of posts, categories and tags, languages, prefixes used \
             before (they redirect), and what is wrong with the settings.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = all.clone();
                async move {
                    let websites = service.all(&tenant, &principal).await?;
                    let websites = websites.into_iter().map(Into::into).collect();
                    Ok::<_, Error>(AddressesResponse { websites })
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "check_addresses",
            "Try address prefixes (of posts, categories, tags) and the languages of a website before setting them; changes nothing. Set them with the \
             tenant settings `content.post_prefix`, `content.category_prefix`, `content.tag_prefix` or `content.sites`.",
            move |tenant: TenantContext, principal: Principal, input: CheckAddressesRequest| {
                let service = check.clone();
                async move {
                    let view = service.check(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(WebsiteAddressesResponse::from(view))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
    ]
}
