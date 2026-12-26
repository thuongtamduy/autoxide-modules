//! Lượt dùng, và một chương trình đã đem lại gì.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Params, Path, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Use, use_status};
use crate::permissions::PROMOTIONS_READ;
use crate::reading::{Report, UseFilter};
use crate::service::PromotionService;
use crate::text;

pub(super) fn routes(service: Arc<PromotionService>) -> Routes {
    routes![list_uses, get_program_report].with_state(service)
}

/// Which uses to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UseListQuery {
    /// Only uses of this promotion.
    pub(crate) program_id: Option<Uuid>,
    /// Only uses of this code.
    pub(crate) code_id: Option<Uuid>,
    /// Only sales of exactly this unit.
    pub(crate) org_id: Option<Uuid>,
    /// `held`, `used` or `released`.
    pub(crate) status: Option<String>,
    /// At this moment or later.
    pub(crate) from: Option<Timestamp>,
    /// Before this moment.
    pub(crate) to: Option<Timestamp>,
}

impl UseListQuery {
    pub(crate) fn filter(self) -> Result<UseFilter, Error> {
        Ok(UseFilter {
            program_id: self.program_id,
            code_id: self.code_id,
            org_id: self.org_id,
            status: text::filter("status", self.status, use_status::ALL)?,
            from: self.from,
            to: self.to,
        })
    }
}

/// One order that has one promotion.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct UseResponse {
    id: Uuid,
    program_id: Uuid,
    /// The code that was typed.
    code_id: Option<Uuid>,
    order_id: Uuid,
    /// The unit that sold.
    org_id: Uuid,
    customer_id: Option<Uuid>,
    #[schema(example = "VND")]
    currency: String,
    /// What it was worked out on.
    base_minor: i64,
    /// What it took off, tax included.
    discount_minor: i64,
    /// `true`: off the delivery fee, not the goods.
    on_shipping: bool,
    /// `held` (the order is not delivered yet), `used`, or `released` (it was cancelled: does not count).
    status: String,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl From<Use> for UseResponse {
    fn from(row: Use) -> Self {
        UseResponse {
            id: row.id,
            program_id: row.program_id,
            code_id: row.code_id,
            order_id: row.order_id,
            org_id: row.unit_id,
            customer_id: row.customer_id,
            currency: row.currency,
            base_minor: row.base_minor,
            discount_minor: row.amount_minor,
            on_shipping: row.on_shipping,
            status: row.status,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// What a promotion did. Amounts are those of the moment the orders were placed: a return afterwards does not change them.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProgramReportResponse {
    program_id: Uuid,
    #[schema(example = "VND")]
    currency: String,
    /// Orders that have it and are not delivered yet.
    held: i64,
    /// Orders that have it and were delivered.
    used: i64,
    /// Orders that had it and were cancelled.
    released: i64,
    /// What it took off the orders that count (`held` and `used`).
    discount_minor: i64,
    /// What the buyers pay for those orders in all.
    orders_total_minor: i64,
    /// Codes it has.
    codes: i64,
    /// Codes some order uses.
    codes_used: i64,
    /// Uses left; `null`: no limit.
    uses_left: Option<i64>,
    /// Money left; `null`: no limit.
    budget_left_minor: Option<i64>,
}

impl From<Report> for ProgramReportResponse {
    fn from(report: Report) -> Self {
        let program = report.program;
        let left = |most: Option<i64>, used: i64| most.map(|most| (most - used).max(0));
        ProgramReportResponse {
            held: report.held,
            used: report.used,
            released: report.released,
            orders_total_minor: report.orders_total,
            codes: report.codes,
            codes_used: report.codes_used,
            uses_left: left(program.max_uses, program.used_count),
            budget_left_minor: left(program.budget_minor, program.used_minor),
            discount_minor: program.used_minor,
            program_id: program.id,
            currency: program.currency,
        }
    }
}

/// List which orders used which promotion.
///
/// Requires `promotions.read`; its scope decides whose promotions count. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/uses",
    permission = "promotions.read",
    params(UseListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of uses.", body = Page<UseResponse>),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_uses(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<UseListQuery>,
    Query(page): Query<PageQuery>,
) -> Result<Page<UseResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let page = PageRequest::try_from(page)?;
    let found = service.list_uses(&tenant, &principal, &query.filter()?, &page).await?;
    Ok(found.map(Into::into))
}

/// Get what a promotion did.
///
/// Requires `promotions.read` at its unit.
#[endpoint(
    get,
    path = "/programs/{id}/report",
    permission = "promotions.read",
    params(("id" = Uuid, Path, description = "Id of the promotion.")),
    responses(
        (status = 200, description = "Orders, money and codes.", body = Data<ProgramReportResponse>),
        (status = 404, description = "Nothing with this id; code `promotions.program_not_found`.", body = Problem),
    )
)]
async fn get_program_report(
    State(service): State<Arc<PromotionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<ProgramReportResponse>, Error> {
    principal.may_attempt(&PROMOTIONS_READ)?;
    let report = service.report(&tenant, &principal, id).await?;
    Ok(Data { data: report.into() })
}
