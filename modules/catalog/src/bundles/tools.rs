//! Tool MCP của combo: cùng service, permission, mã lỗi với REST. Đầu vào phẳng, như `crate::tools`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::ComponentInput;
use super::service::BundleFilter;
use crate::permissions::{CATALOG_READ, CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;
use crate::products_dto::ProductSummary;
use crate::products_edit::Edit;
use crate::tools::{edit_tool, invalid};

/// Which bundles to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListBundlesInput {
    /// Only bundles that contain a variant of this product.
    product_id: Option<Uuid>,
    /// `true`: only bundles on sale that nobody can buy now, because a component is not sold.
    unavailable: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// What a variant of a bundle contains.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetComponentsInput {
    /// Id of the bundle: a product of the kind `bundle`.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    /// The variant of the bundle.
    variant_id: Uuid,
    /// Ids of variants of other products, at most 20, in display order. An empty list removes them all.
    component_ids: Vec<Uuid>,
    /// How many of each, 1 to 1000, in the same order as `component_ids`. Omitted: one of each.
    quantities: Option<Vec<i32>>,
}

fn components(ids: Vec<Uuid>, given: Option<Vec<i32>>) -> Result<Vec<ComponentInput>, Error> {
    let quantities = given.unwrap_or_else(|| vec![1; ids.len()]);
    if quantities.len() != ids.len() {
        return Err(invalid(FieldError::new(
            "quantities",
            "length",
            "must have one number for each of `component_ids`",
        )));
    }
    let pairs = ids.into_iter().zip(quantities);
    Ok(pairs.map(|(variant_id, quantity)| ComponentInput { variant_id, quantity }).collect())
}

pub(crate) fn all(service: &Arc<ProductService>) -> Vec<Tool> {
    let list = service.clone();
    vec![
        Tool::new(
            "list_bundles",
            "List bundles (products made of other products): all of them, those that contain one product, or those on sale that \
             nobody can buy because a component is not sold. Follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListBundlesInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, None).page()?;
                    let filter = BundleFilter {
                        product_id: input.product_id,
                        unavailable: input.unavailable.unwrap_or(false),
                    };
                    let page =
                        service.list_bundles(&tenant, &principal, &filter, &request).await?;
                    Ok::<Page<ProductSummary>, Error>(page.map(ProductSummary::from))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        edit_tool(
            service,
            "set_bundle_components",
            "Set what a variant of a bundle contains, replacing the whole list. The price of the bundle is its own. Send the \
             `version` you read. Returns the product with its new `version`.",
            |input: SetComponentsInput| {
                let components = components(input.component_ids, input.quantities)?;
                Ok((input.id, input.version, Edit::Components(input.variant_id, components)))
            },
        )
        .idempotent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
    ]
}
