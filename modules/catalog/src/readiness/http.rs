//! Endpoint "vì sao chưa bán được", hàng sắp / đã bị ngừng bán, và miễn ghi nhãn. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::{IssueProblem, STOPPED, SaleIssue, WARNED};
use super::evaluate::Problem as Lack;
use super::guide;
use super::report::Report;
use crate::options;
use crate::permissions::{CATALOG_PUBLISH, CATALOG_READ};
use crate::products::ProductService;
use crate::products_dto::ProductResponse;
use crate::products_edit::Edit;
use crate::rules::dto::SaleRuleResponse;
use crate::rules::pack::{Names, Require};

pub(super) fn routes(service: Arc<ProductService>) -> Routes {
    routes![get_sale_readiness, list_sale_issues, set_label_exemption].with_state(service)
}

/// One thing a product lacks to be on sale.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SaleRequirementResponse {
    /// Where it is missing: `attributes.<code>`, `documents.<kind>`, `category_ids`, `sale`, `variants`, `variants.price`…
    #[schema(example = "attributes.xuat-xu")]
    what: String,
    /// `required`, `expired`, `unconfirmed`, `prohibited`, `label_group`, `subgroup`, `not_on_sale` or `ai_review`.
    #[schema(example = "required")]
    code: String,
    /// For something each variant needs: how many active variants lack it.
    count: usize,
    /// What is wrong, per language.
    problem: Names,
    /// What to do about it, per language.
    fix: Names,
    /// It stands in the way from this day on (Vietnam time): today, or a day to come when a document expires or a rule starts.
    from: Date,
    /// The rules that ask for it, each with the law or the reason behind it; empty for what every product needs.
    rules: Vec<SaleRuleResponse>,
}

impl SaleRequirementResponse {
    fn of(lack: &Lack) -> Result<Self, Error> {
        let field = lack.as_field();
        let online = |require: &Require| matches!(require, Require::Ban { online_only: true, .. });
        // Mọi quy tắc cấm đều chỉ cấm bán trên mạng thì nói đúng như thế.
        let only_online = lack.duties.iter().all(|duty| online(&duty.require));
        let code = if only_online { "prohibited_online" } else { lack.code() };
        let guide = guide::of(&field.field, code)?;
        let rules = lack.duties.iter().map(SaleRuleResponse::of);
        Ok(SaleRequirementResponse {
            what: field.field,
            code: lack.code().to_owned(),
            count: lack.count,
            problem: guide.problem.clone(),
            fix: guide.fix.clone(),
            from: lack.from,
            rules: rules.collect::<Result<_, _>>()?,
        })
    }

    fn plain(what: &str, code: &str, count: usize, from: Date) -> Result<Self, Error> {
        let guide = guide::of(what, code)?;
        Ok(SaleRequirementResponse {
            what: what.to_owned(),
            code: code.to_owned(),
            count,
            problem: guide.problem.clone(),
            fix: guide.fix.clone(),
            from,
            rules: Vec::new(),
        })
    }
}

/// Something the label must have only if the goods have it. It does not stop the sale: check it yourself.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SaleAdviceResponse {
    #[schema(example = "Phụ lục I, nhóm 2, điểm đ")]
    article: String,
    /// The words of the law, in Vietnamese.
    text: String,
    /// Codes of the attributes that hold it; empty: write it in the description.
    attributes: Vec<String>,
}

/// Whether a product can be on sale, and everything in the way.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SaleReadinessResponse {
    product_id: Uuid,
    /// `draft`, `active` (on sale) or `inactive`.
    status: String,
    /// Nothing in `missing`: `put-on-sale` would accept it now.
    ready: bool,
    /// A person has to put it on sale: it has texts written by AI.
    needs_person: bool,
    /// Everything it lacks today, all at once.
    missing: Vec<SaleRequirementResponse>,
    /// What it will lack soon if nothing is done: a document about to expire, a rule about to start.
    upcoming: Vec<SaleRequirementResponse>,
    /// What only some goods need; look at the goods.
    advice: Vec<SaleAdviceResponse>,
    /// Rules it follows that do not stand in the way: sentences buyers must see, ages, quantities.
    applies: Vec<SaleRuleResponse>,
    /// Codes of the groups of the law pack its categories are in.
    groups: Vec<String>,
    /// Why its goods need no label, when a person stated a reason.
    label_exemption: Option<String>,
    /// What the daily check last found, for a product on sale it warned about or one it stopped.
    issue: Option<SaleIssueResponse>,
}

impl SaleReadinessResponse {
    pub(crate) fn of(report: &Report) -> Result<Self, Error> {
        let today = report.conditions.today;
        let mut missing = Vec::new();
        for basic in &report.basics {
            let (field, code) = (&basic.problem.field, &basic.problem.code);
            missing.push(SaleRequirementResponse::plain(field, code, basic.count(), today)?);
        }
        if report.needs_person {
            missing.push(SaleRequirementResponse::plain("translations", "ai_review", 1, today)?);
        }
        let mut upcoming = Vec::new();
        for lack in &report.problems {
            let list = if report.now(lack) { &mut missing } else { &mut upcoming };
            list.push(SaleRequirementResponse::of(lack)?);
        }
        let advice = report.advice().map(|one| SaleAdviceResponse {
            article: one.article.clone(),
            text: one.text.clone(),
            attributes: one.fields.clone(),
        });
        Ok(SaleReadinessResponse {
            product_id: report.full.product.id,
            status: report.full.product.status.clone(),
            ready: report.ready(),
            needs_person: report.needs_person,
            missing,
            upcoming,
            advice: advice.collect(),
            applies: report.standing().map(SaleRuleResponse::of).collect::<Result<_, _>>()?,
            groups: report.conditions.groups.iter().cloned().collect(),
            label_exemption: report.conditions.exemption.clone(),
            issue: report.issue.clone().map(SaleIssueResponse::of).transpose()?,
        })
    }
}

