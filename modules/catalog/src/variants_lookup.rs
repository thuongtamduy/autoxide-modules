//! Tra nhiều SKU hay mã vạch một lần, cho người bán (REST) và agent (tool): dán một danh sách mã từ file đặt hàng, tem, máy quét.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::{CodeMatch, VariantInfo};
use crate::permissions::CATALOG_READ;
use crate::reader::Reader;
use crate::tools::invalid;

/// Số mã mỗi lần: câu trả lời còn vừa một lượt đọc của agent.
const CODES_MAX: usize = 100;

/// The codes to look up.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LookupVariantsRequest {
    /// SKUs (upper or lower case is the same) or barcodes, 1 to 100.
    #[schema(example = json!(["CG-26", "4006381333931"]))]
    codes: Vec<String>,
    /// Language of the names. Omitted: the default language of the catalog.
    #[validate(length(max = 35))]
    locale: Option<String>,
}

/// A variant with the code asked for.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FoundVariantResponse {
    variant_id: Uuid,
    product_id: Uuid,
    org_id: Uuid,
    /// `physical`, `digital`, `service` or `bundle`.
    kind: String,
    sku: String,
    barcode: Option<String>,
    /// Name of the product.
    #[schema(example = "Steel flask")]
    name: String,
    /// The options, such as `Red / M`; empty when the product has none.
    label: String,
    /// Unit of sale; empty when not set.
    unit: String,
    /// The product is on sale and the variant active. It says nothing about the price or the stock.
    sellable: bool,
}

impl From<VariantInfo> for FoundVariantResponse {
    fn from(info: VariantInfo) -> Self {
        FoundVariantResponse {
            variant_id: info.id,
            product_id: info.product_id,
            org_id: info.org_id,
            kind: info.kind,
            sku: info.sku,
            barcode: info.barcode,
            name: info.name,
            label: info.label,
            unit: info.unit,
            sellable: info.sellable,
        }
    }
}

/// What has one code.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CodeLookupResponse {
    /// The code you sent, without the spaces around it.
    code: String,
    /// Empty: nothing you may read has it. Two: the SKU of one is the barcode of the other, so ask which.
    variants: Vec<FoundVariantResponse>,
}

impl From<CodeMatch> for CodeLookupResponse {
    fn from(found: CodeMatch) -> Self {
        CodeLookupResponse {
            code: found.code,
            variants: found.variants.into_iter().map(FoundVariantResponse::from).collect(),
        }
    }
}

async fn look_up(
    reader: &Reader,
    tenant: &TenantContext,
    principal: &Principal,
    input: LookupVariantsRequest,
) -> Result<Vec<CodeLookupResponse>, Error> {
    if !(1..=CODES_MAX).contains(&input.codes.len()) {
        return Err(invalid(
            FieldError::new("codes", "length", "must have 1 to {max} codes")
                .with_param("max", CODES_MAX),
        ));
    }
    let codes: Vec<&str> = input.codes.iter().map(String::as_str).collect();
    let found = reader.lookup(tenant, principal, &codes, input.locale.as_deref()).await?;
    Ok(found.into_iter().map(CodeLookupResponse::from).collect())
}

/// Look up variants by SKU or barcode.
///
/// Requires `catalog.read`. Many codes at once, such as the lines of an order. One entry per different code, in the order you sent them;
/// drafts and inactive variants are found too, those in the trash are not.
#[endpoint(
    post,
    path = "/variants/lookup",
    permission = "catalog.read",
    request_body = LookupVariantsRequest,
    responses(
        (status = 200, description = "One entry per code.", body = Data<Vec<CodeLookupResponse>>),
        (status = 422, description = "No code, too many, or an invalid language; see `errors`.", body = Problem),
    )
)]
async fn lookup_variants(
    State(reader): State<Arc<Reader>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<LookupVariantsRequest>,
) -> Result<Data<Vec<CodeLookupResponse>>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(Data { data: look_up(&reader, &tenant, &principal, input).await? })
}

pub(crate) fn routes(reader: Arc<Reader>) -> Routes {
    routes![lookup_variants].with_state(reader)
}

pub(crate) fn tool(reader: &Arc<Reader>) -> Tool {
    let reader = reader.clone();
    Tool::new(
        "lookup_variants",
        "Look up many variants at once by SKU or barcode: one entry per code, in the order you sent them, with the ids of the \
         variant and its product. An empty entry: nothing you may read has that code.",
        move |tenant: TenantContext, principal: Principal, input: LookupVariantsRequest| {
            let reader = reader.clone();
            async move { look_up(&reader, &tenant, &principal, input).await }
        },
    )
    .requires(CATALOG_READ)
    .read_only()
}
