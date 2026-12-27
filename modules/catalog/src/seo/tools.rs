//! Tool MCP của địa chỉ và SEO: cùng service, permission, mã lỗi với REST.

use std::collections::BTreeMap;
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
use crate::categories_http::{BrandResponse, CategoryResponse};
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

/// The logo of a brand.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetBrandLogoInput {
    /// Id of the brand.
    id: Uuid,
    /// The `version` you read (`list_brands`), or `*`.
    version: String,
    /// Id of an image file (PNG, JPEG, GIF, WebP, AVIF) you may see. Omitted: the logo is removed. Buyers see only a public file.
    file_id: Option<Uuid>,
}

/// The picture of a category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCategoryImageInput {
    /// Id of the category.
    id: Uuid,
    /// The `version` you read (`get_category`), or `*`.
    version: String,
    /// Id of an image file (PNG, JPEG, GIF, WebP, AVIF) you may see. Omitted: the picture is removed. Buyers see only a public
    /// file.
    file_id: Option<Uuid>,
    /// What it shows, by language the category has (`{"en": "Pans"}`), at most 300 characters each. Replaces the texts
    /// of every language.
    #[serde(default)]
    alts: BTreeMap<String, String>,
}

/// What a picture of a product shows.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetImageAltsInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    /// Id of the file of the picture.
    file_id: Uuid,
    /// Plain text by language (`{"en": "Pan seen from above"}`), at most 300 characters each. Replaces the texts of every
    /// language; a language left out has none.
    alts: BTreeMap<String, String>,
}

/// Tool đặt ảnh và chữ mô tả ảnh.
pub(crate) fn images(service: &Arc<SeoService>) -> Vec<Tool> {
    let (logo, category, alts) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "set_brand_logo",
            "Set or remove the logo of a brand. The website shows it at once. Send the `version` you read. Returns the brand with \
             its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetBrandLogoInput| {
                let service = logo.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let set =
                        service.set_brand_logo(&tenant, &principal, id, input.file_id, expected);
                    Ok::<_, Error>(BrandResponse::from(set.await?))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        Tool::new(
            "set_category_image",
            "Set or remove the picture of a product category, with what it shows in every language. The website shows it at once. \
             Send the `version` you read. Returns the category with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetCategoryImageInput| {
                let service = category.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let image = (input.file_id, input.alts);
                    let set = service.set_category_image(&tenant, &principal, id, image, expected);
                    Ok::<_, Error>(CategoryResponse::from(set.await?))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        Tool::new(
            "set_product_image_alts",
            "Replace the texts that say what a picture of a product shows, in every language (`get_product` lists the pictures). \
             A product on sale shows them at once. Send the `version` you read. Returns the product with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetImageAltsInput| {
                let service = alts.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let (file, alts) = (input.file_id, input.alts);
                    let set =
                        service.set_product_alts(&tenant, &principal, id, file, alts, expected);
                    Ok::<_, Error>(ProductResponse::from(set.await?))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
    ]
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