/// One thing the daily check found.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SaleIssueProblemResponse {
    /// `attributes.<code>`, `documents.<kind>`, `category_ids.…` or `sale.<rule>`.
    #[schema(example = "documents.cong-bo-my-pham")]
    what: String,
    /// `required`, `expired`, `unconfirmed`, `prohibited`, `label_group` or `subgroup`.
    #[schema(example = "expired")]
    code: String,
    /// Codes of the rules that ask for it.
    rules: Vec<String>,
    /// The day the check first saw it.
    since: Date,
    /// The day the product stops being sold while it lacks this.
    stop_on: Date,
}

impl From<IssueProblem> for SaleIssueProblemResponse {
    fn from(problem: IssueProblem) -> Self {
        SaleIssueProblemResponse {
            what: problem.key,
            code: problem.code,
            rules: problem.rules,
            since: problem.since,
            stop_on: problem.stop_on,
        }
    }
}

/// A product the daily check warned about or stopped.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct SaleIssueResponse {
    product_id: Uuid,
    /// Unit of the organization tree of the product.
    org_id: Uuid,
    /// `warned`: on sale until `stop_on`; `stopped`: taken off sale on `stop_on`.
    #[schema(example = "warned")]
    state: String,
    stop_on: Date,
    problems: Vec<SaleIssueProblemResponse>,
    updated_at: Timestamp,
}

impl SaleIssueResponse {
    pub(crate) fn of(issue: SaleIssue) -> Result<Self, Error> {
        let problems: Vec<IssueProblem> = options::from_json(&issue.problems)?;
        Ok(SaleIssueResponse {
            product_id: issue.product_id,
            org_id: issue.org_id,
            state: issue.state,
            stop_on: issue.stop_on,
            problems: problems
                .into_iter()
                .filter(|one| one.gone_on.is_none())
                .map(Into::into)
                .collect(),
            updated_at: issue.updated_at,
        })
    }
}

/// State of an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IssueStateParam {
    /// Still on sale, to be stopped on `stop_on`.
    Warned,
    /// Taken off sale by the daily check and not put on sale again.
    Stopped,
}

impl IssueStateParam {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            IssueStateParam::Warned => WARNED,
            IssueStateParam::Stopped => STOPPED,
        }
    }
}

/// Which issues to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SaleIssueQuery {
    /// `warned` or `stopped`; omitted: both.
    #[param(inline)]
    state: Option<IssueStateParam>,
    /// Only products of this unit of the organization tree, not of the units below it.
    org_id: Option<Uuid>,
}

/// Why the goods need no label.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LabelExemptionRequest {
    /// Code of a reason of the law pack (`exemptions` of `GET /rules/law`), such as `used-goods`; `null` takes the exemption away.
    #[schema(example = "used-goods")]
    reason: Option<String>,
}

/// Get why a product cannot be on sale.
///
/// Requires `catalog.read`. Everything it lacks in one answer, each with the law or the rule behind it and what to do, and what it
/// will lack soon.
#[endpoint(
    get,
    path = "/products/{id}/sale-readiness",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the product.")),
    responses(
        (status = 200, description = "What it lacks.", body = Data<SaleReadinessResponse>),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
    )
)]
async fn get_sale_readiness(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<SaleReadinessResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let report = service.sale_report(&tenant, &principal, id).await?;
    Ok(Data { data: SaleReadinessResponse::of(&report)? })
}

/// List products about to be stopped, or stopped, by the daily check.
///
/// Requires `catalog.read`. The check runs at the start of every day (Vietnam time) and within minutes after a rule, a group or a
/// document changes. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/sale-issues",
    permission = "catalog.read",
    params(SaleIssueQuery, PageQuery),
    responses(
        (status = 200, description = "One page of products with what they lack.", body = Page<SaleIssueResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_sale_issues(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<SaleIssueQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<SaleIssueResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let state = filter.state.map(IssueStateParam::as_str);
    let page = service.sale_issues(&tenant, &principal, state, filter.org_id, &request).await?;
    let data = page.data.into_iter().map(SaleIssueResponse::of).collect::<Result<_, _>>()?;
    Ok(Page { data, pagination: page.pagination })
}

/// State why the goods of a product need no label.
///
/// Requires `catalog.publish`, a person, and the `If-Match` header. The law frees some goods from labels, such as used goods; buyers
/// see the reason. A product on sale cannot lose an exemption it still needs.
#[endpoint(
    put,
    path = "/products/{id}/label-exemption",
    permission = "catalog.publish",
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = LabelExemptionRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 403, description = "Not a person; code `catalog.person_required`.", body = Problem),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 409, description = "The product is on sale and would no longer be fit for it; code `catalog.not_ready`, see `errors`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "The pack has no such reason; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_label_exemption(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<LabelExemptionRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    principal.may_attempt(&CATALOG_PUBLISH)?;
    let expected = if_match.required()?;
    let edit = Edit::LabelExemption(input.reason);
    let full = service.edit(&tenant, &principal, id, edit, expected).await?;
    Ok(Tagged { version: full.product.updated_at, data: full.into() })
}
