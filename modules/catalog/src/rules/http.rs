//! Endpoint quản trị của quy tắc. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::dto::{CategoryRulesResponse, LawGroupResponse, LawPackResponse, ShopRuleResponse};
use super::pack::{self, Names, Require};
use super::service::{NewRule, RuleService};
use crate::config::Shops;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};

pub(crate) fn routes(service: Arc<RuleService>) -> Routes {
    routes![
        get_category_rules,
        set_category_groups,
        list_rules,
        create_rule,
        delete_rule,
        prepare_rule_attributes
    ]
    .with_state(service)
}

pub(crate) fn pack_routes(shops: Shops) -> Routes {
    routes![get_law_pack, get_law_group].with_state(shops)
}

/// Kind of a rule of the shop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RuleKindParam {
    /// Products must have a value of `attribute`.
    Attribute,
    /// Buyers must see `statement`.
    Statement,
    /// Products need a document of the kind `document_kind`.
    Document,
    /// Buyers must be at least `years` old.
    MinAge,
    /// Visitors state their name and age before they see or search the products online.
    AgeDeclaration,
    /// An order placed online may not be paid in cash.
    NoCash,
    /// One order may have at most `quantity` of the product.
    MaxPerOrder,
    /// The products may not be sold (`online_only`: not online).
    Ban,
}

/// A rule of the shop. It adds to the rules of law and never replaces one.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateRuleRequest {
    kind: RuleKindParam,
    /// Why, for whoever it stops: a law, a promise to a supplier, a policy. At most 500 characters.
    #[schema(example = "Hợp đồng với nhà cung cấp: tối đa 5 hộp mỗi đơn")]
    reason: String,
    /// The category whose products follow it, with the categories below. Omitted: every product of the unit.
    category_id: Option<Uuid>,
    /// Unit of the organization tree whose products follow it, with the units below. Omitted: the unit of the category, or your
    /// only unit.
    org_id: Option<Uuid>,
    /// For `attribute`: its code.
    #[schema(example = "bao-hanh")]
    attribute: Option<String>,
    /// For `statement`: the sentence per language, Vietnamese included.
    statement: Option<Names>,
    /// For `document`: a kind of the law pack, or a code of your own. Buyers never see it: only the law makes a document public.
    document_kind: Option<String>,
    /// For `min_age`.
    years: Option<i32>,
    /// For `max_per_order`.
    quantity: Option<i64>,
    /// For `ban`.
    #[serde(default)]
    online_only: bool,
    /// First day it applies (Vietnam time). Omitted: today.
    effective_from: Option<Date>,
    /// Last day it applies. Omitted: no end.
    effective_to: Option<Date>,
}

impl CreateRuleRequest {
    fn require(&self) -> Result<Require, Error> {
        let missing = |field: &'static str| {
            Error::validation(vec![FieldError::new(field, "required", "goes with this `kind`")])
        };
        Ok(match self.kind {
            RuleKindParam::Attribute => {
                let code = self.attribute.clone().ok_or_else(|| missing("attribute"))?;
                Require::Attribute { fields: vec![code] }
            }
            RuleKindParam::Statement => {
                let texts = self.statement.clone().ok_or_else(|| missing("statement"))?;
                Require::Statement { texts }
            }
            RuleKindParam::Document => {
                let kind = self.document_kind.clone().ok_or_else(|| missing("document_kind"))?;
                // Công khai giấy tờ chỉ khi LUẬT buộc: người đặt quy tắc có khi không được xem giấy tờ.
                Require::Document { kind, public: false }
            }
            RuleKindParam::MinAge => {
                Require::MinAge { years: self.years.ok_or_else(|| missing("years"))? }
            }
            RuleKindParam::AgeDeclaration => Require::AgeDeclaration,
            RuleKindParam::NoCash => Require::NoCash,
            RuleKindParam::MaxPerOrder => {
                Require::MaxPerOrder { quantity: self.quantity.ok_or_else(|| missing("quantity"))? }
            }
            RuleKindParam::Ban => Require::Ban { online_only: self.online_only, no_display: false },
        })
    }
}

