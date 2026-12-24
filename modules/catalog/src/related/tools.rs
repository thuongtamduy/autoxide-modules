//! Tool MCP của gợi ý mua kèm: cùng service, permission, mã lỗi với REST.

use std::sync::Arc;

use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use serde::Deserialize;
use uuid::Uuid;

use super::RelatedChanges;
use crate::permissions::{CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;
use crate::products_edit::Edit;
use crate::tools::edit_tool;

/// New suggestions next to a product; a list you leave out stays as it is.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetRelatedInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    /// Ids of products bought together with it, at most 30, in display order. Replaces the whole list.
    goes_with: Option<Vec<Uuid>>,
    /// Ids of products that could replace it, at most 30, in display order. Replaces the whole list.
    similar: Option<Vec<Uuid>>,
}

pub(crate) fn all(service: &Arc<ProductService>) -> Vec<Tool> {
    vec![
        edit_tool(
            service,
            "set_related_products",
            "Set the products suggested next to a product: those bought together with it and those that could replace it. The \
             website shows only those on sale. Send the `version` you read. Returns the product with its new `version`.",
            |input: SetRelatedInput| {
                let changes =
                    RelatedChanges { goes_with: input.goes_with, similar: input.similar };
                Ok((input.id, input.version, Edit::Related(changes)))
            },
        )
        .idempotent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
    ]
}
