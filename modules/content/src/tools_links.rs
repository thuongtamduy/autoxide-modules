//! Tool MCP cho chuyên mục / thẻ và tác giả CỦA BÀI (`get_entry_terms`, `get_entry_authors`, `set_entry_terms`,
//! `set_entry_authors`). Cùng service, permission và mã lỗi với REST (`terms_http.rs`, `authors_http.rs`): đặt danh sách
//! cần `content.write`; bài đang đăng cần thêm `content.publish` — service kiểm sau khi khoá dòng mục, nên tool chỉ cần
//! truyền `principal` vào. Tool của hồ sơ tác giả ở `tools_authors.rs`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::authors::AuthorService;
use crate::authors_http::AuthorResponse;
use crate::http::version;
use crate::permissions::{CONTENT_READ, CONTENT_WRITE};
use crate::terms::TermService;
use crate::terms_http::TermResponse;
use crate::tools::{EntryId, expected_version};

/// The new categories and tags of an entry.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetEntryTermsInput {
    /// Id of the entry.
    id: Uuid,
    /// The `version` of the entry you read (`get_entry`), or `*`. If someone changed the entry since, the error is
    /// `precondition_failed`.
    version: String,
    /// Ids of the categories and tags, at most 100, no repeats. The first category is the main one. An empty list
    /// removes them all.
    term_ids: Vec<Uuid>,
}

/// The new authors of an entry.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetEntryAuthorsInput {
    /// Id of the entry.
    id: Uuid,
    /// The `version` of the entry you read (`get_entry`), or `*`. If someone changed the entry since, the error is
    /// `precondition_failed`.
    version: String,
    /// Author ids in display order; at most 20, no repeats. An empty list removes every author.
    author_ids: Vec<Uuid>,
}

/// The categories and tags of an entry after the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryTermsResult {
    entry_id: Uuid,
    /// In the order they were set; the first category is the main one.
    terms: Vec<TermResponse>,
    /// The new version of the entry: send it with the next change.
    #[schema(example = "1796112000000000")]
    version: String,
}

/// The authors of an entry after the change.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryAuthorsResult {
    entry_id: Uuid,
    /// In display order.
    authors: Vec<AuthorResponse>,
    /// The new version of the entry: send it with the next change.
    #[schema(example = "1796112000000000")]
    version: String,
}

/// The current categories and tags of an entry.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryTermsList {
    entry_id: Uuid,
    /// In order; the first category is the main one.
    terms: Vec<TermResponse>,
}

/// The current authors of an entry.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryAuthorsList {
    entry_id: Uuid,
    /// In display order.
    authors: Vec<AuthorResponse>,
}

pub(crate) fn all(terms: &Arc<TermService>, authors: &Arc<AuthorService>) -> Vec<Tool> {
    // Mỗi tool giữ một `Arc` riêng tới service (sao `Arc` chỉ tăng bộ đếm).
    let (get_links, set_authors) = (authors.clone(), authors.clone());
    let (get_terms, set_terms) = (terms.clone(), terms.clone());
    vec![
        Tool::new(
            "get_entry_terms",
            "Get the categories and tags of a post or page, in order. Read them before `set_entry_terms`, which \
             replaces the whole list.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = get_terms.clone();
                async move {
                    let terms = service.entry_terms(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(EntryTermsList {
                        entry_id: input.id,
                        terms: terms.into_iter().map(TermResponse::from).collect(),
                    })
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_entry_authors",
            "Get the authors of a post or page, in display order. Read them before `set_entry_authors`, which \
             replaces the whole list.",
            move |tenant: TenantContext, principal: Principal, input: EntryId| {
                let service = get_links.clone();
                async move {
                    let authors = service.entry_authors(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(EntryAuthorsList {
                        entry_id: input.id,
                        authors: authors.into_iter().map(AuthorResponse::from).collect(),
                    })
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "set_entry_terms",
            "Replace the WHOLE list of categories and tags of a post or page: terms left out are removed, so read \
             the current list first (`get_entry_terms`) to add or remove one. They show at once on a published entry, so a \
             published one also needs the `content.publish` permission. Send the entry's `version` you read \
             (`precondition_failed` if it changed); returns the terms and the entry's new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetEntryTermsInput| {
                let service = set_terms.clone();
                // Qua MCP là một AI agent: event ghi đúng loại bên gọi (`ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let (terms, at) = service
                        .set_entry_terms(&tenant, &principal, input.id, input.term_ids, expected)
                        .await?;
                    Ok::<_, Error>(EntryTermsResult {
                        entry_id: input.id,
                        terms: terms.into_iter().map(TermResponse::from).collect(),
                        version: version(at),
                    })
                }
            },
        )
        .idempotent()
        .requires(CONTENT_WRITE),
        Tool::new(
            "set_entry_authors",
            "Replace the WHOLE list of authors of a post or page (read it first with `get_entry_authors` to add or \
             remove one); the order is the display order. They show at once on a \
             published entry, so a published one also needs the `content.publish` permission. Send the entry's \
             `version` you read (`precondition_failed` if it changed); returns the authors and the entry's new \
             `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetEntryAuthorsInput| {
                let service = set_authors.clone();
                // Qua MCP là một AI agent: event ghi đúng loại bên gọi (`ai_label.rs`).
                let principal = crate::ai_label::via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let (authors, at) = service
                        .set_entry_authors(&tenant, &principal, input.id, input.author_ids, expected)
                        .await?;
                    Ok::<_, Error>(EntryAuthorsResult {
                        entry_id: input.id,
                        authors: authors.into_iter().map(AuthorResponse::from).collect(),
                        version: version(at),
                    })
                }
            },
        )
        .idempotent()
        .requires(CONTENT_WRITE),
    ]
}