/// Groups of the law pack for a category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCategoryGroupsRequest {
    /// Codes of groups (`GET /rules/law`), at most 10; replaces the list. `[]` takes the category out of all.
    #[schema(example = json!(["label-02"]))]
    groups: Vec<String>,
    /// The unit whose products (and those of the units below) follow them. Omitted: the unit of the category.
    org_id: Option<Uuid>,
}

/// Which attributes to create.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrepareAttributesRequest {
    /// Codes of groups of the law pack. The attributes every physical product needs are always included.
    #[serde(default)]
    #[schema(example = json!(["label-02"]))]
    groups: Vec<String>,
    /// Unit of the organization tree to create them in. Omitted: your only unit.
    org_id: Option<Uuid>,
}

/// The attributes just created.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PreparedAttributesResponse {
    /// Codes; those that already existed are not here.
    pub created: Vec<String>,
}

/// For whose products.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct CategoryRulesQuery {
    /// The unit whose products are asked about: its rules and those of the units above it. Omitted: the unit of the category.
    org_id: Option<Uuid>,
}

/// Which rules to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct RuleListQuery {
    /// Only rules set on exactly this category.
    category_id: Option<Uuid>,
    /// `true`: only `min_age` rules in force of 18 years or more that leave cash allowed. If those goods are alcohol, put their category in
    /// its group of the law pack, or add a `no_cash` rule; other goods for adults may be paid in cash.
    #[serde(default)]
    review: bool,
}

/// Get the rules of law products must meet.
///
/// Requires `catalog.read`. The pack comes with the server and cannot be changed or relaxed here: put each category in the group
/// its goods belong to, and add rules of your own. It is not legal advice.
#[endpoint(
    get,
    path = "/rules/law",
    permission = "catalog.read",
    responses((status = 200, description = "The pack.", body = Data<LawPackResponse>))
)]
async fn get_law_pack(
    State(shops): State<Shops>,
    tenant: TenantContext,
    principal: Principal,
) -> Result<Data<LawPackResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let enabled = shops.of(&tenant).await?.law;
    Ok(Data { data: LawPackResponse::of(enabled)? })
}

/// Get a group of goods of the law pack.
///
/// Requires `catalog.read`. With its rules, each with the law and article it comes from, and what the label must have.
#[endpoint(
    get,
    path = "/rules/law/groups/{code}",
    permission = "catalog.read",
    params(("code" = String, Path, description = "Code of the group, such as `label-02`.")),
    responses(
        (status = 200, description = "The group.", body = Data<LawGroupResponse>),
        (status = 404, description = "The pack has no such group; code `catalog.rule_group_not_found`.", body = Problem),
    )
)]
async fn get_law_group(
    principal: Principal,
    Path(code): Path<String>,
) -> Result<Data<LawGroupResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let group = pack::law()?.group(&code).ok_or_else(|| {
        Error::not_found("catalog.rule_group_not_found", "The law pack has no group `{code}`.")
            .with_param("code", &code)
    })?;
    Ok(Data { data: LawGroupResponse::of(group)? })
}

/// Get the rules of a category.
///
/// Requires `catalog.read`. Those of the categories above it apply too and are listed with it.
#[endpoint(
    get,
    path = "/categories/{id}/rules",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the category."), CategoryRulesQuery),
    responses(
        (status = 200, description = "Its groups and rules.", body = Data<CategoryRulesResponse>),
        (status = 404, description = "No category with this id; code `catalog.category_not_found`.", body = Problem),
    )
)]
async fn get_category_rules(
    State(service): State<Arc<RuleService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    Query(query): Query<CategoryRulesQuery>,
) -> Result<Data<CategoryRulesResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let found = service.of_category(&tenant, &principal, id, query.org_id).await?;
    Ok(Data { data: CategoryRulesResponse::of(found)? })
}

