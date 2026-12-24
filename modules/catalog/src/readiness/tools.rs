//! Tool MCP: vì sao chưa bán được, hàng sắp bị ngừng bán. Cùng service với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::http::{IssueStateParam, SaleIssueResponse, SaleReadinessResponse};
use crate::permissions::CATALOG_READ;
use crate::products::ProductService;

/// The product to check.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckSaleInput {
    /// Id of the product.
    id: Uuid,
}

/// Which products to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSaleIssuesInput {
    /// `warned` (on sale until `stop_on`) or `stopped`. Omitted: both.
    #[schema(inline)]
    state: Option<IssueStateParam>,
    /// Only products of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

pub(super) fn all(products: &Arc<ProductService>) -> Vec<Tool> {
    let (check, issues) = (products.clone(), products.clone());
    vec![
        Tool::new(
            "check_product_sale",
            "Check whether a product can be on sale: everything it lacks at once, with the law or rule behind each and how to fix it, and \
             what it will lack soon. Fill in what you can; a person confirms documents, chooses the group of a category and states \
             exemptions.",
            move |tenant: TenantContext, principal: Principal, input: CheckSaleInput| {
                let service = check.clone();
                async move {
                    let report = service.sale_report(&tenant, &principal, input.id).await?;
                    SaleReadinessResponse::of(&report)
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "list_sale_issues",
            "List products on sale that will be taken off sale because they lack something, and products already taken off, newest first; \
             follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListSaleIssuesInput| {
                let service = issues.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, None).page()?;
                    let state = input.state.map(IssueStateParam::as_str);
                    let page = service.sale_issues(&tenant, &principal, state, input.org_id, &request);
                    let page = page.await?;
                    let data = page.data.into_iter().map(SaleIssueResponse::of);
                    let data = data.collect::<Result<Vec<_>, Error>>()?;
                    Ok::<_, Error>(Page { data, pagination: page.pagination })
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
    ]
}
