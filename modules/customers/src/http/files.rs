//! File CSV của khách: xuất, nhập. Không có tool MCP: cả danh sách khách nằm trong lịch sử của agent là một bản sao không lệnh xoá nào chạm tới; agent đọc
//! từng trang bằng `list_customers`, thêm từng người bằng `create_customer`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    Download, NoStore, Params, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::files::{ExportFilter, ImportInput, ImportOutcome};
use crate::permissions::{CUSTOMERS_EXPORT, CUSTOMERS_WRITE};
use crate::service::CustomerService;

pub(crate) fn routes(service: Arc<CustomerService>) -> Routes {
    routes![export_customers, import_customers].with_state(service)
}

/// Which customers to export.
#[derive(Debug, Deserialize, Params)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportQuery {
    /// Only customers of exactly this organization unit.
    org_id: Option<Uuid>,
    /// `active` or `blocked`.
    status: Option<String>,
    /// Only customers of this group.
    group_id: Option<Uuid>,
    /// Added at this moment or later.
    from: Option<Timestamp>,
    /// Added before this moment.
    to: Option<Timestamp>,
}

/// Download customers as a CSV file.
///
/// Requires `customers.export` (personal data; logged); its scope decides which customers are in the file. Addresses and notes are not in
/// it. The server keeps no copy: once downloaded, the file is yours to protect and delete.
#[endpoint(
    get,
    path = "/export",
    permission = "customers.export",
    params(ExportQuery),
    responses(
        (status = 200, description = "The file, UTF-8: `id`, `name`, `email`, `phone`, `birth_date`, `gender`, `locale`, `status`, `group`, `labels`, `source`, `source_note`, `created_at`.", body = String, content_type = "text/csv"),
        (status = 409, description = "More than 20000 customers: export them in parts; code `customers.export_too_large`.", body = Problem),
        (status = 422, description = "A parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn export_customers(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<ExportQuery>,
) -> Result<NoStore<Download>, Error> {
    principal.may_attempt(&CUSTOMERS_EXPORT)?;
    let filter = ExportFilter {
        org_id: query.org_id,
        status: query.status,
        group_id: query.group_id,
        from: query.from,
        to: query.to,
    };
    let file = service.export(&tenant, &principal, &filter).await?;
    Ok(NoStore(Download::new(file, "text/csv; charset=utf-8", "customers.csv")))
}

/// Customers to add from a file.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportCustomersRequest {
    /// The text of the CSV file: a line of column names, then one customer per line, at most 5000. `name` is required, and `email` or
    /// `phone` on each line; also `birth_date`, `gender`, `locale`. Separated by `,` or `;`.
    #[schema(example = "name,phone\nAda Example,0912345678")]
    csv: String,
    /// Where this data comes from, 1 to 200 characters. Kept with each customer: you must be able to tell them when they ask.
    #[schema(example = "Loyalty cards filled in at the Da Nang shop in 2026")]
    source: String,
    /// The organization unit in charge; omit when you work in one unit only, otherwise `org_required`.
    org_id: Option<Uuid>,
    /// `true`: check the file and count, add nobody.
    #[serde(default)]
    dry_run: bool,
}

/// What an import did, or would do.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ImportCustomersResponse {
    /// Customers added.
    added: usize,
    /// Lines left out: a customer already has that email address or phone number. Their record is not changed. An email or phone that
    /// only an account owner typed does not count: that person is added, and the profile of the account is marked `possible_duplicate`.
    existing: usize,
}

impl From<ImportOutcome> for ImportCustomersResponse {
    fn from(outcome: ImportOutcome) -> Self {
        ImportCustomersResponse { added: outcome.added, existing: outcome.existing }
    }
}

/// Add customers from a CSV file.
///
/// Requires `customers.write` covering the unit. Only for people whose data you may keep (they bought from you, or agreed). When a line
/// is wrong nobody is added, and `errors` names each place as `lines.<line>.<column>`. Sending the same file again is safe: people
/// already there are left out. It is not a way to send them advertising: newsletters need their own consent.
#[endpoint(
    post,
    path = "/import",
    permission = "customers.write",
    request_body = ImportCustomersRequest,
    responses(
        (status = 200, description = "How many customers were added and left out.", body = Data<ImportCustomersResponse>),
        (status = 403, description = "Missing permission `customers.write` (`permission_denied`), `org_id` is outside your scope (`org_out_of_scope`), or the unit is not active (`org_frozen`).", body = Problem),
        (status = 409, description = "Others are changing the same people right now: send the file again; code `customers.import_conflict`.", body = Problem),
        (status = 422, description = "The file is wrong (see `errors`), or you work in several units and gave no `org_id` (`org_required`).", body = Problem),
    )
)]
async fn import_customers(
    State(service): State<Arc<CustomerService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<ImportCustomersRequest>,
) -> Result<Data<ImportCustomersResponse>, Error> {
    principal.may_attempt(&CUSTOMERS_WRITE)?;
    let input = ImportInput {
        csv: input.csv,
        source: input.source,
        org_id: input.org_id,
        dry_run: input.dry_run,
    };
    Ok(Data { data: service.import(&tenant, &principal, input).await?.into() })
}
