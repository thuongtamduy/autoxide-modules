//! Tool MCP của bản đã đăng: cùng service và permission với REST. Chỉ một tool ghi: xoá tên người trên bản cũ, agent chờ duyệt.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::http::{
    CatalogVersionResponse, CategoryAtResponse, CategoryVersionResponse, ErasedHolderResponse,
    ProductAtResponse,
};
use super::read::VersionService;
use crate::permissions::{CATALOG_DOCUMENTS_READ, CATALOG_DOCUMENTS_WRITE, CATALOG_READ};
use crate::restrictions::entity::TargetKind;

/// Which product.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListProductVersionsInput {
    /// Id of the product.
    id: Uuid,
    /// Most rows to return.
    limit: Option<u32>,
    /// `pagination.next_cursor` of the page before.
    cursor: Option<String>,
}

/// Which product, and when.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProductAtInput {
    /// Id of the product.
    id: Uuid,
    /// The moment (RFC 3339).
    at: Timestamp,
    /// The unit whose website you mean: that of the product, or one below it. Omitted: its own.
    org_id: Option<Uuid>,
}

/// Which category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCategoryVersionsInput {
    /// Id of the category.
    id: Uuid,
    /// Most rows to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the page before.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// One version of a category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CategoryVersionInput {
    /// Id of the category.
    id: Uuid,
    /// Id of the version (`list_category_versions`).
    version_id: Uuid,
}

/// Which category, and when.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CategoryAtInput {
    /// Id of the category.
    id: Uuid,
    /// The moment (RFC 3339).
    at: Timestamp,
    /// The unit whose website you mean: that of the category, or one below it. Omitted: its own.
    org_id: Option<Uuid>,
}

/// The document whose holder is erased from old versions, and why.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EraseHolderInput {
    /// Id of the document.
    id: Uuid,
    /// Who asked for it and on what ground, without their personal data, 1 to 1000 characters.
    erase_reason: String,
}

fn categories(service: &Arc<VersionService>) -> Vec<Tool> {
    let (list, get, at) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_category_versions",
            "List when what buyers see of a product category changed, newest first; `get_category_version` shows one. Follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListCategoryVersionsInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let target = (TargetKind::Category, input.id);
                    let found = service.list(&tenant, &principal, target, &page).await?;
                    Ok::<Page<CatalogVersionResponse>, Error>(
                        found.map(CatalogVersionResponse::from),
                    )
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_category_version",
            "Get one version of a product category: what buyers saw of it then.",
            move |tenant: TenantContext, principal: Principal, input: CategoryVersionInput| {
                let service = get.clone();
                async move {
                    let target = (TargetKind::Category, input.id);
                    let found = service.get(&tenant, &principal, target, input.version_id).await?;
                    Ok::<_, Error>(CategoryVersionResponse::from(found))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_category_at",
            "See a product category as buyers saw it at one moment.",
            move |tenant: TenantContext, principal: Principal, input: CategoryAtInput| {
                let service = at.clone();
                async move {
                    let target = (TargetKind::Category, input.id);
                    let moment =
                        service.at(&tenant, &principal, target, input.at, input.org_id).await?;
                    Ok::<_, Error>(CategoryAtResponse::of(input.at, moment))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
    ]
}

pub(super) fn all(service: &Arc<VersionService>) -> Vec<Tool> {
    let (list, at, erase) = (service.clone(), service.clone(), service.clone());
    let mut tools = categories(service);
    tools.extend([
        Tool::new(
            "list_product_versions",
            "List when what buyers see of a product changed, newest first; `get_product_at` shows what they saw. Follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListProductVersionsInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None);
                    let target = (TargetKind::Product, input.id);
                    let found = service.list(&tenant, &principal, target, &page.page()?).await?;
                    Ok::<Page<CatalogVersionResponse>, Error>(
                        found.map(CatalogVersionResponse::from),
                    )
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_product_at",
            "See a product as buyers saw it at one moment: texts, label, warnings, pictures, variants and prices. Its documents \
             also need `catalog.documents.read`.",
            move |tenant: TenantContext, principal: Principal, input: ProductAtInput| {
                let service = at.clone();
                async move {
                    let target = (TargetKind::Product, input.id);
                    let moment =
                        service.at(&tenant, &principal, target, input.at, input.org_id).await?;
                    Ok::<_, Error>(ProductAtResponse::of(input.at, moment))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "erase_document_holder",
            "Erase whom a document was issued to from old versions of products, for a person who asks for it. It cannot be undone. \
             Withdraw the document first to erase the name it states now.",
            move |tenant: TenantContext, principal: Principal, input: EraseHolderInput| {
                let service = erase.clone();
                async move {
                    let reason = &input.erase_reason;
                    let erased = service.erase_holder(&tenant, &principal, input.id, reason).await?;
                    Ok::<_, Error>(ErasedHolderResponse { erased })
                }
            },
        )
        .destructive()
        .requires_approval_for_agent()
        .requires(CATALOG_DOCUMENTS_WRITE)
        .also_requires(CATALOG_DOCUMENTS_READ),
    ]);
    tools
}
