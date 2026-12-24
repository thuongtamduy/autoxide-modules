//! Tool MCP của bản tin. Cùng service, quyền, mã lỗi và dấu "chờ người duyệt" với REST (`http.rs`, `lists_http.rs`).
//!
//! CỐ Ý không có tool cho: nhập người đăng ký (người nhập phải chịu trách nhiệm về bằng chứng đồng ý), file CSV, và xuất / xoá theo email
//! (email nằm trong lời gọi tool sẽ ở lại nhật ký hội thoại của agent, đúng thứ người ta vừa đòi xoá). Xoá một người thì theo ID.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use super::consent::ConsentFilter;
use super::http::{
    BlockRequest, BlockedResponse, ErasureResponse, RefusalRequest, RefusalResponse,
    SubscriberResponse,
};
use super::lists::ListChanges;
use super::lists_http::{CreateListRequest, ListResponse};
use super::privacy::ConsentData;
use super::service::NewsletterService;
use super::subscribers::SubscriberFilter;
use crate::permissions::{
    NEWSLETTER_DELETE, NEWSLETTER_EXPORT, NEWSLETTER_MANAGE, NEWSLETTER_READ,
};

/// A record to act on.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdInput {
    /// Id of the list, subscriber or entry.
    id: Uuid,
}

/// Changes to a newsletter list; omitted values stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateListInput {
    /// Id of the list.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the list since: `precondition_failed`.
    version: String,
    /// New name.
    name: Option<String>,
    /// New description.
    description: Option<String>,
    /// Whether visitors of the website can subscribe to it.
    public: Option<bool>,
    /// New words readers agree to; those who subscribed before keep the proof of the old words.
    consent_text: Option<String>,
}

/// A newsletter list to delete.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteListInput {
    /// Id of the list.
    id: Uuid,
    /// The `version` you read, or `*`. If someone changed the list since: `precondition_failed`.
    version: String,
}

/// Which proofs of consent to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListConsentsInput {
    /// Only about this list.
    list_id: Option<Uuid>,
    /// How many to return, 1 to 200.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// Which subscribers to find.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FindSubscribersInput {
    /// Part of the address.
    email: Option<String>,
    /// Only people with a subscription to this list.
    list_id: Option<Uuid>,
    /// Only people with a subscription in this state: `pending`, `subscribed` or `unsubscribed`.
    status: Option<String>,
    /// How many to return, 1 to 100.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
}

pub(crate) fn all(service: &Arc<NewsletterService>) -> Vec<Tool> {
    let mut tools = daily(service);
    tools.extend(lists(service));
    tools.extend(people(service));
    tools
}

