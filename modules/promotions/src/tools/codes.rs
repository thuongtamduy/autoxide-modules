//! Tool của mã giảm giá, lượt dùng, cài đặt và thử giỏ hàng.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::{IdInput, VersionedInput, expected, newest_first};
use crate::codes::CodeFilter;
use crate::http::codes::{
    CodeBatchResponse, CodeResponse, CodeTermsRequest, CreateCodeBatchRequest, CreateCodeRequest,
    SearchCodeRequest,
};
use crate::http::reports::{ProgramReportResponse, UseListQuery, UseResponse};
use crate::http::settings::{OwnPromotionSettings, PromotionSettingsResponse};
use crate::http::trial::{EvaluateBasketRequest, EvaluationResponse};
use crate::permissions::{CODES_MANAGE, CODES_READ, PROMOTIONS_MANAGE, PROMOTIONS_READ};
use crate::service::PromotionService;

/// Which codes to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCodesInput {
    /// Only codes of this promotion.
    program_id: Option<Uuid>,
    /// Only codes made in this batch.
    batch_id: Option<Uuid>,
    /// `true`: only codes that are on; `false`: only those turned off.
    active: Option<bool>,
    /// `true`: only codes some order uses; `false`: only those no order uses.
    used: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// How a code works from now on; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCodeInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    terms: CodeTermsRequest,
}

/// Which batches to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCodeBatchesInput {
    /// Only batches of this promotion.
    program_id: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Which uses to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListUsesInput {
    /// Only uses of this promotion.
    program_id: Option<Uuid>,
    /// Only uses of this code.
    code_id: Option<Uuid>,
    /// Only sales of exactly this unit.
    org_id: Option<Uuid>,
    /// `held`, `used` or `released`.
    status: Option<String>,
    /// At this moment or later.
    from: Option<Timestamp>,
    /// Before this moment.
    to: Option<Timestamp>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Whose settings.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitInput {
    /// Id of the unit.
    org_id: Uuid,
}

/// How a unit combines promotions: it replaces everything the unit set.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetPromotionSettingsInput {
    /// Id of the unit.
    org_id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    own: OwnPromotionSettings,
}

