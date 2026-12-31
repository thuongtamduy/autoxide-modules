//! Tool MCP của việc ẩn vì lý do pháp lý: cùng service, cùng permission với REST. Tên và mô tả bằng tiếng Anh, là hợp đồng với client.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::http::{
    CatalogRestrictionDetailResponse, CatalogRestrictionResponse, CatalogRestrictionSource,
    RestrictCatalogRequest, RestrictedCatalogResponse,
};
use super::service::{RestrictionFilter, RestrictionService, Target};
use crate::permissions::{CATALOG_READ, CATALOG_RESTRICTIONS_LIFT, CATALOG_RESTRICTIONS_MANAGE};
use crate::tools::{IdInput, expected};

/// What to hide, at the version you read, and why.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestrictCatalogInput {
    /// Id of the product or category.
    id: Uuid,
    /// The `version` of the product or category you read, or `*`.
    version: String,
    /// Unit where it is hidden: on the websites of this unit and of the units below. Omitted: the unit of the product or category
    /// itself, which hides it on EVERY website.
    org_id: Option<Uuid>,
    /// `authority` (a competent authority asked for it), `complaint` (someone it harms, or a rights holder) or `self_found`.
    source: String,
    /// Only for `authority`: an emergency request (threat to national security), due in 6 hours instead of 24.
    #[serde(default)]
    urgent: bool,
    /// `illegal`, `false_information`, `defamation`, `privacy`, `intellectual_property` or `other`.
    reason: String,
    /// The law (document, article) or decision it is hidden under, 1 to 500 characters.
    basis: String,
    /// Name of the authority that asked for it, at most 200 characters; required for `authority`.
    authority: Option<String>,
    /// How the request came: `document`, `phone` or `electronic`.
    channel: Option<String>,
    /// Number of the document of the authorities, or your code of the complaint, without personal data.
    reference: Option<String>,
    /// Note for the record, at most 1000 characters, without personal data.
    note: Option<String>,
    /// When the request was received (within the last 30 days); the deadline counts from here. Omitted: now.
    received_at: Option<Timestamp>,
}

impl RestrictCatalogInput {
    /// Cùng thân lệnh với REST. Đầu vào của tool phải phẳng (client MCP không đọc được `$ref`), nên khai lại từng trường.
    fn request(self) -> Result<RestrictCatalogRequest, Error> {
        let source = match self.source.as_str() {
            "authority" => CatalogRestrictionSource::Authority,
            "complaint" => CatalogRestrictionSource::Complaint,
            "self_found" => CatalogRestrictionSource::SelfFound,
            _ => {
                return Err(Error::validation(vec![FieldError::new(
                    "source",
                    "choice",
                    "must be `authority`, `complaint` or `self_found`",
                )]));
            }
        };
        Ok(RestrictCatalogRequest {
            org_id: self.org_id,
            source,
            urgent: self.urgent,
            reason: self.reason,
            basis: self.basis,
            authority: self.authority,
            channel: self.channel,
            reference: self.reference,
            note: self.note,
            received_at: self.received_at,
        })
    }
}

/// A restriction to lift, at the version of the product or category you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LiftCatalogRestrictionInput {
    /// Id of the restriction.
    id: Uuid,
    /// The `version` of the PRODUCT or CATEGORY you read. Always send it, never `*`: a person approves showing it as you saw it.
    version: Option<String>,
    /// Why it may be shown again, 1 to 1000 characters.
    lift_reason: String,
    /// The document or decision that lets it be shown again; required when the authorities asked for the restriction.
    lift_basis: Option<String>,
}

/// Which restrictions.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCatalogRestrictionsInput {
    /// Only those of this product.
    product_id: Option<Uuid>,
    /// Only those of this category.
    category_id: Option<Uuid>,
    /// `true`: only those still in force; `false`: only those lifted.
    active: Option<bool>,
    /// Most rows to return.
    limit: Option<u32>,
    /// `pagination.next_cursor` of the page before.
    cursor: Option<String>,
}

/// The restriction whose evidence is erased, and why.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EraseCatalogEvidenceInput {
    /// Id of the restriction.
    id: Uuid,
    /// Who asked for it and on what ground, without their personal data, 1 to 1000 characters.
    erase_reason: String,
}

