//! Tool MCP của bản đã đăng: chỉ đọc, cùng service và permission với REST.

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

use super::http::{CatalogVersionResponse, ProductAtResponse};
use super::read::VersionService;
use crate::permissions::CATALOG_READ;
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

pub(super) fn all(service: &Arc<VersionService>) -> Vec<Tool> {
    let (list, at) = (service.clone(), service.clone());
    vec![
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
    ]
}
