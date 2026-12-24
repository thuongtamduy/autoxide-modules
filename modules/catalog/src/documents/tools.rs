//! Tool MCP của giấy tờ. Agent xem, nhập bản nháp; xác nhận, thôi dùng là việc của người nên không có tool.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use serde::Deserialize;
use uuid::Uuid;

use super::http::DocumentResponse;
use super::service::{DocumentFilter, DocumentService, NewDocument};
use crate::ai_label::via_tool;
use crate::permissions::{CATALOG_DOCUMENTS_READ, CATALOG_DOCUMENTS_WRITE};

/// Which documents to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDocumentsInput {
    /// Only documents linked to this product.
    product_id: Option<Uuid>,
    /// Only this kind.
    kind: Option<String>,
    /// Only documents that expire on or before this day (`2026-12-31`), those already expired included.
    expires_by: Option<Date>,
    /// `false`: only those a person still has to confirm.
    confirmed: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// A document to draft.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftDocumentInput {
    /// Code of its kind, such as one `check_product_sale` names.
    kind: String,
    number: String,
    /// Who issued it.
    issuer: String,
    /// Whom it was issued to. Required for some kinds, such as a practice certificate.
    #[serde(default)]
    holder: String,
    /// `2026-01-31`.
    issued_on: Option<Date>,
    /// Last day it is valid, `2026-12-31`. Omitted: it states none.
    expires_on: Option<Date>,
    /// The products it covers.
    product_ids: Vec<Uuid>,
    /// A PDF, PNG, JPEG or WebP file of `files` you may see, that is not public.
    file_id: Option<Uuid>,
    /// Unit of the organization tree. Omitted: your only unit.
    org_id: Option<Uuid>,
}

pub(super) fn all(service: &Arc<DocumentService>) -> Vec<Tool> {
    let (list, draft) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_product_documents",
            "List documents of products and of the business (certificates, licences) with their dates, newest first; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListDocumentsInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, None).page()?;
                    let filter = DocumentFilter {
                        org_id: None,
                        product_id: input.product_id,
                        kind: input.kind,
                        expires_by: input.expires_by,
                        confirmed: input.confirmed,
                    };
                    let page = service.list(&tenant, &principal, &filter, &request).await?;
                    Ok::<Page<DocumentResponse>, Error>(page.map(DocumentResponse::from))
                }
            },
        )
        .requires(CATALOG_DOCUMENTS_READ)
        .read_only(),
        Tool::new(
            "draft_product_document",
            "Add a document of products as a draft. It does not count until a person confirms it against the original; tell them to.",
            move |tenant: TenantContext, principal: Principal, input: DraftDocumentInput| {
                let service = draft.clone();
                async move {
                    let new = NewDocument {
                        org_id: input.org_id,
                        kind: input.kind,
                        number: input.number,
                        issuer: input.issuer,
                        holder: input.holder,
                        issued_on: input.issued_on,
                        expires_on: input.expires_on,
                        product_ids: input.product_ids,
                        file_id: input.file_id,
                        ..NewDocument::default()
                    };
                    let full = service.create(&tenant, &via_tool(principal), new).await?;
                    Ok::<_, Error>(DocumentResponse::from(full))
                }
            },
        )
        .requires(CATALOG_DOCUMENTS_WRITE),
    ]
}
