//! Module `moderation`: quét chữ, ảnh người dùng nhập ở mọi module, đưa thứ có vẻ sai hay vi phạm vào danh sách cần xem lại. CHỈ cảnh báo: không
//! ẩn, không khoá, không đổi gì của bản ghi. Từ khoá luôn chạy; AI chỉ chạy khi cửa hàng bật bằng khoá của họ (`ai.rs`).
//!
//! Module khác khai trường của mình với core (`unstable::content`); module này không biết module nào, chỉ đọc qua `Contents` của core. Thứ tự đăng
//! ký trong server không quan trọng.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.

mod ai;
pub mod api;
mod check;
mod declared;
mod entity;
mod events;
mod export;
mod figures;
mod http;
mod ids;
mod items;
mod items_http;
mod keywords;
mod matcher;
mod migration;
mod notice;
mod pack;
mod permissions;
mod registry;
mod rescan;
mod service;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_files::api::{Attachments, Files};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::figures::FigureSource;
use autoxide_kernel::job::{Job as _, JobRegistration};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, DataProcessors, Keep, RetentionPolicy};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{OnSplit, Relocation};
use autoxide_kernel::unstable::content::{ContentChecker, Contents};
use autoxide_kernel::unstable::tenancy::{OnMerge, TablePolicy};
use autoxide_notifications::api::Notifier;

use crate::ai::Ai;
use crate::ai::advise::Adviser;
use crate::ai::alert::{self, AlertHandler};
use crate::ai::provider::{Provider, Wire};
use crate::ai::scan::{self, ScanHandler};
use crate::ai::settings::KEY_PURPOSE;
use crate::check::{AfterMove, Listener, Reconcile};
use crate::notice::NoticeHandler;
use crate::registry::Registry;
use crate::rescan::{ContinueRescan, DAILY, DailyHandler, RescanHandler};
use crate::service::ModerationService;

/// The `moderation` module, for a server to register: `Autoxide::new().module(moderation::module)`, in any order.
pub fn module() -> impl Module {
    ModerationModule(None)
}

/// `Some`: bên trả lời thay cho nhà cung cấp AI thật, trong test.
struct ModerationModule(Option<Arc<dyn Provider>>);

