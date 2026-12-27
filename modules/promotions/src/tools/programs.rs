//! Tool của chương trình: soạn, kiểm, bật tắt, bật tắt theo nút.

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
use crate::http::programs::{
    CreateProgramRequest, DeclareProgramLegalRequest, ProgramCheckResponse, page_of,
};
use crate::http::running::{ProgramUnitResponse, UnitProgramResponse};
use crate::http::views::{ProgramRequest, ProgramResponse};
use crate::permissions::{PROMOTIONS_PUBLISH, PROMOTIONS_READ, PROMOTIONS_WRITE};
use crate::programs::service::ProgramFilter;
use crate::service::PromotionService;

/// Which promotions to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListProgramsInput {
    /// Only those of exactly this unit of the organization tree.
    org_id: Option<Uuid>,
    /// `draft`, `active`, `paused` or `ended`.
    status: Option<String>,
    /// Only those that hold at some moment from here on.
    from: Option<Timestamp>,
    /// Only those that hold at some moment before.
    to: Option<Timestamp>,
    /// Words of the name or title, accents optional.
    q: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// The promotion as it should be; it replaces what is there.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateProgramInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    program: ProgramRequest,
}

/// What the shop declares about the law; it replaces what was declared before.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeclareProgramLegalInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    #[schema(inline)]
    legal: DeclareProgramLegalRequest,
}

/// Which promotion to stop, and why.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct StopProgramInput {
    id: Uuid,
    /// The `version` you read, or `*`.
    version: String,
    /// Required while it runs: `force_majeure`, `announced_quantity_used_up`, `ordered_by_authority`, `mistake` or `other`.
    reason: Option<String>,
}

/// Whose units to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListProgramUnitsInput {
    /// Id of the promotion.
    id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// The promotions of which unit to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListUnitProgramsInput {
    /// Id of the unit.
    org_id: Uuid,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// Whether a promotion holds at a unit and the units below it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SwitchUnitProgramInput {
    /// Id of the unit.
    org_id: Uuid,
    /// Id of a promotion of this unit or one above.
    id: Uuid,
    enabled: bool,
    /// Required when you turn off one that runs: `force_majeure`, `announced_quantity_used_up`, `ordered_by_authority`, `mistake` or `other`.
    reason: Option<String>,
}

pub(super) fn drafting(service: &Arc<PromotionService>) -> Vec<Tool> {
    vec![
        Tool::new(
            "list_programs",
            "List promotions, newest first.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: ListProgramsInput| {
                    let service = service.clone();
                    async move {
                        let page = newest_first(input.limit, input.cursor)?;
                        let ListProgramsInput { org_id, status, from, to, q, .. } = input;
                        let filter = ProgramFilter { org_id, status, from, to, q };
                        let found = service.list_programs(&tenant, &principal, &filter, &page).await?;
                        page_of::<_, ProgramResponse>(found)
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "create_program",
            "Draft a promotion. Nothing happens for buyers until a person turns it on.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: CreateProgramRequest| {
                    let service = service.clone();
                    async move {
                        let (org, program) = (input.org_id, input.program.into());
                        let row = service.create_program(&tenant, &principal, org, program).await?;
                        ProgramResponse::try_from(row)
                    }
                }
            },
        )
        .requires(PROMOTIONS_WRITE),
        Tool::new(
            "get_program",
            "Get a promotion.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: IdInput| {
                    let service = service.clone();
                    async move {
                        let row = service.get_program(&tenant, &principal, input.id).await?;
                        ProgramResponse::try_from(row)
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "update_program",
            "Change a promotion that is a draft or paused; it replaces what is there, so read it first.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: UpdateProgramInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        let (id, program) = (input.id, input.program.into());
                        let row = service.update_program(&tenant, &principal, id, program, expected).await?;
                        ProgramResponse::try_from(row)
                    }
                }
            },
        )
        .requires(PROMOTIONS_WRITE)
        .idempotent(),
        Tool::new(
            "delete_program",
            "Delete a promotion that was never turned on, with its codes.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        service.delete_program(&tenant, &principal, input.id, expected).await?;
                        Ok::<Deleted, Error>(Deleted::new(input.id))
                    }
                }
            },
        )
        .requires(PROMOTIONS_WRITE)
        .destructive(),
        Tool::new(
            "check_program",
            "Check whether a promotion can be turned on: what is missing, on what legal basis, and which exemptions the law has.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: IdInput| {
                    let service = service.clone();
                    async move {
                        let (_, found) = service.check_program(&tenant, &principal, input.id).await?;
                        ProgramCheckResponse::of(&service, found)
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "declare_program_legal",
            "Declare why a promotion may exceed the legal limit and what the authorities were told. Only a signed-in person may: through this tool it is always refused, so ask them to do it.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: DeclareProgramLegalInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        let (id, legal) = (input.id, input.legal.into());
                        let row = service.record_legal(&tenant, &principal, id, legal, expected).await?;
                        ProgramResponse::try_from(row)
                    }
                }
            },
        )
        .requires(PROMOTIONS_PUBLISH)
        .idempotent(),
    ]
}

