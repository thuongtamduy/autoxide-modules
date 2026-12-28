//! Bản tin: đăng ký nhận email, xác nhận qua email, huỷ một chạm, gửi thư hàng loạt.
//!
//! Mọi đợt gửi được coi là thư quảng cáo; căn cứ pháp lý và điều module phải làm ở `docs/DECISIONS.md`, mục `engage`. Bản đồ
//! file: `lists` (danh sách), `signup` (đăng ký, xác nhận), `leave` (từ chối), `links` (link trong thư), `homes` (tách / gộp khách), `preferences` (trang lựa chọn), `subscribers`
//! (người đăng ký, nhập, danh sách không gửi), `campaigns` (đợt gửi), `sending` (gửi thật), `compose` (dựng thư), `bounces` (thư trả lại), `consent` (nhật ký), `purpose` (nối với sổ đồng ý chung của module `privacy`), `privacy` (xuất, xoá), `cleanup` (hạn lưu).

mod address;
mod bounces;
mod campaigns;
mod campaigns_http;
mod cleanup;
mod compose;
mod consent;
pub(crate) mod entity;
mod events;
mod files;
mod files_http;
mod homes;
mod html;
mod http;
mod leave;
mod links;
mod lists;
mod lists_http;
mod preferences;
mod privacy;
mod public_http;
mod purpose;
mod rules;
mod scope;
mod sending;
mod service;
pub(crate) mod settings;
mod signup;
mod subscribers;
mod texts;
mod tools;
mod tools_campaigns;

use std::sync::Arc;

use autoxide_kernel::antispam::{Limits, SpamGuard};
use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::JobRegistration;
use autoxide_kernel::mail::{DELIVERY_FAILED, MailRecheck};
use autoxide_kernel::module::{DormantContext, Manifest, StartContext};
use autoxide_kernel::privacy::{
    DataCategory, Keep, RetentionPolicy, SensitiveReads, SubjectConsents,
};
use autoxide_kernel::public_url::PublicUrl;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{SiteLinks, TenantSettings};
use autoxide_kernel::time::Duration;

use self::service::NewsletterService;
use crate::limits;
use crate::mail::SharedMailer;
use crate::people::PersonPart;
use crate::switches::Switches;

pub(crate) use self::cleanup::{CLEANUP, Cleanup};
pub(crate) use self::homes::Arrived;
#[cfg(test)]
pub(crate) use self::{homes::Home, privacy::AccountPart};
pub(crate) use self::{purpose::WithdrawConsent, sending::RunCampaign, signup::ProcessSignup};

/// Phần `newsletter` của module; giữ cấu hình đọc ở `configure` để dùng ở `start`.
#[derive(Default)]
pub(crate) struct Section {
    /// `APP_ENGAGE_NEWSLETTER_PER_…`.
    pace: settings::Pace,
    /// Khoá gốc của máy chủ, có từ `start`; module bị tắt thì không có.
    secret: Option<Arc<SecretKey>>,
}

impl Section {
    /// Khai thêm vào manifest: record, event, cài đặt theo khách, hạn lưu dữ liệu, lịch job.
    pub(crate) fn declare(&self, manifest: Manifest) -> Manifest {
        manifest
            .records([
                RecordInfo::of::<entity::List>(),
                RecordInfo::of::<entity::Subscriber>(),
                RecordInfo::of::<entity::Subscription>(),
                RecordInfo::of::<entity::Request>(),
                RecordInfo::of::<entity::Consent>(),
                RecordInfo::of::<entity::Blocked>(),
                RecordInfo::of::<entity::Campaign>(),
                RecordInfo::of::<entity::Delivery>(),
                RecordInfo::of::<homes::Home>(),
            ])
            .events(events::all())
            .tenant_settings(settings::all())
            .schedules([cleanup::schedule()])
            .cross_tenant([cleanup::SWEEP, service::LINK])
            .optional::<dyn SubjectConsents>()
            .retention([
                RetentionPolicy::new(
                    "engage.newsletter_subscribers",
                    "Newsletter subscribers: address, name, subscriptions. Kept while the person subscribes or until they ask for deletion.",
                    DataCategory::Basic,
                    Keep::UntilDeleted,
                ),
                RetentionPolicy::new(
                    "engage.newsletter_unconfirmed",
                    "Newsletter sign-ups that nobody confirmed.",
                    DataCategory::Basic,
                    Keep::Days(30),
                ),
                RetentionPolicy::new(
                    "engage.newsletter_consents",
                    "Proof of newsletter consents and refusals, after the person's last change (Decree 91/2020/ND-CP, Article 11).",
                    DataCategory::Accounting,
                    Keep::Days(settings::PROOF_KEPT_DAYS),
                ),
                RetentionPolicy::new(
                    "engage.newsletter_deliveries",
                    "Which newsletter was sent to which subscriber and when. Kept longer while the person still receives the list.",
                    DataCategory::Basic,
                    Keep::Days(settings::PROOF_KEPT_DAYS),
                ),
                RetentionPolicy::new(
                    "engage.newsletter_blocked",
                    "Addresses that must receive no newsletter; only a keyed hash once the person asks for deletion.",
                    DataCategory::Basic,
                    Keep::UntilDeleted,
                ),
            ])
    }