/// Module với một nhà cung cấp AI giả.
#[cfg(test)]
pub(crate) fn module_with(provider: Arc<dyn Provider>) -> impl Module {
    ModerationModule(Some(provider))
}

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `moderation.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/moderation/ERRORS.md";

/// Event của core, ghi ở khách NHẬN dữ liệu khi lượt tách / gộp đã xong.
const RELOCATED: &str = "kernel.relocation_finished";

/// Tách / gộp khách. Mục đi theo nút của bản ghi. Lượt quét lại, thông báo thì mỗi khách tự lập ([`AfterMove`]).
///
/// Từ khoá và nhóm từ đã tắt là cài đặt của CẢ một khách: tách thì khách mới có bản chép, gộp thì cài đặt của khách nhận giữ nguyên và của khách kia bỏ.
/// `copy_on_split` thì khác: nó cộng hai bên lại, nên một nhóm mà bên kia tắt sẽ tắt ở cả khách nhận.
fn relocation() -> Relocation {
    let own_settings =
        || TablePolicy::TenantWide { on_split: OnSplit::Copy, on_merge: OnMerge::Skip };
    Relocation::new()
        .by_org(&["moderation_item"])
        .table("moderation_keyword", own_settings())
        .table("moderation_switch", own_settings())
        .by_org(&["moderation_ai_check"])
        .one_per_tenant_combined("moderation_state", OnSplit::Stay, Arc::new(notice::KeepUntold))
        // Khoá AI là hợp đồng, tiền và quyết định của một cửa hàng: tách hay gộp đều KHÔNG sang khách khác, kể cả khi bên nhận chưa có gì. Bên nhận
        // tự gắn khoá và tự xác nhận lưu ý.
        .ephemeral(&["moderation_ai"])
        .sealed("moderation_ai", "api_key", KEY_PURPOSE, "id")
        .ephemeral(&["moderation_rescan"])
        .ephemeral_jobs(&[ContinueRescan::KIND, notice::KIND, scan::KIND, alert::KIND, DAILY])
}

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó.
impl Module for ModerationModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "moderation",
            "Moderation: finds products, posts and other records that need a second look, by keywords and with the shop's own AI service.",
        )
        .optional::<dyn Notifier>()
        .after_missed_events(check::RECONCILE)
        .schedules([rescan::schedule()])
        .migrations(migration::all)
        .relocation(relocation())
        .records([
            RecordInfo::of::<entity::Item>(),
            RecordInfo::of::<entity::KeywordRow>(),
            RecordInfo::of::<entity::SwitchedOff>(),
            RecordInfo::of::<entity::State>(),
            RecordInfo::of::<entity::Rescan>(),
            RecordInfo::of::<entity::AiSettings>(),
            RecordInfo::of::<entity::AiCheck>(),
        ])
        .permissions(permissions::all())
        .events(events::all())
        .exporters([export::KEYWORDS])
        .translation("vi", include_str!("../locales/vi.json"))
        .retention([RetentionPolicy::new(
            "moderation.advice_counters",
            "How often an account asked the AI service about a text it was typing, as a keyed hash: deleted within hours.",
            DataCategory::Security,
            Keep::Days(2),
        )])
        .error_docs(ERROR_DOCS)
        .unstable(|unstable| unstable.content([], declared::FIELDS.iter().copied()))
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let registry = Arc::new(Registry::new(context.kernel::<Contents>()?));
        let service = Arc::new(ModerationService {
            registry: registry.clone(),
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            ai: Ai {
                provider: match self.0.take() {
                    Some(provider) => provider,
                    None => Arc::new(Wire::new()?),
                },
                secrets: (*context.require::<SecretKey>()?).clone(),
                files: context.require::<dyn Attachments>().ok(),
                shown: context.require::<dyn Files>().ok(),
            },
        });
        context.contribute::<dyn DataProcessors>(Arc::new(alert::Receivers))?;
        // Test đua hai bên cần giữ transaction của `rescan::start` mở, thứ không làm được qua API.
        #[cfg(test)]
        context.provide(service.clone())?;
        let listener = Arc::new(Listener(service.clone()));
        for event in registry.events() {
            context.subscribe(Subscription::new(event, listener.clone()))?;
        }
        context.subscribe(Subscription::new(RELOCATED, Arc::new(AfterMove(service.clone()))))?;
        // `notifications` dùng "nếu có": thiếu thì không ai được báo, mọi thứ khác chạy như thường.
        let notifier = context.optional::<dyn Notifier>()?;
        if let Some(notifier) = &notifier {
            notifier.declare(notice::WAITING)?;
            notifier.declare(alert::STOPPED)?;
        }
        let reconcile = Arc::new(Reconcile(service.clone()));
        context.job(JobRegistration::new(check::RECONCILE, reconcile))?;
        context.job(JobRegistration::new(scan::KIND, Arc::new(ScanHandler(service.clone()))))?;
        let alert = Arc::new(AlertHandler(notifier.clone()));
        context.job(JobRegistration::new(alert::KIND, alert))?;
        let rescan = Arc::new(RescanHandler(service.clone()));
        context.job(JobRegistration::new(ContinueRescan::KIND, rescan))?;
        context.job(JobRegistration::new(DAILY, Arc::new(DailyHandler(service.clone()))))?;
        context.job(JobRegistration::new(
            notice::KIND,
            Arc::new(NoticeHandler { notifier, jobs: service.jobs.clone() }),
        ))?;
        let open = Arc::new(figures::OpenItems(registry.clone()));
        context.contribute::<dyn FigureSource>(open)?;
        let keywords = Arc::new(export::KeywordsExport(service.clone()));
        context.export_handler(&export::KEYWORDS, keywords)?;
        context.routes(http::routes(service.clone()))?;
        context.routes(items_http::routes(service.clone()))?;
        context.routes(ai::http::routes(service.clone()))?;
        // Module dùng nó hỏi bằng `context.later`, nên thứ tự khởi động không quan trọng.
        context.provide::<dyn ContentChecker>(Arc::new(Adviser(service.clone())))?;
        context.tools(tools::all(&service))
    }
}
