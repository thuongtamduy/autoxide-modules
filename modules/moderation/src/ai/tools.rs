//! Tool MCP của phần AI. KHÔNG có tool đặt khoá hay bật: khoá đi qua một cuộc trò chuyện với AI là đã lộ, và bật là việc của một người đã đọc lưu ý
//! pháp lý. Hai việc đó chỉ có ở REST (`PUT /moderation/ai`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::tenancy::TenantContext;

use super::http::{AiSettingsResponse, AiTestResponse, options};
use crate::permissions::{MODERATION_AI, MODERATION_READ};
use crate::service::ModerationService;

pub(crate) fn all(service: &Arc<ModerationService>) -> Vec<Tool> {
    let (get, off, test) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "get_ai_settings",
            "See whether products, posts and other public records are checked by an AI service with the shop's own key, how many calls of \
             today are used, how many records wait, and why it stopped if it did. The key is never shown.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = get.clone();
                async move {
                    let view = service.ai_view(&tenant, &principal).await?;
                    Ok::<_, Error>(AiSettingsResponse::from(view))
                }
            },
        )
        .requires(MODERATION_READ)
        .read_only(),
        Tool::new(
            "list_ai_options",
            "List the AI services the shop can use, and what a person must read before turning one on. Setting a key and turning it on is \
             done by a person in the settings, never through you: do not ask for a key.",
            move |_: TenantContext, principal: Principal, _: NoInput| async move {
                principal.may_attempt(&MODERATION_READ)?;
                options()
            },
        )
        .requires(MODERATION_READ)
        .read_only(),
        Tool::new(
            "turn_off_ai",
            "Stop sending anything to the AI service. The key and what was found stay; only a person can turn it on again.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = off.clone();
                async move {
                    let view = service.turn_off_ai(&tenant, &principal).await?;
                    Ok::<_, Error>(AiSettingsResponse::from(view))
                }
            },
        )
        .requires(MODERATION_AI)
        .idempotent(),
        Tool::new(
            "test_ai",
            "Make one call to the AI service with a made-up product, to see whether the stored key and model work. Costs one call; when it \
             works, checks that had stopped go on.",
            move |tenant: TenantContext, principal: Principal, _: NoInput| {
                let service = test.clone();
                async move {
                    let result = service.test_ai(&tenant, &principal).await?;
                    Ok::<_, Error>(AiTestResponse::from(result))
                }
            },
        )
        .requires(MODERATION_AI),
    ]
}
