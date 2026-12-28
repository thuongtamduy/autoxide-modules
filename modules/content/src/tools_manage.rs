//! Tool MCP ghi chuyên mục / thẻ và chuyển hướng: cùng service, permission, phiên bản và mã lỗi với REST (`terms_http.rs`,
//! `redirects_http.rs`). Tool đọc ở hai file đó.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, Tool};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::permissions::CONTENT_MANAGE;
use crate::redirects::{NewRedirect, RedirectChanges, RedirectService};
use crate::redirects_http::RedirectResponse;
use crate::terms::{NewTerm, TermChanges, TermService, TextInput};
use crate::terms_http::{TermId, TermResponse, TermTextRequest, kind_named};
use crate::tools::expected_version;

/// A new category or tag.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateTermInput {
    /// `category` or `tag`.
    kind: String,
    /// Parent category (categories only). At most 5 levels deep.
    parent_id: Option<Uuid>,
    /// One to 20 languages, each `{"locale": "en", "name": "Travel", "slug": "travel", "description": "Trips"}`; `slug`
    /// (omitted: made from the name) and `description` are optional.
    #[schema(value_type = Vec<Object>)]
    translations: Value,
    /// Unit of the organization tree (website). Omitted: the only unit where you may manage it; `org_required` when you
    /// work in several.
    org_id: Option<Uuid>,
}

/// Changes to the texts of a category or tag.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateTermInput {
    /// Id of the term.
    id: Uuid,
    /// The `version` of the term you read (`get_term`), or `*`. If someone changed it since: `precondition_failed`.
    version: String,
    /// Languages to add or change, same shape as in `create_term` (`name` always; an omitted `slug` or `description` stays).
    #[schema(value_type = Option<Vec<Object>>)]
    translations: Option<Value>,
    /// Languages to remove. A term keeps at least one.
    remove_locales: Option<Vec<String>>,
}

/// Where to put a category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveTermInput {
    /// Id of the category.
    id: Uuid,
    /// The `version` of the category you read (`get_term`), or `*`. If someone changed it since: `precondition_failed`.
    version: String,
    /// The new parent category. Omitted: make it a root category.
    parent_id: Option<Uuid>,
}

/// A new redirect.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateRedirectInput {
    /// Language; omitted: the default language of the website.
    locale: Option<String>,
    /// The old address: a path starting with `/`.
    from_path: String,
    /// Where readers go: a path starting with a single `/`, or an `http://` / `https://` address. Required unless
    /// `status_code` is 410; not allowed with 410. A path is an address in the language of the redirect: the prefix
    /// of that language (`/en/a` on an `en` redirect) is dropped, readers get it back.
    to_url: Option<String>,
    /// 301 (default), 302, 307, 308, or 410 (gone).
    status_code: Option<i32>,
    /// Unit of the organization tree (website). Omitted: the only unit where you may manage it; `org_required` when you
    /// work in several.
    org_id: Option<Uuid>,
}

/// Changes to a redirect; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateRedirectInput {
    /// Id of the redirect.
    id: Uuid,
    /// The `version` of the redirect you read (`get_redirect`), or `*`. If someone changed it since: `precondition_failed`.
    version: String,
    /// New language.
    locale: Option<String>,
    /// New old address.
    from_path: Option<String>,
    /// New target.
    to_url: Option<String>,
    /// New status: 301, 302, 307, 308, or 410 (drops the target).
    status_code: Option<i32>,
}

/// A redirect to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteRedirectInput {
    /// Id of the redirect.
    id: Uuid,
    /// The `version` of the redirect you read, or `*`. If someone changed it since: `precondition_failed`.
    version: String,
}

/// Đầu vào tool không lồng được kiểu schema khác (client MCP không hiểu `$ref`) nên bản dịch là JSON thường, đọc ở đây.
fn texts(translations: Option<Value>) -> Result<Vec<TextInput>, Error> {
    let Some(value) = translations else { return Ok(Vec::new()) };
    let texts: Vec<TermTextRequest> = serde_json::from_value(value).map_err(|error| {
        Error::validation(vec![
            FieldError::new(
                "translations",
                "invalid",
                "does not have the described shape: {detail}",
            )
            .with_param("detail", error),
        ])
    })?;
    Ok(texts.into_iter().map(TextInput::from).collect())
}