pub(super) fn codes(service: &Arc<PromotionService>) -> Vec<Tool> {
    vec![
        Tool::new(
            "list_codes",
            "List discount codes, newest first. Whoever has a code can use it: do not pass them on.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: ListCodesInput| {
                    let service = service.clone();
                    async move {
                        let page = newest_first(input.limit, input.cursor)?;
                        let ListCodesInput { program_id, batch_id, active, used, .. } = input;
                        let filter = CodeFilter { program_id, batch_id, active, used };
                        let found = service.list_codes(&tenant, &principal, &filter, &page).await?;
                        Ok::<Page<CodeResponse>, Error>(found.map(Into::into))
                    }
                }
            },
        )
        .requires(CODES_READ),
        Tool::new(
            "create_code",
            "Add a discount code you choose. For codes nobody can guess, make a batch.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: CreateCodeRequest| {
                    let service = service.clone();
                    async move {
                        let (program, terms) = (input.program_id, input.terms.into());
                        let code = input.code.as_str();
                        let row = service.create_code(&tenant, &principal, program, code, terms).await?;
                        Ok::<CodeResponse, Error>(row.into())
                    }
                }
            },
        )
        .requires(CODES_MANAGE)
        .requires_approval_for_agent(),
        Tool::new(
            "search_code",
            "Look a discount code up, as a buyer reads it out.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: SearchCodeRequest| {
                    let service = service.clone();
                    async move {
                        let row = service.find_code(&tenant, &principal, &input.code).await?;
                        Ok::<CodeResponse, Error>(row.into())
                    }
                }
            },
        )
        .requires(CODES_READ),
        Tool::new(
            "get_code",
            "Get a discount code.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: IdInput| {
                    let service = service.clone();
                    async move {
                        let row = service.get_code(&tenant, &principal, input.id).await?;
                        Ok::<CodeResponse, Error>(row.into())
                    }
                }
            },
        )
        .requires(CODES_READ),
        Tool::new(
            "update_code",
            "Change how a discount code works, or turn it off. Orders that use it keep their discount.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: UpdateCodeInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        let (id, terms) = (input.id, input.terms.into());
                        let row = service.update_code(&tenant, &principal, id, terms, expected).await?;
                        let may_read = service.may_read_codes(&tenant, &principal, row.program_id).await?;
                        Ok::<CodeResponse, Error>(CodeResponse::shown(row, may_read))
                    }
                }
            },
        )
        .requires(CODES_MANAGE)
        .requires_approval_for_agent()
        .idempotent(),
        Tool::new(
            "remove_code",
            "Remove a discount code for good. Orders that used it keep their discount; its letters are free again.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        service.remove_code(&tenant, &principal, input.id, expected).await?;
                        Ok::<Deleted, Error>(Deleted::new(input.id))
                    }
                }
            },
        )
        .requires(CODES_MANAGE)
        .requires_approval_for_agent()
        .destructive(),
        Tool::new(
            "list_code_batches",
            "List batches of discount codes, newest first.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: ListCodeBatchesInput| {
                    let service = service.clone();
                    async move {
                        let page = newest_first(input.limit, input.cursor)?;
                        let found = service.list_batches(&tenant, &principal, input.program_id, &page).await?;
                        Ok::<Page<CodeBatchResponse>, Error>(found.map(Into::into))
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "create_code_batch",
            "Make many random discount codes in the background. The same key again gives the same batch.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: CreateCodeBatchRequest| {
                    let service = service.clone();
                    async move {
                        let row = service.create_batch(&tenant, &principal, input.into()).await?;
                        Ok::<CodeBatchResponse, Error>(row.into())
                    }
                }
            },
        )
        .requires(CODES_MANAGE)
        .requires_approval_for_agent()
        .idempotent(),
        Tool::new(
            "get_code_batch",
            "Get a batch of discount codes: how many are made by now.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: IdInput| {
                    let service = service.clone();
                    async move {
                        let row = service.get_batch(&tenant, &principal, input.id).await?;
                        Ok::<CodeBatchResponse, Error>(row.into())
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
    ]
}

pub(super) fn reports(service: &Arc<PromotionService>) -> Vec<Tool> {
    vec![
        Tool::new(
            "list_uses",
            "List which orders used which promotion, newest first.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: ListUsesInput| {
                    let service = service.clone();
                    async move {
                        let page = newest_first(input.limit, input.cursor)?;
                        let ListUsesInput { program_id, code_id, org_id, status, from, to, .. } = input;
                        let query = UseListQuery { program_id, code_id, org_id, status, from, to };
                        let found = service.list_uses(&tenant, &principal, &query.filter()?, &page).await?;
                        Ok::<Page<UseResponse>, Error>(found.map(Into::into))
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "get_program_report",
            "Get what a promotion did: orders, money taken off, what those orders cost, codes used.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: IdInput| {
                    let service = service.clone();
                    async move {
                        let report = service.report(&tenant, &principal, input.id).await?;
                        Ok::<ProgramReportResponse, Error>(report.into())
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "evaluate_basket",
            "Try promotions on a basket, also a draft: which applied, how much, and why the others did not. Nothing is saved.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: EvaluateBasketRequest| {
                    let service = service.clone();
                    async move {
                        let trial = service.try_basket(&tenant, &principal, &input.into()).await?;
                        Ok::<EvaluationResponse, Error>(trial.into())
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "get_promotion_settings",
            "Get how a unit combines promotions, and who runs them.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: UnitInput| {
                    let service = service.clone();
                    async move {
                        let view = service.settings_of(&tenant, &principal, input.org_id).await?;
                        Ok::<PromotionSettingsResponse, Error>(view.into())
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "set_promotion_settings",
            "Set how a unit combines promotions and who runs them. It replaces everything the unit set: read it first and send the rest unchanged.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: SetPromotionSettingsInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        let (org, own) = (input.org_id, input.own.into());
                        let view = service.save_settings(&tenant, &principal, org, own, expected).await?;
                        Ok::<PromotionSettingsResponse, Error>(view.into())
                    }
                }
            },
        )
        .requires(PROMOTIONS_MANAGE)
        .requires_approval_for_agent()
        .idempotent(),
    ]
}
