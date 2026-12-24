//! Tool MCP của quy tắc: chỉ đọc, và tạo thuộc tính luật hỏi tới. Xếp nhóm, đặt quy tắc là việc của người nên không có tool.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::dto::{CategoryRulesResponse, LawPackResponse};
use super::http::PreparedAttributesResponse;
use super::service::RuleService;
use crate::ai_label::via_tool;
use crate::config::Shops;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};

/// The category to look at.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CategoryRulesInput {
    /// Id of the category.
    category_id: Uuid,
    /// The unit whose products are asked about. Omitted: the unit of the category.
    org_id: Option<Uuid>,
}

/// Which attributes to create.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrepareAttributesInput {
    /// Codes of groups of the law pack, such as `label-02`. The attributes every physical product needs are always included.
    #[serde(default)]
    groups: Vec<String>,
    /// Unit of the organization tree to create them in. Omitted: your only unit.
    org_id: Option<Uuid>,
}

pub(super) fn all(service: &Arc<RuleService>, shops: &Shops) -> Vec<Tool> {
    let (category, prepare, shops) = (service.clone(), service.clone(), shops.clone());
    vec![
        // mcp-principal: gói luật là dữ liệu công khai đi kèm chương trình, không có gì của khách.
        Tool::new(
            "get_sale_law",
            "Get the rules of law products must meet: laws, groups of goods to put categories in, kinds of documents. A person puts a \
             category in a group; you can suggest one.",
            move |tenant: TenantContext, _: Principal, _: NoInput| {
                let shops = shops.clone();
                async move {
                    let enabled = shops.of(&tenant).await?.law;
                    LawPackResponse::of(enabled)
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_category_rules",
            "Get the groups of the law pack a category is in and the shop's own rules for it, those of the categories above included.",
            move |tenant: TenantContext, principal: Principal, input: CategoryRulesInput| {
                let service = category.clone();
                async move {
                    let (id, org) = (input.category_id, input.org_id);
                    let found = service.of_category(&tenant, &principal, id, org).await?;
                    CategoryRulesResponse::of(found)
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "prepare_rule_attributes",
            "Create the attributes the rules of law ask for and the shop does not have yet, so that `set_attributes` can fill them in.",
            move |tenant: TenantContext, principal: Principal, input: PrepareAttributesInput| {
                let service = prepare.clone();
                async move {
                    let (principal, org) = (via_tool(principal), input.org_id);
                    let created =
                        service.prepare_attributes(&tenant, &principal, org, &input.groups).await?;
                    Ok::<_, Error>(PreparedAttributesResponse { created })
                }
            },
        )
        .requires(CATALOG_MANAGE),
    ]
}