pub(crate) fn terms(service: &Arc<TermService>) -> Vec<Tool> {
    let (create, update, relocate, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "create_term",
            "Create a category or tag. It shows on the website once a published post carries it.",
            move |tenant: TenantContext, principal: Principal, input: CreateTermInput| {
                let service = create.clone();
                // Chữ viết qua MCP mang nhãn `ai_generated` (`ai_label.rs`).
                async move {
                    let new = NewTerm {
                        kind: kind_named(&input.kind)?,
                        parent_id: input.parent_id,
                        texts: texts(Some(input.translations))?,
                        org_id: input.org_id,
                    };
                    let term = service.create(&tenant, &principal, new).await?;
                    Ok::<_, Error>(TermResponse::from(term))
                }
            },
        )
        .requires(CONTENT_MANAGE),
        Tool::new(
            "update_term",
            "Change, add or remove the texts of a category or tag; they show at once on the website, and the old address of a \
             changed slug redirects. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateTermInput| {
                let service = update.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    let changes = TermChanges {
                        upsert: texts(input.translations)?,
                        remove_locales: input.remove_locales.unwrap_or_default(),
                    };
                    let term =
                        service.update(&tenant, &principal, input.id, changes, expected).await?;
                    Ok::<_, Error>(TermResponse::from(term))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_MANAGE),
        Tool::new(
            "move_term",
            "Move a category under another category, or to the root (omit `parent_id`). Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: MoveTermInput| {
                let service = relocate.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    let term = service
                        .move_term(&tenant, &principal, input.id, input.parent_id, expected)
                        .await?;
                    Ok::<_, Error>(TermResponse::from(term))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_MANAGE),
        Tool::new(
            "delete_term",
            "Delete a category or tag for good; posts and pages that carry it just lose it. One with subcategories cannot be \
             deleted (`content.term_has_children`).",
            move |tenant: TenantContext, principal: Principal, input: TermId| {
                let service = delete.clone();
                async move {
                    service.delete(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(CONTENT_MANAGE),
    ]
}

pub(crate) fn redirects(service: &Arc<RedirectService>) -> Vec<Tool> {
    let (create, update, delete) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "create_redirect",
            "Redirect an old address of the website to a new one, or answer 410 (gone). Refused when it would make a loop \
             (`content.redirect_loop`) or a long chain (`content.redirect_chain_too_long`).",
            move |tenant: TenantContext, principal: Principal, input: CreateRedirectInput| {
                let service = create.clone();
                async move {
                    let new = NewRedirect {
                        locale: input.locale,
                        from_path: input.from_path,
                        to_url: input.to_url,
                        status_code: input.status_code.unwrap_or(301),
                        org_id: input.org_id,
                    };
                    let redirect = service.create(&tenant, &principal, new).await?;
                    Ok::<_, Error>(RedirectResponse::from(redirect))
                }
            },
        )
        .requires(CONTENT_MANAGE),
        Tool::new(
            "update_redirect",
            "Change a redirect; one the server wrote becomes `manual`. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateRedirectInput| {
                let service = update.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    let changes = RedirectChanges {
                        locale: input.locale,
                        from_path: input.from_path,
                        to_url: input.to_url,
                        status_code: input.status_code,
                    };
                    let redirect =
                        service.update(&tenant, &principal, input.id, changes, expected).await?;
                    Ok::<_, Error>(RedirectResponse::from(redirect))
                }
            },
        )
        .idempotent()
        .requires(CONTENT_MANAGE),
        Tool::new(
            "delete_redirect",
            "Delete a redirect: its old address stops redirecting. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: DeleteRedirectInput| {
                let service = delete.clone();
                async move {
                    let expected = expected_version(&input.version)?;
                    service.delete(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(CONTENT_MANAGE),
    ]
}