fn restrict(
    service: &Arc<RestrictionService>,
    name: &'static str,
    description: &'static str,
    target: fn(Uuid) -> Target,
) -> Tool {
    let service = service.clone();
    Tool::new(
        name,
        description,
        move |tenant: TenantContext, principal: Principal, input: RestrictCatalogInput| {
            let service = service.clone();
            async move {
                let expected = expected(&input.version)?;
                let target = target(input.id);
                let (org, request) = input.request()?.split()?;
                let done =
                    service.restrict(&tenant, &principal, target, org, request, expected).await?;
                Ok::<_, Error>(RestrictedCatalogResponse::from(done))
            }
        },
    )
    .allowed_while_read_only()
    .requires(CATALOG_RESTRICTIONS_MANAGE)
    .also_requires(CATALOG_READ)
}

pub(super) fn all(service: &Arc<RestrictionService>) -> Vec<Tool> {
    let (lift, list, get, erase) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        restrict(
            service,
            "restrict_product",
            "Hide a product from buyers for legal reasons (request of the authorities, complaint, own finding): its address \
             answers 451, nobody can buy it, and it cannot be put on sale or deleted until the restriction is lifted. Give the \
             legal `basis`.",
            Target::Product,
        ),
        restrict(
            service,
            "restrict_category",
            "Hide a category from buyers for legal reasons: its address answers 451 and the categories below it have no page. \
             The products in it stay on sale: hide each one that breaks the law too. Give the legal `basis`.",
            Target::Category,
        ),
        // Đưa thứ từng bị yêu cầu gỡ trở lại website là việc người chịu trách nhiệm quyết: mọi lệnh qua MCP chờ duyệt.
        Tool::new(
            "lift_catalog_restriction",
            "Lift a legal restriction of a product or category: with no other one left, buyers see it again as it is now. Send \
             the `version` of the product or category.",
            move |tenant: TenantContext, principal: Principal, input: LiftCatalogRestrictionInput| {
                let service = lift.clone();
                async move {
                    let expected = expected(input.version.as_deref().unwrap_or_default())?;
                    if expected.is_none() {
                        // Như REST: người duyệt đồng ý cho hiện lại đúng bản họ đã xem, không phải bản sửa sau đó. Core đã đòi trước khi xin.
                        return Err(Error::validation(vec![FieldError::new(
                            "version",
                            "required",
                            "must be the version of the product or category to show again",
                        )]));
                    }
                    let (reason, basis) = (&input.lift_reason, input.lift_basis);
                    let done = service
                        .lift(&tenant, &principal, input.id, reason, basis, expected)
                        .await?;
                    Ok::<_, Error>(RestrictedCatalogResponse::from(done))
                }
            },
        )
        .requires_approval_over_mcp()
        .allowed_while_read_only()
        .requires(CATALOG_RESTRICTIONS_LIFT)
        .also_requires(CATALOG_READ),
        Tool::new(
            "list_catalog_restrictions",
            "List the legal restrictions of products and categories, newest first (`active=true`: still in force); follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListCatalogRestrictionsInput| {
                let service = list.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, None);
                    let filter = RestrictionFilter {
                        product_id: input.product_id,
                        category_id: input.category_id,
                        active: input.active,
                    };
                    let found = service.list(&tenant, &principal, filter, &page.page()?).await?;
                    Ok::<Page<CatalogRestrictionResponse>, Error>(
                        found.map(CatalogRestrictionResponse::from),
                    )
                }
            },
        )
        .requires(CATALOG_RESTRICTIONS_MANAGE)
        .or_requires(CATALOG_RESTRICTIONS_LIFT)
        .also_requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_catalog_restriction",
            "Get one legal restriction of a product or category, with the copy of what was hidden, kept as evidence.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let found = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(CatalogRestrictionDetailResponse::of(found))
                }
            },
        )
        .requires(CATALOG_RESTRICTIONS_MANAGE)
        .or_requires(CATALOG_RESTRICTIONS_LIFT)
        .also_requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "erase_catalog_restriction_evidence",
            "Erase the evidence kept with a lifted legal restriction of a product or category, for good, for someone who has the \
             right to have it destroyed. The rest of the record stays, and so do the names of licence holders, which other records \
             may still cite: erase one with erase_document_holder.",
            move |tenant: TenantContext, principal: Principal, input: EraseCatalogEvidenceInput| {
                let service = erase.clone();
                async move {
                    let (id, reason) = (input.id, &input.erase_reason);
                    let erased = service.erase_content(&tenant, &principal, id, reason).await?;
                    Ok::<_, Error>(CatalogRestrictionResponse::from(erased))
                }
            },
        )
        .destructive()
        .requires_approval_over_mcp()
        .requires(CATALOG_RESTRICTIONS_LIFT)
        .also_requires(CATALOG_READ),
    ]
}