/// Xem, sửa, xoá một danh sách.
fn lists(service: &Arc<NewsletterService>) -> Vec<Tool> {
    let (get, update, delete) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "get_newsletter_list",
            "Get a newsletter list by id, with the words readers agree to and its `version`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let list = service.get_list(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(ListResponse::from(list))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_READ),
        Tool::new(
            "update_newsletter_list",
            "Change the name, description, visibility or consent text of a newsletter list. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: UpdateListInput| {
                let service = update.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    let changes = ListChanges {
                        name: input.name,
                        description: input.description,
                        public: input.public,
                        consent_text: input.consent_text,
                    };
                    let list = service
                        .update_list(&tenant, &principal, input.id, changes, expected)
                        .await?;
                    Ok::<_, Error>(ListResponse::from(list))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_MANAGE),
        Tool::new(
            "delete_newsletter_list",
            "Delete a newsletter list for good with its subscriptions. Refused while a campaign of it is scheduled, being sent or \
             paused.",
            move |tenant: TenantContext, principal: Principal, input: DeleteListInput| {
                let service = delete.clone();
                async move {
                    let expected = IfMatch::from_value(&input.version).expected()?;
                    service.delete_list(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires_approval_for_agent()
        .requires(NEWSLETTER_DELETE),
    ]
}

/// Danh sách không gửi, bằng chứng đồng ý, xoá một người đăng ký.
fn people(service: &Arc<NewsletterService>) -> Vec<Tool> {
    let (blocked, block, unblock) = (service.clone(), service.clone(), service.clone());
    let (consents, delete) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_newsletter_blocked",
            "List the addresses that receive no newsletter (personal data) and why, newest first.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = blocked.clone();
                async move {
                    let page = input.page()?;
                    let found = service.list_blocked(&tenant, &principal, None, &page).await?;
                    Ok::<Page<BlockedResponse>, Error>(found.map(BlockedResponse::from))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_READ),
        Tool::new(
            "block_newsletter_address",
            "Add an address to the do-not-send list: it receives no newsletter of any list any more. When the person asked for it \
             themselves, use `record_newsletter_refusal`.",
            move |tenant: TenantContext, principal: Principal, input: BlockRequest| {
                let service = block.clone();
                async move {
                    let row = service
                        .block_address(&tenant, &principal, &input.email, input.note, input.org_id)
                        .await?;
                    Ok::<_, Error>(BlockedResponse::from(row))
                }
            },
        )
        .idempotent()
        .allowed_while_read_only()
        .requires(NEWSLETTER_MANAGE),
        Tool::new(
            "unblock_newsletter_address",
            "Remove an entry from the do-not-send list, by id. The person receives mails again only where they still have a \
             subscription.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = unblock.clone();
                async move {
                    service.unblock_address(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(NEWSLETTER_MANAGE),
        Tool::new(
            "list_newsletter_consents",
            "List the proofs of newsletter consents and refusals (personal data), newest first.",
            move |tenant: TenantContext, principal: Principal, input: ListConsentsInput| {
                let service = consents.clone();
                async move {
                    let page = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let filter = ConsentFilter { list_id: input.list_id };
                    let found = service.list_consents(&tenant, &principal, filter, &page).await?;
                    Ok::<Page<ConsentData>, Error>(found.map(ConsentData::from))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_EXPORT),
        Tool::new(
            "delete_newsletter_subscriber",
            "Delete a newsletter subscriber for good, by id, when the person asked for their data to be deleted. What the law \
             requires to keep stays without the address.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = delete.clone();
                async move {
                    let outcome = service.erase_subscriber(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(ErasureResponse::from(outcome))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires_approval_for_agent()
        .allowed_while_read_only()
        .requires(NEWSLETTER_DELETE),
    ]
}

fn daily(service: &Arc<NewsletterService>) -> Vec<Tool> {
    // Mỗi tool giữ một `Arc` riêng tới service (sao `Arc` chỉ tăng bộ đếm).
    let (list, create, find, refuse) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_newsletter_lists",
            "List newsletter lists, newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = list.clone();
                async move {
                    let page = service.list_lists(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<ListResponse>, Error>(page.map(ListResponse::from))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_READ),
        Tool::new(
            "create_newsletter_list",
            "Create a newsletter list. Its key and language cannot change later. `consent_text` is what readers agree to: say \
             who sends what and how often, and that they can stop at any time.",
            move |tenant: TenantContext, principal: Principal, input: CreateListRequest| {
                let service = create.clone();
                async move {
                    let list = service.create_list(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(ListResponse::from(list))
                }
            },
        )
        .requires(NEWSLETTER_MANAGE),
        Tool::new(
            "find_newsletter_subscribers",
            "Find newsletter subscribers (personal data) by part of the address, list or status, newest first.",
            move |tenant: TenantContext, principal: Principal, input: FindSubscribersInput| {
                let service = find.clone();
                async move {
                    let limit = input.limit.map(|limit| limit.to_string());
                    let page = PageRequest::try_from(PageQuery::new(limit, input.cursor, None))?;
                    let filter = SubscriberFilter {
                        email: input.email,
                        list_id: input.list_id,
                        status: input.status,
                    };
                    let found =
                        service.list_subscribers(&tenant, &principal, filter, &page).await?;
                    Ok::<Page<SubscriberResponse>, Error>(found.map(SubscriberResponse::from))
                }
            },
        )
        .idempotent()
        .requires(NEWSLETTER_READ),
        Tool::new(
            "record_newsletter_refusal",
            "Record that a person asked, by email or phone, to stop receiving newsletters. It takes effect at once and the \
             person gets one mail that confirms it. Without `list_ids` they receive no newsletter at all any more.",
            move |tenant: TenantContext, principal: Principal, input: RefusalRequest| {
                let service = refuse.clone();
                async move {
                    let outcome =
                        service.record_refusal(&tenant, &principal, input.into()).await?;
                    Ok::<_, Error>(RefusalResponse::from(outcome))
                }
            },
        )
        .idempotent()
        // Từ chối phải có hiệu lực ngay (NĐ 91/2020/NĐ-CP Điều 13 khoản 4), như route REST.
        .allowed_while_read_only()
        .requires(NEWSLETTER_MANAGE),
    ]
}