pub(super) fn running(service: &Arc<PromotionService>) -> Vec<Tool> {
    vec![
        Tool::new(
            "activate_program",
            "Turn a promotion on: it holds from its start to its end. Refused while its check finds something that blocks.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: VersionedInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        let row = service.activate(&tenant, &principal, input.id, expected).await?;
                        ProgramResponse::try_from(row)
                    }
                }
            },
        )
        .requires(PROMOTIONS_PUBLISH)
        .requires_approval_for_agent()
        .idempotent(),
        Tool::new(
            "pause_program",
            "Pause a promotion: new orders no longer get it, orders that have it keep it.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: StopProgramInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        let (id, reason) = (input.id, input.reason.as_deref());
                        let row = service.stop(&tenant, &principal, id, false, reason, expected).await?;
                        ProgramResponse::try_from(row)
                    }
                }
            },
        )
        .requires(PROMOTIONS_PUBLISH)
        .idempotent(),
        Tool::new(
            "end_program",
            "End a promotion for good: it cannot be turned on again, orders that have it keep it.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: StopProgramInput| {
                    let service = service.clone();
                    async move {
                        let expected = expected(&input.version)?;
                        let (id, reason) = (input.id, input.reason.as_deref());
                        let row = service.stop(&tenant, &principal, id, true, reason, expected).await?;
                        ProgramResponse::try_from(row)
                    }
                }
            },
        )
        .requires(PROMOTIONS_PUBLISH)
        .destructive()
        .idempotent(),
        Tool::new(
            "list_program_units",
            "List the units that turned a promotion on or off for themselves.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: ListProgramUnitsInput| {
                    let service = service.clone();
                    async move {
                        let page = newest_first(input.limit, input.cursor)?;
                        let found = service.list_switches(&tenant, &principal, input.id, &page).await?;
                        Ok::<Page<ProgramUnitResponse>, Error>(found.map(Into::into))
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "list_unit_programs",
            "List the promotions that reach a unit, also from the units above it, and whether they are on there.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: ListUnitProgramsInput| {
                    let service = service.clone();
                    async move {
                        let page = newest_first(input.limit, input.cursor)?;
                        let found = service.unit_programs(&tenant, &principal, input.org_id, &page).await?;
                        page_of::<_, UnitProgramResponse>(found)
                    }
                }
            },
        )
        .requires(PROMOTIONS_READ),
        Tool::new(
            "switch_unit_program",
            "Turn a promotion on or off for one unit and the units below it.",
            {
                let service = service.clone();
                move |tenant: TenantContext, principal: Principal, input: SwitchUnitProgramInput| {
                    let service = service.clone();
                    async move {
                        let (org, on, reason) = (input.org_id, input.enabled, input.reason.as_deref());
                        let row = service.switch_unit(&tenant, &principal, input.id, org, on, reason).await?;
                        Ok::<ProgramUnitResponse, Error>(row.into())
                    }
                }
            },
        )
        .requires(PROMOTIONS_PUBLISH)
        .requires_approval_for_agent()
        .idempotent(),
    ]
}
