//! Tool MCP của từ đồng nghĩa: cùng service, permission, mã lỗi với REST.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use super::http::SynonymsResponse;
use super::synonyms::SynonymService;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::tools::expected;

/// Which page of the sets to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListSynonymsInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// A new set of synonyms.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSynonymsInput {
    /// 2 to 20 words or phrases that mean the same, each at most 60 characters.
    terms: Vec<String>,
}

/// The new content of a set of synonyms.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSynonymsInput {
    /// Id of the set.
    id: Uuid,
    /// The `version` you read (`list_synonyms`), or `*`.
    version: String,
    /// All of its words and phrases, 2 to 20: they replace those it has.
    terms: Vec<String>,
}

/// The set of synonyms to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteSynonymsInput {
    /// Id of the set.
    id: Uuid,
    /// The `version` you read (`list_synonyms`), or `*`.
    version: String,
}

pub(super) fn all(service: &Arc<SynonymService>) -> Vec<Tool> {
    let (list, create, update, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_synonyms",
            "List the sets of search synonyms of the whole tenant, newest first: a product that has one word of a set is found by \
             all of them.",
            move |tenant: TenantContext, principal: Principal, input: ListSynonymsInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, None).page()?;
                    SynonymsResponse::page(service.list(&tenant, &principal, &request).await?)
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "create_synonyms",
            "Add a set of search synonyms, such as `sofa` and `couch`. The website uses it within a minute or so.",
            move |tenant: TenantContext, principal: Principal, input: CreateSynonymsInput| {
                let service = create.clone();
                async move {
                    let row = service.create(&tenant, &principal, &input.terms).await?;
                    SynonymsResponse::of(row)
                }
            },
        )
        .requires(CATALOG_MANAGE),
        Tool::new(
            "update_synonyms",
            "Replace the words of a set of search synonyms.",
            move |tenant: TenantContext, principal: Principal, input: UpdateSynonymsInput| {
                let service = update.clone();
                async move {
                    let (id, version) = (input.id, expected(&input.version)?);
                    let row = service.update(&tenant, &principal, id, &input.terms, version).await?;
                    SynonymsResponse::of(row)
                }
            },
        )
        .requires(CATALOG_MANAGE),
        Tool::new(
            "delete_synonyms",
            "Delete a set of search synonyms.",
            move |tenant: TenantContext, principal: Principal, input: DeleteSynonymsInput| {
                let service = delete.clone();
                async move {
                    let version = expected(&input.version)?;
                    service.delete(&tenant, &principal, input.id, version).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .destructive()
        .requires(CATALOG_MANAGE),
    ]
}