/// Put a category in groups of the law pack.
///
/// Requires `catalog.manage`, and a person: the group states what the goods are. Choose the group of their main use; it applies to
/// the categories below too, so set it on the lowest category where it is true of everything. Groups add up. Products already on
/// sale that now lack something are listed in `GET /sale-issues` within minutes, and taken off sale then or, when the server has a
/// grace period, at its end; prohibited goods are stopped at once.
#[endpoint(
    put,
    path = "/categories/{id}/rule-groups",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the category.")),
    request_body = SetCategoryGroupsRequest,
    responses(
        (status = 200, description = "The groups and rules of the category after the change.", body = Data<CategoryRulesResponse>),
        (status = 403, description = "Not a person; code `catalog.person_required`.", body = Problem),
        (status = 404, description = "No category with this id that the unit can use; code `catalog.category_not_found`.", body = Problem),
        (status = 409, description = "Products on sale would be left in no label group; code `catalog.category_on_sale`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn set_category_groups(
    State(service): State<Arc<RuleService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    ValidJson(input): ValidJson<SetCategoryGroupsRequest>,
) -> Result<Data<CategoryRulesResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let found = service.set_groups(&tenant, &principal, id, input.org_id, &input.groups).await?;
    Ok(Data { data: CategoryRulesResponse::of(found)? })
}

/// List the rules of the shop.
///
/// Requires `catalog.read`. Newest first unless `order=asc`. The rules of law are in `GET /rules/law`.
#[endpoint(
    get,
    path = "/rules",
    permission = "catalog.read",
    params(RuleListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of rules.", body = Page<ShopRuleResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_rules(
    State(service): State<Arc<RuleService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<RuleListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<ShopRuleResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let page =
        service.list(&tenant, &principal, filter.category_id, filter.review, &request).await?;
    let data = page.data.iter().map(ShopRuleResponse::of).collect::<Result<_, _>>()?;
    Ok(Page { data, pagination: page.pagination })
}

/// Add a rule of the shop.
///
/// Requires `catalog.manage`, and a person. A rule cannot be changed: delete it and add another. It never relaxes a rule of law: of
/// two ages the higher applies, of two quantities the lower. Products already on sale that now lack something are listed in `GET
/// /sale-issues` within minutes; those under a `ban` are stopped. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/rules",
    permission = "catalog.manage",
    request_body = CreateRuleRequest,
    responses(
        (status = 201, description = "Added.", body = Data<ShopRuleResponse>),
        (status = 403, description = "Not a person; code `catalog.person_required`.", body = Problem),
        (status = 409, description = "The tenant has 500 rules already; code `catalog.rules_full`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_rule(
    State(service): State<Arc<RuleService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateRuleRequest>,
) -> Result<Created<ShopRuleResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let new = NewRule {
        require: input.require()?,
        org_id: input.org_id,
        category_id: input.category_id,
        reason: input.reason,
        from: input.effective_from,
        to: input.effective_to,
    };
    let rule = service.create(&tenant, &principal, new).await?;
    Ok(Created::new(format!("/catalog/rules/{}", rule.id), ShopRuleResponse::of(&rule)?))
}

/// Delete a rule of the shop.
///
/// Requires `catalog.manage`, and a person. A rule of law cannot be deleted. Products it stopped stay off sale until someone puts
/// them on sale again.
#[endpoint(
    delete,
    path = "/rules/{id}",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the rule.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 403, description = "Not a person; code `catalog.person_required`.", body = Problem),
        (status = 404, description = "No rule with this id; code `catalog.rule_not_found`.", body = Problem),
    )
)]
async fn delete_rule(
    State(service): State<Arc<RuleService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    service.delete(&tenant, &principal, id).await?;
    Ok(NoContent)
}

/// Create the attributes the rules of law ask for.
///
/// Requires `catalog.manage`. Creates, as plain text shown on the product page, those the unit cannot use yet; run it again after
/// putting a category in another group. You may rename them; their codes are what the rules look for.
#[endpoint(
    post,
    path = "/rules/attributes",
    permission = "catalog.manage",
    request_body = PrepareAttributesRequest,
    responses(
        (status = 200, description = "What was created.", body = Data<PreparedAttributesResponse>),
        (status = 403, description = "You may not manage this unit; code `org_out_of_scope`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn prepare_rule_attributes(
    State(service): State<Arc<RuleService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<PrepareAttributesRequest>,
) -> Result<Data<PreparedAttributesResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let created =
        service.prepare_attributes(&tenant, &principal, input.org_id, &input.groups).await?;
    Ok(Data { data: PreparedAttributesResponse { created } })
}
