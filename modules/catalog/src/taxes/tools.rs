//! Tool MCP của nhãn thuế: cùng service, permission, mã lỗi với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use serde::Deserialize;
use uuid::Uuid;

use super::http::{TaxCategoriesChangedResponse, TaxCategoriesResponse};
use crate::permissions::{CATALOG_READ, CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;

/// Which day.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListTaxCategoriesInput {
    /// The rates of this day. Omitted: today in Vietnam.
    on: Option<Date>,
}

/// Products to give another tax category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeTaxCategoriesInput {
    /// 1 to 100 products: all of them change or none.
    product_ids: Vec<Uuid>,
    /// The tax category you think they have, empty for none: when one has another, nothing changes.
    from: Option<String>,
    /// Their new tax category (`list_tax_categories`).
    to: String,
}

pub(super) fn all(service: &Arc<ProductService>) -> Vec<Tool> {
    let (list, change) = (service.clone(), service.clone());
    vec![
        // mcp-principal: bảng thuế là dữ liệu chung của chương trình, không thuộc nút nào.
        Tool::new(
            "list_tax_categories",
            "List the tax categories a product can have, with their VAT rates by day.",
            move |tenant: TenantContext, _: Principal, input: ListTaxCategoriesInput| {
                let service = list.clone();
                async move { TaxCategoriesResponse::of(&service, &tenant, input.on).await }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "change_tax_categories",
            "Give many products another tax category. Never guess which goods the law excludes from a lower rate: ask the seller.",
            move |tenant: TenantContext, principal: Principal, input: ChangeTaxCategoriesInput| {
                let service = change.clone();
                async move {
                    let (ids, from) = (&input.product_ids, input.from.as_deref());
                    let changed =
                        service.change_tax_category(&tenant, &principal, ids, from, &input.to);
                    Ok::<_, Error>(TaxCategoriesChangedResponse::from(changed.await?))
                }
            },
        )
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
    ]
}
