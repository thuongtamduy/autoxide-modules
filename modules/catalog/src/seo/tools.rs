//! Tool MCP của địa chỉ và SEO: cùng service, permission, mã lỗi với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::meta::Seo;
use super::prefixes::PrefixHistory;
use super::service::SeoService;
use crate::ai_label::via_tool;
use crate::categories_http::CategoryResponse;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ, CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products_dto::ProductResponse;
use crate::tools::expected;

/// The SEO of a page in one language to set, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetSeoInput {
    /// Id of the product (or category).
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed it since, the error is `precondition_failed`.
    version: String,
    /// A language it has, e.g. `vi`.
    locale: String,
    /// At most 300 characters. Omitted or empty: the name.
    #[serde(default)]
    meta_title: String,
    /// At most 1000 characters. Omitted or empty: the summary or description.
    #[serde(default)]
    meta_description: String,
    /// A path starting with a single `/` or an `http://` / `https://` address. Omitted or empty: the page's own address.
    #[serde(default)]
    canonical_url: String,
    /// `true` asks search engines not to index the page.
    #[serde(default)]
    noindex: bool,
}

impl SetSeoInput {
    fn seo(&self) -> Seo {
        Seo {
            meta_title: self.meta_title.clone(),
            meta_description: self.meta_description.clone(),
            canonical_url: self.canonical_url.clone(),
            noindex: self.noindex,
        }
    }
}

pub(crate) fn all(service: &Arc<SeoService>, history: &Arc<PrefixHistory>) -> Vec<Tool> {
    let (product, category, addresses) = (service.clone(), service.clone(), history.clone());
    vec![
        Tool::new(
            "set_product_seo",
            "Replace the WHOLE SEO of a product in one language (a field left out is cleared; `get_product` shows it). A \
             product on sale shows it at once. Send the `version` you read. Returns the product with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetSeoInput| {
                let service = product.clone();
                async move {
                    let principal = via_tool(principal);
                    let (seo, expected) = (input.seo(), expected(&input.version)?);
                    let (id, locale) = (input.id, input.locale.as_str());
                    let set = service.set_product_seo(&tenant, &principal, id, locale, seo, expected);
                    Ok::<_, Error>(ProductResponse::from(set.await?))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
        Tool::new(
            "set_category_seo",
            "Replace the WHOLE SEO of a product category in one language (a field left out is cleared; `get_category` shows \
             it). The website shows it at once. Send the `version` you read. Returns the category with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetSeoInput| {
                let service = category.clone();
                async move {
                    let principal = via_tool(principal);
                    let (seo, expected) = (input.seo(), expected(&input.version)?);
                    let (id, locale) = (input.id, input.locale.as_str());
                    let set = service.set_category_seo(&tenant, &principal, id, locale, seo, expected);
                    Ok::<_, Error>(CategoryResponse::from(set.await?))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        Tool::new(
            "get_addresses",
            "Show how the websites build the addresses of products, categories and brands, the prefixes used before (they \
             redirect), and what is wrong with the settings.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = addresses.clone();
                async move { service.list(&tenant, &principal).await }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
    ]
}
