//! Báo khi AI phải ngừng, và khai với core rằng nhà cung cấp AI là bên nhận dữ liệu.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_notifications::api::{
    Category, Channel, HolderGroup, Notification, NotificationKind, NotificationTemplate, Notifier,
    Recipient,
};
use serde::Serialize;

use super::provider::vendor;
use crate::entity::AiSettings;
use crate::permissions::MODERATION_AI;

/// Không nêu lý do hay tên nhà cung cấp: người có quyền mở trang cài đặt là thấy.
pub(crate) const STOPPED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::InApp, Channel::Email],
    NotificationTemplate::new(
        "moderation.ai_stopped",
        "Checks by the AI service stopped",
        "The AI service refused the key, the account has no money left, or it does not know the model. Nothing is sent to it until \
         someone corrects the settings and tests them. Selling and publishing go on, and keywords are still looked for.",
        "Checks by the AI service stopped",
    ),
)
.server_only();

#[derive(Debug, Serialize)]
struct TellStopped {}

impl Job for TellStopped {
    const KIND: &'static str = KIND;
}

pub(crate) const KIND: &str = "moderation.ai_tell_stopped";

/// Hẹn báo, trong chính transaction ngừng: đã ngừng thì chắc chắn có báo, và chỉ một lần.
pub(crate) async fn plan(
    jobs: &JobQueue,
    transaction: &TenantTx,
    tenant: &TenantContext,
) -> Result<(), Error> {
    jobs.enqueue(transaction, tenant, &TellStopped {}, EnqueueOptions::default()).await?;
    Ok(())
}

pub(crate) struct AlertHandler(pub Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for AlertHandler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let settings = tenant.db().read_latest().find::<AiSettings>().one().await?;
        // Đã có người sửa trước khi kịp báo.
        if settings.is_none_or(|settings| settings.stopped.is_none()) {
            return Ok(());
        }
        let root = root_of(tenant.id()).as_uuid();
        let holders = HolderGroup::new(MODERATION_AI.permission().name(), root).not_inherited();
        let notification = Notification::new(
            STOPPED.key(),
            Recipient::Holders(holders),
            serde_json::json!({}),
            job.id.to_string(),
        );
        match notifier.notify(tenant.id(), notification).await {
            Err(error)
                if matches!(
                    error.code(),
                    "notifications.group_unavailable" | "notifications.group_too_large"
                ) =>
            {
                tracing::warn!(code = error.code(), "nobody was told that the AI checks stopped");
                Ok(())
            }
            other => other.map(|_| ()),
        }
    }
}

/// Bên xử lý dữ liệu: module `privacy` của core ghi vào sổ và nhắc hồ sơ chuyển dữ liệu ra nước ngoài (Luật 91/2025/QH15 Điều 20).
pub(crate) struct Receivers;

#[autoxide_kernel::async_trait]
impl DataProcessors for Receivers {
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        let settings = tenant.db().read_latest().find::<AiSettings>().one().await?;
        let Some(settings) = settings.filter(|settings| settings.texts || settings.pictures) else {
            return Ok(Vec::new());
        };
        let Some(vendor) = vendor(&settings.provider) else { return Ok(Vec::new()) };
        let mut data = Vec::new();
        if settings.texts {
            data.extend([data_kind::FREE_TEXT, data_kind::NAME]);
        }
        if settings.pictures {
            data.push(data_kind::IMAGE);
        }
        Ok(vec![
            Processor::new("moderation.ai", vendor.company, ProcessorService::Ai)
                .data(data)
                .subjects(["people_in_published_content"])
                .country(vendor.country)
                .purpose("Finding goods the law bans among what the shop publishes"),
        ])
    }
}