    /// Đọc biến `APP_ENGAGE_NEWSLETTER_PER_…`.
    pub(crate) fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.pace = settings::Pace::read(reader)?;
        Ok(())
    }

    /// Dựng service, đăng ký route, tool MCP, job, event nghe. Trả phần làm bù cho job đối chiếu (`reconcile.rs`).
    pub(crate) fn start(
        &mut self,
        context: &mut StartContext<'_>,
        mailer: &SharedMailer,
    ) -> Result<Arc<Arrived>, Error> {
        let secret = context.require::<SecretKey>()?;
        self.secret = Some(secret.clone());
        let store = context.require::<dyn TenantSettings>()?;
        let service = Arc::new(NewsletterService {
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            mailer: mailer.clone(),
            translations: context.translations().clone(),
            settings: settings::Settings::new(
                store.clone(),
                (*context.require::<SiteLinks>()?).clone(),
                &*context.require::<PublicUrl>()?,
            ),
            switches: Switches::new(Some(store)),
            guard: context.require::<SpamGuard>()?,
            guard_limits: Limits::default().user(Some(limits::throttle(
                settings::SUBSCRIBE_PER_CALLER_PER_HOUR,
                Duration::from_hours(1),
            )?)),
            directory: context.kernel()?,
            consents: context.optional::<dyn SubjectConsents>()?,
            reads: context.require::<SensitiveReads>()?,
            pace: self.pace,
            recheck: context.recheck(),
            secret,
        });
        context.routes(lists_http::routes(service.clone()))?;
        context.routes(files_http::routes(service.clone()))?;
        context.routes(http::routes(service.clone()))?;
        context.routes(campaigns_http::routes(service.clone()))?;
        context.routes(public_http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        context.tools(tools_campaigns::all(&service))?;
        // `optional`: chương trình rút gọn (test) có thể không có module `mail`, chỉ có bộ gửi giả.
        let bounces = Arc::new(bounces::Bounces(service.clone()));
        // Địa chỉ hỏng phải vào danh sách không gửi kể cả lúc khách chỉ đọc, như `mail` của core: thiếu dấu này thì event bị bỏ hẳn.
        let bounced = Subscription::optional(DELIVERY_FAILED, bounces);
        context.subscribe(bounced.allowed_while_read_only())?;
        // Rút đồng ý ở trang tài khoản phải dừng thư ngay, kể cả khi gói của khách đang chỉ đọc (Luật 91/2025/QH15 Điều 10).
        for event in [purpose::CONSENT_RECORDED, purpose::PROCESSING_RESTRICTED] {
            let refused = Arc::new(purpose::AccountRefusal(service.clone()));
            context.subscribe(Subscription::optional(event, refused).allowed_while_read_only())?;
        }
        // Dữ liệu vừa tới khách này khi tách / gộp: dừng đợt gửi, bỏ dữ liệu cá nhân thừa.
        let arrived = Arc::new(Arrived(service.clone()));
        let finished = Subscription::new(homes::FINISHED, arrived.clone());
        context.subscribe(finished.allowed_while_read_only())?;
        context.contribute::<dyn MailRecheck>(Arc::new(sending::Wanted(service.clone())))?;
        context.job(sending::RunCampaignJob::registration(service.clone()))?;
        context.job(signup::ProcessSignupJob::registration(service.clone()))?;
        context.job(purpose::WithdrawConsentJob::registration(service))?;
        context.job(JobRegistration::new(CLEANUP, Arc::new(Cleanup)))?;
        Ok(arrived)
    }

    /// Module bị tắt: vẫn dọn theo hạn lưu (dữ liệu theo tài khoản: [`Self::person_part`]).
    pub(crate) fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.retention_job(JobRegistration::new(CLEANUP, Arc::new(Cleanup)))
    }

    /// Dữ liệu gắn với tài khoản (xuất, `USER_DELETED`), đăng ký chung ở `people.rs` cả khi module bật lẫn tắt.
    pub(crate) fn person_part(&self) -> Arc<dyn PersonPart> {
        Arc::new(privacy::AccountPart { secret: self.secret.clone() })
    }
}
