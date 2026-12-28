//! Cài đặt AI của khách: đặt, thử, tắt, xoá; đếm lượt trong ngày; ngừng khi khoá sai hay hết tiền.
//!
//! **Khoá của cửa hàng** chỉ đi vào. Mã hoá trong bảng (`Sealer`, gắn với khách và dòng của nó: chép sang khách khác không mở được), chỉ mở ngay
//! trước lúc gọi ([`ModerationService::ask`]) và chỉ nằm trong header gửi cho nhà cung cấp. Không API, event, nhật ký hay thông báo nào mang nó;
//! người xem chỉ biết có khoá hay chưa và bốn ký tự cuối. Đổi nhà cung cấp thì phải nhập khoá mới: khoá của hãng này không được gửi cho hãng kia.
//!
//! **Bật là một quyết định pháp lý**, nên chỉ một NGƯỜI làm được, sau khi xác nhận đúng bản lưu ý đang có hiệu lực (`notice.rs`).

use std::time::Duration;

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::{Cond, Expr, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{TimeZone, Timestamp};
use autoxide_kernel::version;
use modules_common::scope::{self, allows, target};
use uuid::Uuid;

use super::alert;
use super::notice::notice;
use super::prompt::bare;
use super::provider::{Access, Failure, Halt, Image, Question, VENDORS, Vendor, vendor};
use super::scan;
use crate::entity::{AiCheck, AiSettings, Item};
use crate::events::{AiChanged, AiSnapshot};
use crate::permissions::{MODERATION_AI, MODERATION_READ};
use crate::rescan::{self, Reason, lock_state};
use crate::service::ModerationService;

/// Mục đích của khoá khi mã hoá; cũng khai ở `lib.rs` để lệnh đổi khoá gốc và lượt tách / gộp khách mã hoá lại được.
pub(crate) const KEY_PURPOSE: &str = "moderation.ai_key";
pub(crate) const DAILY_LIMIT: i32 = 500;
const DAILY_LIMIT_MAX: i32 = 20_000;
const KEY_LENGTH: std::ops::RangeInclusive<usize> = 16..=400;
const MODEL_MAX: usize = 100;
const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Cài đặt gửi lên, chưa kiểm. Không `Debug`: có khoá.
pub(crate) struct AiInput {
    pub provider: String,
    pub model: String,
    /// `None`: giữ khoá đang có.
    pub api_key: Option<String>,
    pub texts: bool,
    pub pictures: bool,
    /// `None`: giữ số đang có, hay mặc định.
    pub daily_limit: Option<i32>,
    /// Bản lưu ý mà người bật vừa đọc.
    pub accept_notice: Option<String>,
}

/// Cài đặt như người có quyền được thấy.
pub(crate) struct AiView {
    pub settings: Option<AiSettings>,
    /// Người hỏi được thấy bốn ký tự cuối của khoá.
    pub hint: bool,
    pub waiting: i64,
    pub failed: i64,
}

/// Kết quả một lượt gọi.
pub(crate) enum Asked {
    Answer(String),
    /// Hết lượt trong ngày: chưa gọi.
    Limit,
    /// Cài đặt vừa đổi (tắt, xoá, thay khoá) từ lúc đọc: chưa gọi.
    Changed,
    Failed(Failure),
}

impl AiSettings {
    /// Đang được phép gọi.
    pub(crate) fn active(&self) -> bool {
        (self.texts || self.pictures) && self.stopped.is_none()
    }

    pub(crate) fn used_today(&self) -> i32 {
        if self.used_on >= today() { self.used } else { 0 }
    }

    fn snapshot(&self, key_changed: bool) -> AiSnapshot {
        AiSnapshot {
            provider: self.provider.clone(),
            model: self.model.clone(),
            texts: self.texts,
            pictures: self.pictures,
            daily_limit: self.daily_limit,
            key_changed,
            notice_version: self.notice_version.clone(),
        }
    }
}

/// Ngày đếm trần: theo giờ Việt Nam, để "mỗi ngày" là ngày của người đặt.
fn zone() -> Option<TimeZone> {
    TimeZone::fixed(7 * 3_600)
}

fn day(at: Timestamp) -> autoxide_kernel::time::Date {
    zone().map_or_else(|| at.date_utc(), |zone| at.date_in(&zone))
}

fn today() -> String {
    day(Timestamp::now()).to_string()
}

/// 0 giờ ngày mai.
pub(crate) fn tomorrow() -> Timestamp {
    let now = Timestamp::now();
    let next = day(now).succ();
    let start = next.and_then(|next| zone().and_then(|zone| next.start_of_day_in(&zone)));
    start.unwrap_or(now + autoxide_kernel::time::Duration::from_days(1))
}

fn check(input: &AiInput, vendor: Option<&'static Vendor>) -> Vec<FieldError> {
    let mut problems = Vec::new();
    if vendor.is_none() {
        let codes = VENDORS.iter().map(|vendor| format!("`{}`", vendor.code)).collect::<Vec<_>>();
        problems.push(
            FieldError::new("provider", "choice", "must be one of {providers}")
                .with_param("providers", codes.join(", ")),
        );
    }
    let named = |c: char| c.is_ascii_alphanumeric() || "-._:/@".contains(c);
    if !(1..=MODEL_MAX).contains(&input.model.len()) || !input.model.chars().all(named) {
        problems.push(
            FieldError::new(
                "model",
                "characters",
                "must be the name of a model as the service writes it: at most {model_max} letters, digits and - . _ : / @",
            )
            .with_param("model_max", MODEL_MAX),
        );
    }
    // Câu lỗi không bao giờ nhắc lại chữ vừa gửi.
    if let Some(key) = &input.api_key
        && (!KEY_LENGTH.contains(&key.len()) || !key.chars().all(|c| c.is_ascii_graphic()))
    {
        problems.push(FieldError::new(
            "api_key",
            "characters",
            "must be the key as the service shows it: 16 to 400 characters, without spaces",
        ));
    }
    if input.daily_limit.is_some_and(|limit| !(1..=DAILY_LIMIT_MAX).contains(&limit)) {
        problems.push(
            FieldError::new("daily_limit", "range", "must be from 1 to {daily_limit_max}")
                .with_param("daily_limit_max", DAILY_LIMIT_MAX),
        );
    }
    problems
}

fn off() -> Error {
    Error::conflict("moderation.ai_not_set_up", "Checks by an AI service are not set up.")
}

impl ModerationService {
    pub(crate) async fn ai_settings(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<AiSettings>, Error> {
        tenant.db().read_latest().find::<AiSettings>().one().await
    }

    pub(crate) async fn ai_view(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<AiView, Error> {
        let read = tenant.db().read_latest();
        principal.require_at(&read, &MODERATION_READ, target(scope::root(tenant))).await?;
        self.ai_state(tenant, principal).await
    }

    /// Như [`ai_view`](Self::ai_view), không kiểm quyền xem: câu trả lời cho người vừa được phép sửa chính nó.
    async fn ai_state(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<AiView, Error> {
        let read = tenant.db().read_latest();
        let hint = allows(principal, &read, &MODERATION_AI, scope::root(tenant)).await?;
        let settings = self.ai_settings(tenant).await?;
        // Đang tắt thì không ai làm việc đang chờ (hàng của một khách khác vừa gộp vào mang theo việc của nó): kể ra thì trang báo "còn việc" mãi. Dòng vẫn
        // ở đó, bật lên là chạy tiếp.
        let mut waiting = 0;
        if settings.as_ref().is_some_and(|row| row.texts || row.pictures) {
            let due = read.find::<AiCheck>().filter(AiCheck::DUE_AT.is_not_null());
            waiting = due.count().await?;
        }
        let failed = read.find::<AiCheck>().filter(AiCheck::FAILED.eq(true)).count().await?;
        Ok(AiView { settings, hint, waiting, failed })
    }

    /// Đặt mọi phần của cài đặt. `expected`: phiên bản đã đọc (`If-Match`).
    pub(crate) async fn set_ai(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        mut input: AiInput,
        expected: Option<Timestamp>,
    ) -> Result<AiView, Error> {
        principal.may_attempt(&MODERATION_AI)?;
        // Tác nhân tự động không thay người chịu trách nhiệm pháp lý mà bật, hay đổi nơi dữ liệu được gửi tới.
        if !matches!(principal.actor_kind(), ActorKind::Human) {
            return Err(Error::forbidden(
                "moderation.ai_person_required",
                "Only a person may set up checks by an AI service.",
            ));
        }
        input.model = input.model.trim().to_owned();
        input.api_key =
            input.api_key.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
        let vendor = vendor(input.provider.trim());
        let mut problems = check(&input, vendor);
        // Đọc khoá mã hoá trước transaction: lần đầu nó có thể phải ghi database bằng kết nối riêng.
        let sealer = self.ai.secrets.sealer().await?;
        let notice = notice()?;
        let now = Timestamp::now();

        let transaction = tenant.db().begin_write().await?;
        let root = target(scope::root(tenant));
        principal.require_write_at(&transaction, &MODERATION_AI, root).await?;
        // Khoá dòng trạng thái trước: hai người cùng đặt lần đầu thì chỉ có một dòng cài đặt.
        lock_state(&transaction, tenant).await?;
        let before = transaction.find::<AiSettings>().for_update().one().await?;
        if let Some(expected) = expected
            && before.as_ref().is_none_or(|before| before.updated_at != expected)
        {
            return Err(version::changed());
        }
        let code = vendor.map(|vendor| vendor.code).unwrap_or_default();
        let moved = before.as_ref().is_some_and(|before| before.provider != code);
        if input.api_key.is_none() && (before.is_none() || moved) {
            problems.push(FieldError::new(
                "api_key",
                "required",
                "is needed: give the key of this service",
            ));
        }
        // Bắt đầu gửi một loại dữ liệu mới, hay gửi cho hãng khác: phải đọc lưu ý.
        let was = |part: fn(&AiSettings) -> bool| before.as_ref().is_some_and(part);
        let texts_on = input.texts && !was(|row| row.texts);
        let pictures_on = input.pictures && !was(|row| row.pictures);
        let starts = texts_on || pictures_on || (moved && (input.texts || input.pictures));
        if starts && input.accept_notice.as_deref() != Some(notice.version.as_str()) {
            problems.push(FieldError::new(
                "accept_notice",
                "required",
                "must be the `version` of the notice you read (`GET /moderation/ai/options`)",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }

        let id = before.as_ref().map_or_else(Uuid::now_v7, |before| before.id);
        let mut row = before.clone().unwrap_or_else(|| AiSettings {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            provider: String::new(),
            model: String::new(),
            api_key: String::new(),
            key_hint: String::new(),
            texts: false,
            pictures: false,
            daily_limit: DAILY_LIMIT,
            notice_version: None,
            accepted_at: None,
            stopped: None,
            stopped_at: None,
            paused_until: None,
            busy_count: 0,
            broken_count: 0,
            used_on: String::new(),
            used: 0,
            job_at: None,
            created_at: now,
            updated_at: now,
        });
        if let Some(key) = &input.api_key {
            row.api_key = sealer.seal(tenant.id(), KEY_PURPOSE, &id.to_string(), key.as_bytes())?;
            row.key_hint = key[key.len() - 4..].to_owned();
        }
        let repaired = input.api_key.is_some() || moved || row.model != input.model;
        row.provider = code.to_owned();
        row.model = input.model;
        row.texts = input.texts;
        row.pictures = input.pictures;
        row.daily_limit = input.daily_limit.unwrap_or(row.daily_limit);
        if starts {
            row.notice_version = Some(notice.version.clone());
            row.accepted_at = Some(now);
        }
        if repaired {
            row.forget_trouble();
        }
        row.updated_at = now;
        let snapshot = row.snapshot(input.api_key.is_some());
        let change = match &before {
            None => Change::created(snapshot),
            Some(before) => Change::updated(before.snapshot(false), snapshot),
        };
        if before.is_some() {
            write(&transaction, row).await?;
        } else {
            transaction.insert(row).exec().await?;
        }
        let actor = Actor::from(principal);
        let subject = Some("moderation.ai".to_owned());
        self.outbox.record(&transaction, tenant, actor, subject, &AiChanged(change)).await?;
        if repaired {
            // Bản ghi đã thôi thử với khoá hay model cũ: thử lại với cái mới.
            let failed = transaction.update::<AiCheck>().filter(AiCheck::FAILED.eq(true));
            let failed = failed.set(AiCheck::TEXT_HASH, String::new());
            let failed = failed.set(AiCheck::PICTURE_HASH, String::new());
            let failed = failed.set(AiCheck::DUE_AT, Some(now)).set(AiCheck::ATTEMPTS, 0);
            failed.set(AiCheck::FAILED, false).set(AiCheck::STAMP, Uuid::now_v7()).exec().await?;
        }
        if texts_on || pictures_on {
            // Dữ liệu đã có từ trước: lượt quét lại đi qua từng bản ghi và xếp thứ AI chưa xem vào hàng chờ.
            rescan::start(self, &transaction, tenant, Reason::Ai).await?;
        }
        scan::plan(&self.jobs, &transaction, tenant, now).await?;
        transaction.commit().await?;
        self.ai_state(tenant, principal).await
    }

    /// Tắt mà giữ khoá: ai có quyền cũng làm được, kể cả tác nhân tự động, vì tắt không gửi gì thêm.
    pub(crate) async fn turn_off_ai(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<AiView, Error> {
        let transaction = tenant.db().begin_write().await?;
        let root = target(scope::root(tenant));
        principal.require_write_at(&transaction, &MODERATION_AI, root).await?;
        let before = transaction.find::<AiSettings>().for_update().one().await?;
        let before = before.ok_or_else(off)?;
        if before.texts || before.pictures {
            let after = AiSettings { texts: false, pictures: false, ..before.clone() };
            let update = transaction.update::<AiSettings>().filter(AiSettings::ID.eq(before.id));
            let update = update.set(AiSettings::TEXTS, false).set(AiSettings::PICTURES, false);
            update.set(AiSettings::UPDATED_AT, Timestamp::now()).exec().await?;
            let change = Change::updated(before.snapshot(false), after.snapshot(false));
            let subject = Some("moderation.ai".to_owned());
            let actor = Actor::from(principal);
            self.outbox.record(&transaction, tenant, actor, subject, &AiChanged(change)).await?;
        }
        transaction.commit().await?;
        self.ai_state(tenant, principal).await
    }

    /// Xoá khoá, cài đặt và mọi kết quả của AI: module trở lại đúng như khi chưa từng bật.
    pub(crate) async fn delete_ai(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let root = target(scope::root(tenant));
        principal.require_write_at(&transaction, &MODERATION_AI, root).await?;
        lock_state(&transaction, tenant).await?;
        let before = transaction.find::<AiSettings>().for_update().one().await?;
        let Some(before) = before else { return transaction.rollback().await };
        transaction.delete::<AiSettings>().filter(AiSettings::ID.eq(before.id)).exec().await?;
        let every = AiCheck::ID.ne(Uuid::nil());
        transaction.delete::<AiCheck>().filter(every).exec().await?;
        let change = AiChanged(Change::deleted(before.snapshot(false)));
        let subject = Some("moderation.ai".to_owned());
        let actor = Actor::from(principal);
        self.outbox.record(&transaction, tenant, actor, subject, &change).await?;
        // Mục chỉ do AI báo thì đóng lại.
        if transaction.find::<Item>().exists().await? {
            rescan::start(self, &transaction, tenant, Reason::Ai).await?;
        }
        transaction.commit().await
    }

    /// Gọi thử bằng một câu mẫu, không gửi dữ liệu nào của cửa hàng. Được thì gỡ lệnh ngừng; `Err` là lý do không được.
    pub(crate) async fn test_ai(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Result<(), Failure>, Error> {
        let read = tenant.db().read_latest();
        principal.require_at(&read, &MODERATION_AI, target(scope::root(tenant))).await?;
        let settings = self.ai_settings(tenant).await?.ok_or_else(off)?;
        let asked = self.ask(tenant, &settings, &sample(settings.pictures), TEST_TIMEOUT).await?;
        let failure = match asked {
            Asked::Limit => {
                return Err(Error::conflict(
                    "moderation.ai_limit_reached",
                    "All {daily_limit} calls of today are used. Raise the limit, or try again tomorrow.",
                )
                .with_param("daily_limit", settings.daily_limit));
            }
            Asked::Changed => return Err(version::changed()),
            // Trả lời gì cũng được, miễn đúng khuôn.
            Asked::Answer(answer) => {
                let fits = serde_json::from_str::<serde_json::Value>(bare(&answer));
                if fits.is_ok_and(|answer| answer["findings"].is_array()) {
                    None
                } else {
                    Some(Failure::Broken)
                }
            }
            Asked::Failed(failure) => Some(failure),
        };
        if let Some(failure) = failure {
            return Ok(Err(failure));
        }
        let transaction = tenant.db().begin_write().await?;
        let same = same_settings(&settings);
        let update = transaction.update::<AiSettings>().filter(same);
        let update = update.set(AiSettings::STOPPED, None).set(AiSettings::STOPPED_AT, None);
        let update = update.set(AiSettings::PAUSED_UNTIL, None);
        update.set(AiSettings::BUSY_COUNT, 0).set(AiSettings::BROKEN_COUNT, 0).exec().await?;
        scan::plan(&self.jobs, &transaction, tenant, Timestamp::now()).await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// Một lượt gọi AI: trừ vào trần của ngày, mở khoá, gọi, và ngừng hẳn khi lỗi là thứ chỉ người mới sửa được. KHÔNG gọi khi đang giữ transaction.
    pub(crate) async fn ask(
        &self,
        tenant: &TenantContext,
        settings: &AiSettings,
        question: &Question,
        timeout: Duration,
    ) -> Result<Asked, Error> {
        let Some(vendor) = vendor(&settings.provider) else {
            // Bản chương trình này không còn biết nhà cung cấp đó.
            self.halt(tenant, settings, Halt::Refused).await?;
            return Ok(Asked::Failed(Failure::Halt(Halt::Refused)));
        };
        let sealer = self.ai.secrets.sealer().await?;
        let row = settings.id.to_string();
        let Ok(key) = sealer.open(tenant.id(), KEY_PURPOSE, &row, &settings.api_key) else {
            // Khoá gốc của máy chủ đã đổi mà không giữ khoá cũ: chỉ nhập lại khoá mới chữa được.
            tracing::error!("the stored key of the AI service cannot be opened");
            self.halt(tenant, settings, Halt::Key).await?;
            return Ok(Asked::Failed(Failure::Halt(Halt::Key)));
        };
        match reserve(tenant, settings).await? {
            Reserved::Taken => {}
            Reserved::Full => return Ok(Asked::Limit),
            Reserved::Changed => return Ok(Asked::Changed),
        }
        let access = Access { vendor, model: &settings.model, key: key.as_bytes(), timeout };
        let started = std::time::Instant::now();
        let answer = self.ai.provider.ask(&access, question).await;
        let outcome = answer.as_ref().err().map_or("ok", |failure| failure.as_str());
        let milliseconds = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(
            provider = vendor.code,
            outcome,
            milliseconds,
            pictures = question.images.len(),
            "an AI service was asked"
        );
        match answer {
            Ok(answer) => Ok(Asked::Answer(answer)),
            Err(failure) => {
                if let Failure::Halt(halt) = failure {
                    self.halt(tenant, settings, halt).await?;
                }
                Ok(Asked::Failed(failure))
            }
        }
    }

    /// Ngừng gọi cho tới khi có người sửa, và báo người có quyền một lần. Cài đặt vừa được sửa trong lúc gọi thì thôi: lỗi là của khoá cũ.
    pub(crate) async fn halt(
        &self,
        tenant: &TenantContext,
        settings: &AiSettings,
        halt: Halt,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let same = same_settings(settings).with(AiSettings::STOPPED.is_null());
        let update = transaction.update::<AiSettings>().filter(same);
        let update = update.set(AiSettings::STOPPED, Some(halt.as_str().to_owned()));
        let stopped = update.set(AiSettings::STOPPED_AT, Some(Timestamp::now())).exec().await? == 1;
        if stopped {
            alert::plan(&self.jobs, &transaction, tenant).await?;
            tracing::warn!(reason = halt.as_str(), "checks by an AI service stopped");
        }
        transaction.commit().await
    }
}

/// Ghi phần do người đặt; số đếm trong ngày và giờ của job thì để nguyên cho bên đang giữ chúng.
async fn write(transaction: &TenantTx, row: AiSettings) -> Result<(), Error> {
    let update = transaction.update::<AiSettings>().filter(AiSettings::ID.eq(row.id));
    let update = update
        .set(AiSettings::PROVIDER, row.provider)
        .set(AiSettings::MODEL, row.model)
        .set(AiSettings::API_KEY, row.api_key)
        .set(AiSettings::KEY_HINT, row.key_hint)
        .set(AiSettings::TEXTS, row.texts)
        .set(AiSettings::PICTURES, row.pictures)
        .set(AiSettings::DAILY_LIMIT, row.daily_limit)
        .set(AiSettings::NOTICE_VERSION, row.notice_version)
        .set(AiSettings::ACCEPTED_AT, row.accepted_at)
        .set(AiSettings::STOPPED, row.stopped)
        .set(AiSettings::STOPPED_AT, row.stopped_at)
        .set(AiSettings::PAUSED_UNTIL, row.paused_until)
        .set(AiSettings::BUSY_COUNT, row.busy_count)
        .set(AiSettings::BROKEN_COUNT, row.broken_count)
        .set(AiSettings::UPDATED_AT, row.updated_at);
    update.exec().await?;
    Ok(())
}

/// Dòng cài đặt này, và chưa ai đổi nó từ lúc đọc.
pub(crate) fn same_settings(settings: &AiSettings) -> Cond<AiSettings> {
    let same = AiSettings::UPDATED_AT.eq(settings.updated_at);
    Cond::all().with(AiSettings::ID.eq(settings.id)).with(same)
}

impl AiSettings {
    fn forget_trouble(&mut self) {
        self.stopped = None;
        self.stopped_at = None;
        self.paused_until = None;
        self.busy_count = 0;
        self.broken_count = 0;
    }
}

enum Reserved {
    Taken,
    Full,
    Changed,
}

/// Lấy một lượt của ngày hôm nay, ngay trước lúc gọi. Mỗi câu `UPDATE` tự kiểm trần, nên nhiều bên cùng lấy cũng không vượt; và chỉ lấy được khi
/// cài đặt còn đúng như lúc đọc: người ta vừa tắt hay thay khoá thì không có lượt gọi nào đi thêm bằng cài đặt cũ.
async fn reserve(tenant: &TenantContext, settings: &AiSettings) -> Result<Reserved, Error> {
    let transaction = tenant.db().begin_write().await?;
    let mut taken = false;
    // Hai bên cùng mở ngày mới: bên sau thấy ngày đã mở, quay lại cộng thêm.
    for _ in 0..2 {
        let today = today();
        let more = transaction.update::<AiSettings>().filter(same_settings(settings));
        let more = more.filter(AiSettings::USED_ON.gte(today.clone()));
        let more = more.filter(AiSettings::USED.expr().lt(AiSettings::DAILY_LIMIT.expr()));
        let more = more.set_expr(AiSettings::USED, AiSettings::USED.expr() + Expr::value(1));
        if more.exec().await? == 1 {
            taken = true;
            break;
        }
        // Chỉ đi tới: máy chủ có đồng hồ chậm đếm tiếp vào ngày mới mà máy khác đã mở, không mở lại ngày hôm qua, vì như thế số đã đếm sẽ mất.
        let first = transaction.update::<AiSettings>().filter(same_settings(settings));
        let first = first.filter(AiSettings::USED_ON.lt(today.clone()));
        let first = first.set(AiSettings::USED_ON, today).set(AiSettings::USED, 1);
        if first.exec().await? == 1 {
            taken = true;
            break;
        }
    }
    let there =
        taken || transaction.find::<AiSettings>().filter(same_settings(settings)).exists().await?;
    transaction.commit().await?;
    Ok(match (taken, there) {
        (true, _) => Reserved::Taken,
        (false, true) => Reserved::Full,
        (false, false) => Reserved::Changed,
    })
}

/// Câu thử: một món hàng bịa, và khi quét ảnh thì một ô màu, để biết model có nhận ảnh không.
pub(crate) fn sample(pictures: bool) -> Question {
    let image = || Image {
        id: "p1".to_owned(),
        content_type: "image/png".to_owned(),
        bytes: include_bytes!("sample.png").to_vec(),
    };
    Question {
        rules: "This only tests a connection. Answer with JSON: {\"findings\": []}.".to_owned(),
        data: "{\"kind\":\"product\",\"lines\":[{\"id\":\"t1\",\"text\":\"Ghế gỗ\"}]}".to_owned(),
        images: pictures.then(image).into_iter().collect(),
        schema: serde_json::json!({
            "type": "object",
            "properties": {"findings": {"type": "array", "items": {"type": "string"}}},
            "required": ["findings"],
            "additionalProperties": false,
        }),
    }
}

/// Khoá dòng cài đặt tới hết transaction.
pub(crate) async fn lock(transaction: &TenantTx) -> Result<Option<AiSettings>, Error> {
    transaction.find::<AiSettings>().for_update().one().await
}
