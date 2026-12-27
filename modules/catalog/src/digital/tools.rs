//! Tool MCP của hàng số: cùng service, permission, mã lỗi với REST. Không có tool nào trả nội dung file; thu hồi một phiên bản
//! thì agent chờ người duyệt, như ở REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::DigitalEdit;
use super::http::DigitalFileResponse;
use crate::permissions::{CATALOG_DIGITAL_READ, CATALOG_DIGITAL_WRITE};
use crate::products::ProductService;
use crate::products_dto::ProductResponse;
use crate::products_edit::Edit;
use crate::tools::{edit_tool, expected};

/// Which files to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListDigitalFilesInput {
    /// Id of the product, of the kind `digital`.
    id: Uuid,
    variant_id: Uuid,
    /// `true`: only those a new buyer gets.
    offered: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// A file to sell.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddDigitalFileInput {
    /// Id of the product, of the kind `digital`.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    variant_id: Uuid,
    /// A file of `files` you may see, not public.
    file_id: Uuid,
    /// It is a new version of this file (`item_id` in `list_digital_files`). Omitted: another file.
    item_id: Option<Uuid>,
}

/// The file to stop selling.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StopDigitalFileInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    variant_id: Uuid,
    /// Id of the version (`id` in `list_digital_files`).
    digital_file_id: Uuid,
}

/// Terms for downloading what is sold; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetDownloadTermsInput {
    /// Id of the product, of the kind `digital`.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    variant_id: Uuid,
    /// How many times a buyer may download each purchase, 1 to 1000; 0: no limit.
    max_downloads: Option<i32>,
    /// For how many days from the payment, 1 to 3650; 0: no limit.
    valid_days: Option<i32>,
    /// `bought_version` or `newer_versions`.
    updates: Option<String>,
}

pub(crate) fn all(service: &Arc<ProductService>) -> Vec<Tool> {
    let (list, add) = (service.clone(), service.clone());
    // Tool không có `null` để bỏ giới hạn.
    let limit = |given: Option<i32>| given.map(|limit| (limit != 0).then_some(limit));
    vec![
        Tool::new(
            "list_digital_files",
            "List the files a digital variant sells, with every version, newest first; follow `pagination.next_cursor` for \
             more. It gives no content.",
            move |tenant: TenantContext, principal: Principal, input: ListDigitalFilesInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, None).page()?;
                    let at = (input.id, input.variant_id);
                    let offered = input.offered.unwrap_or(false);
                    let page = service
                        .list_digital_files(&tenant, &principal, at, offered, &request)
                        .await?;
                    Ok::<Page<DigitalFileResponse>, Error>(page.map(DigitalFileResponse::from))
                }
            },
        )
        .requires(CATALOG_DIGITAL_READ)
        .read_only(),
        Tool::new(
            "add_digital_file",
            "Sell a file with a digital variant, or a new version of a file it has. The file stays private for good. Send the \
             `version` of the product you read. Returns the product with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: AddDigitalFileInput| {
                let service = add.clone();
                async move {
                    let expected = expected(&input.version)?;
                    let (id, variant, file) = (input.id, input.variant_id, input.file_id);
                    let item = input.item_id;
                    let added = service.add_digital_file(
                        &tenant, &principal, id, variant, file, item, expected,
                    );
                    Ok::<_, Error>(ProductResponse::from(added.await?))
                }
            },
        )
        .requires(CATALOG_DIGITAL_WRITE),
        edit_tool(
            service,
            "stop_digital_file",
            "Stop selling a file of a digital variant. Those who bought it still download it. Send the `version` of the \
             product you read. Returns the product with its new `version`.",
            |input: StopDigitalFileInput| {
                let edit = DigitalEdit::Stop(input.digital_file_id);
                Ok((input.id, input.version, Edit::Digital(input.variant_id, edit)))
            },
        )
        .idempotent()
        .requires(CATALOG_DIGITAL_WRITE),
        edit_tool(
            service,
            "recall_digital_file",
            "Recall a wrong or harmful file of a digital variant: nobody downloads it any more, not even those who bought it. It \
             cannot be undone. Send the `version` of the product you read. Returns the product with its new `version`.",
            |input: StopDigitalFileInput| {
                let edit = DigitalEdit::Recall(input.digital_file_id);
                Ok((input.id, input.version, Edit::Digital(input.variant_id, edit)))
            },
        )
        .destructive()
        .requires_approval_for_agent()
        .requires(CATALOG_DIGITAL_WRITE),
        edit_tool(
            service,
            "set_download_terms",
            "Set how many times and for how long buyers of a digital variant download it, and whether they get newer \
             versions. Purchases made before keep their terms. Send the `version` of the product you read. Returns the \
             product with its new `version`.",
            move |input: SetDownloadTermsInput| {
                let edit = DigitalEdit::Terms {
                    max_downloads: limit(input.max_downloads),
                    valid_days: limit(input.valid_days),
                    updates: input.updates,
                };
                Ok((input.id, input.version, Edit::Digital(input.variant_id, edit)))
            },
        )
        .idempotent()
        .requires(CATALOG_DIGITAL_WRITE),
    ]
}
