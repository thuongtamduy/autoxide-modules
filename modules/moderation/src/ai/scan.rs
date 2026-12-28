//! Hàng chờ của AI, và job đi hết nó.
//!
//! - **Xếp vào** ([`ModerationService::queue_for_ai`]): mỗi lần `check.rs` xét một bản ghi (vừa lưu, hay trong lượt quét lại), dấu băm của thứ sẽ gửi
//!   được so với dấu của lần AI xem gần nhất. Khác thì dòng của bản ghi được hẹn giờ. Nên AI chỉ xem thứ mới hay vừa đổi, và dữ liệu có từ trước khi
//!   bật đi cùng một đường. Chỉ bản ghi đang CÔNG KHAI: thứ chưa ai ngoài cửa hàng thấy thì cũng không ra khỏi máy chủ.
//! - **Một job cho mỗi khách** ([`AiScan`]), giờ của nó nằm ở `moderation_ai.job_at` và chỉ đổi khi giữ khoá dòng đó, như thông báo gộp
//!   (`notice.rs`): bên xếp hàng và job cùng lấy khoá này nên không việc nào bị bỏ quên. Hết lượt trong ngày thì job hẹn sang 0 giờ hôm sau.
//! - **Hai job cùng chạy** (job cũ tưởng đã mất): mỗi dòng phải được NHẬN trước khi gọi, bằng cách đổi `stamp`; chỉ một bên đổi được.
//! - **Bản ghi đổi trong lúc AI đang xem:** bên lưu đổi `stamp`, nên câu trả lời về chữ cũ bị bỏ và bản ghi được xem lại.
//! - Việc mới lưu được xem trước dữ liệu cũ.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use autoxide_files::api::RecordKey;
use autoxide_kernel::db::{Cond, Expr, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use autoxide_kernel::unstable::content::ContentRecord;
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::prompt::{Parts, Verdict};
use super::provider::{Failure, Halt};
use super::settings::{Asked, lock, same_settings, tomorrow};
use crate::check::From;
use crate::entity::{AiCheck, AiSettings};
use crate::ids;
use crate::registry::{Known, is_not_enabled};
use crate::service::ModerationService;

/// Vừa lưu xong thì chờ chừng này: người ta hay lưu vài lần liền.
const SETTLE: Span = Span::from_secs(30);
/// Bên đã nhận một dòng mà không trả lại trong chừng này là đã chết.
const HOLD: Span = Span::from_mins(10);
/// Job hẹn mà quá giờ chừng này chưa xong là đã mất.
const LOST: Span = Span::from_hours(1);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Một job làm chừng này rồi nhường cho job nối tiếp.
const SLICE: Duration = Duration::from_secs(60);
const BATCH: u64 = 20;
/// Số lần thử một bản ghi mà câu trả lời cứ hỏng.
const TRIES: i32 = 3;
/// Bao nhiêu câu trả lời hỏng liên tiếp thì coi là model hay tài khoản không dùng được, không phải tại bản ghi.
const BROKEN_MAX: i32 = 10;
/// Ảnh vừa tải lên còn chờ quét virus.
const SCAN_WAIT: Span = Span::from_mins(5);
/// Module của bản ghi tạm không có trong gói của khách.
const AWAY: Span = Span::from_hours(24);
const PAUSE_MAX_SECONDS: i64 = 3_600;
/// Ảnh lớn hơn thế không gửi.
const PICTURE_MAX: usize = 4 * 1024 * 1024;
/// Số ID mỗi lần hỏi: giới hạn của `Files::public_now`.
const FILES_PER_CALL: usize = 200;
const PICTURE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// `at`: giờ hẹn (micro giây). Job mà giờ không còn đúng với `moderation_ai.job_at` là job cũ, đã có job khác thay.
#[derive(Debug, Serialize, Deserialize)]
struct AiScan {
    at: i64,
}

impl Job for AiScan {
    const KIND: &'static str = KIND;
}

pub(crate) const KIND: &str = "moderation.ai_scan";

/// Có việc cho AI từ giờ `at`: hẹn job, trừ khi đã có job sớm hơn. Giữ khoá dòng cài đặt tới hết transaction.
pub(crate) async fn plan(
    jobs: &JobQueue,
    transaction: &TenantTx,
    tenant: &TenantContext,
    at: Timestamp,
) -> Result<(), Error> {
    let Some(settings) = lock(transaction).await? else { return Ok(()) };
    if !settings.active() {
        return Ok(());
    }
    let mut at = settings.paused_until.map_or(at, |until| at.max(until));
    if settings.used_today() >= settings.daily_limit {
        at = at.max(tomorrow());
    }
    if settings.job_at.is_some_and(|planned| planned <= at && planned + LOST > Timestamp::now()) {
        return Ok(());
    }
    // Tròn micro giây như database giữ, để job so được.
    let micros = at.as_unix_micros();
    let at = Timestamp::from_unix_micros(micros).unwrap_or(at);
    let update = transaction.update::<AiSettings>().filter(AiSettings::ID.eq(settings.id));
    update.set(AiSettings::JOB_AT, Some(at)).exec().await?;
    let options = EnqueueOptions::default().run_at(at);
    jobs.enqueue(transaction, tenant, &AiScan { at: micros }, options).await?;
    Ok(())
}

pub(crate) fn row_id(kind: &str, record: Uuid) -> Uuid {
    ids::of("moderation_ai_check", &format!("{kind}:{record}"))
}

impl AiCheck {
    pub(crate) fn verdicts(&self) -> Result<Vec<Verdict>, Error> {
        serde_json::from_str(&self.verdicts).map_err(Error::internal)
    }
}

/// Các dòng AI của những bản ghi `records` thuộc một loại, theo ID bản ghi.
pub(crate) async fn rows(
    tenant: &TenantContext,
    kind: &str,
    records: &[Uuid],
) -> Result<HashMap<Uuid, AiCheck>, Error> {
    let ids = records.iter().map(|record| row_id(kind, *record));
    let read = tenant.db().read_latest();
    let find = read.find::<AiCheck>().filter(AiCheck::ID.is_in(ids));
    Ok(find.all().await?.into_iter().map(|row| (row.record_id, row)).collect())
}

/// Phần nào của bản ghi AI chưa xem.
struct Fresh {
    texts: bool,
    pictures: bool,
}

impl Fresh {
    fn of(
        settings: &AiSettings,
        record: &ContentRecord,
        parts: &Parts<'_>,
        row: Option<&AiCheck>,
    ) -> Self {
        let seen = |hash: fn(&AiCheck) -> &str| row.map(hash).unwrap_or_default().to_owned();
        let on = record.public;
        Fresh {
            texts: on && settings.texts && parts.text_hash != seen(|row| &row.text_hash),
            pictures: on
                && settings.pictures
                && parts.picture_hash != seen(|row| &row.picture_hash),
        }
    }

    fn any(&self) -> bool {
        self.texts || self.pictures
    }
}

fn mine(row: &AiCheck) -> Cond<AiCheck> {
    Cond::all().with(AiCheck::ID.eq(row.id)).with(AiCheck::STAMP.eq(row.stamp))
}

/// Vì sao chưa đọc được ảnh lúc này.
enum NotYet {
    /// Đang chờ quét virus.
    Scanning,
    Unreadable,
}

/// Lỗi của `files` mà thử lại cũng vậy: ảnh đó bỏ qua.
const GONE: [&str; 4] =
    ["files.file_not_found", "files.infected", "files.scan_failed", "files.file_withheld"];

/// Dấu của "đang chờ xem nội dung này, với các phần này đang bật".
fn queued(settings: &AiSettings, parts: &Parts<'_>) -> String {
    let on = (settings.texts, settings.pictures);
    sha256(&format!("{on:?} {} {}", parts.text_hash, parts.picture_hash))
}

/// Sau một dòng của hàng chờ thì sao.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    Next,
    /// Không gọi tiếp lúc này: hết lượt, bận, hay đã ngừng.
    Rest,
}

impl ModerationService {
    /// Hẹn AI xem những bản ghi trong `records` có thứ nó chưa xem. Không gọi AI. AI tắt thì không làm gì.
    pub(crate) async fn queue_for_ai(
        &self,
        tenant: &TenantContext,
        known: Known<'_>,
        records: &HashMap<Uuid, ContentRecord>,
        rows: &HashMap<Uuid, AiCheck>,
        from: From,
    ) -> Result<(), Error> {
        let Some(settings) = self.ai_settings(tenant).await? else { return Ok(()) };
        if !(settings.texts || settings.pictures) || super::prompt::groups(known)?.is_empty() {
            return Ok(());
        }
        // Chưa hỏi `files` ảnh nào công khai: nó trả lời từ bản sao có thể trễ, mà ở đây câu trả lời quyết việc xếp hàng. Ảnh vừa công khai xong đã
        // lưu bản ghi thì phải chờ tới lượt quét hằng ngày. Cứ xếp; lúc xem ([`look`](Self::look), sau [`SETTLE`]) mới hỏi, không có gì mới thì
        // không gọi AI. Lượt AI vừa xem xong thì đã hỏi rồi: hỏi lại như nó, không thì bản ghi có ảnh chưa công khai xếp hàng lại mãi.
        let mut asked = HashMap::new();
        let records = match from {
            From::Ai => {
                asked.clone_from(records);
                self.only_shown_pictures(tenant, &settings, &mut asked).await?;
                &asked
            }
            From::Save => records,
        };
        let (mut wanted, mut waiting) = (Vec::new(), false);
        for record in records.values().filter(|record| record.public) {
            let sent = known.outside(record);
            let parts = Parts::of(known, &sent)?;
            let row = rows.get(&record.id);
            let queued = queued(&settings, &parts);
            // Đã chờ đúng nội dung này rồi (hay AI đang xem nó): event lặp lại không đẩy lùi, không bỏ lượt gọi đang chạy, không xoá số lần hỏng.
            let waits = row.is_some_and(|row| row.due_at.is_some() && row.queued == queued);
            waiting |= waits;
            if !waits && Fresh::of(&settings, record, &parts, row).any() {
                wanted.push((row_id(known.kind.key(), record.id), record, queued));
            }
            crate::check::tokio_yield().await;
        }
        // Việc cũ còn chờ mà không có job nào (dòng vừa sang từ khách khác khi gộp, hay job đã mất): hẹn job cho nó.
        let idle = settings.job_at.is_none_or(|at| at + LOST <= Timestamp::now());
        if wanted.is_empty() && !(waiting && idle && settings.active()) {
            return Ok(());
        }
        // Cùng một thứ tự ở mọi bên, để hai lượt xếp hàng không khoá chéo nhau.
        wanted.sort_unstable_by_key(|(id, ..)| *id);
        let kind = known.kind.key();
        let at = Timestamp::now() + SETTLE;
        let transaction = tenant.db().begin_write().await?;
        // Khoá cài đặt TRƯỚC các dòng, như lệnh xoá: không khoá chéo nhau, và không xếp gì vào hàng chờ của một cài đặt vừa bị xoá.
        if lock(&transaction).await?.is_none_or(|now| !(now.texts || now.pictures)) {
            return transaction.rollback().await;
        }
        for (id, record, queued) in wanted {
            let row = AiCheck {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                org_id: record.org_id,
                kind: kind.to_owned(),
                record_id: record.id,
                text_hash: String::new(),
                picture_hash: String::new(),
                verdicts: "[]".to_owned(),
                due_at: Some(at),
                queued: queued.clone(),
                attempts: 0,
                failed: false,
                stamp: Uuid::now_v7(),
            };
            let stamp = row.stamp;
            let target = [AiCheck::TENANT_ID.key(), AiCheck::ID.key()];
            if transaction.insert(row).on_conflict_do_nothing(target).exec().await? == 1 {
                continue;
            }
            // Đổi `stamp` cả khi đã hẹn: bên đang gọi AI cho chữ cũ thấy ngay là câu trả lời của nó không dùng được nữa.
            let update = transaction.update::<AiCheck>().filter(AiCheck::ID.eq(id));
            let update = update.set(AiCheck::DUE_AT, Some(at)).set(AiCheck::STAMP, stamp);
            let update = update.set(AiCheck::ORG_ID, record.org_id).set(AiCheck::QUEUED, queued);
            update.set(AiCheck::ATTEMPTS, 0).set(AiCheck::FAILED, false).exec().await?;
        }
        plan(&self.jobs, &transaction, tenant, at).await?;
        transaction.commit().await
    }

    /// Ảnh mà file của nó chưa công khai thì không website nào hiện: bỏ dấu công khai của nó. Phần ảnh đang tắt thì không cần hỏi.
    async fn only_shown_pictures(
        &self,
        tenant: &TenantContext,
        settings: &AiSettings,
        records: &mut HashMap<Uuid, ContentRecord>,
    ) -> Result<(), Error> {
        if !settings.pictures {
            return Ok(());
        }
        let public = records.values().filter(|record| record.public);
        let ids = public.flat_map(|record| &record.pictures).filter(|picture| picture.public);
        let shown = self.public_now(tenant, ids.map(|picture| picture.file_id)).await?;
        let pictures = records.values_mut().flat_map(|record| &mut record.pictures);
        pictures.for_each(|picture| picture.public &= shown.contains(&picture.file_id));
        Ok(())
    }

    /// Những file ai cũng tải được LÚC NÀY, theo điều vừa ghi chứ không theo bản sao có thể trễ: câu trả lời quyết định có gửi ảnh ra ngoài không.
    async fn public_now(
        &self,
        tenant: &TenantContext,
        ids: impl Iterator<Item = Uuid>,
    ) -> Result<HashSet<Uuid>, Error> {
        let ids: Vec<Uuid> = ids.collect::<BTreeSet<_>>().into_iter().collect();
        let mut shown = HashSet::new();
        if let Some(files) = &self.ai.shown {
            for some in ids.chunks(FILES_PER_CALL) {
                shown.extend(files.public_now(tenant, some).await?);
            }
        }
        Ok(shown)
    }

    /// Bản ghi đã sang nút khác thì dòng của nó đi theo, cả khi AI đang tắt: lượt tách khách chọn dòng theo nút.
    pub(crate) async fn follow_moves(
        &self,
        tenant: &TenantContext,
        records: &HashMap<Uuid, ContentRecord>,
        rows: &HashMap<Uuid, AiCheck>,
    ) -> Result<(), Error> {
        let moved = records.values().filter_map(|record| {
            let row = rows.get(&record.id)?;
            (row.org_id != record.org_id).then_some((row.id, record.org_id))
        });
        let mut moved: Vec<(Uuid, Uuid)> = moved.collect();
        if moved.is_empty() {
            return Ok(());
        }
        moved.sort_unstable();
        let transaction = tenant.db().begin_write().await?;
        for (id, org) in moved {
            let update = transaction.update::<AiCheck>().filter(AiCheck::ID.eq(id));
            update.set(AiCheck::ORG_ID, org).exec().await?;
        }
        transaction.commit().await
    }

    /// Đi hết hàng chờ, tới khi hết việc, hết lượt, hay hết giờ của job này.
    pub(crate) async fn run_ai(&self, tenant: &TenantContext, at: i64) -> Result<(), Error> {
        let started = Instant::now();
        let planned = self.ai_settings(tenant).await?.and_then(|settings| settings.job_at);
        // Đã có lần hẹn khác thay lần này.
        if planned.is_none_or(|planned| planned.as_unix_micros() != at) {
            return Ok(());
        }
        let read = tenant.db().read_latest();
        'work: loop {
            let find = read.find::<AiCheck>();
            let find = find.filter(AiCheck::DUE_AT.lte(Some(Timestamp::now())));
            let due = find.order_desc(AiCheck::DUE_AT).limit(BATCH).all().await?;
            if due.is_empty() {
                break;
            }
            for row in due {
                if started.elapsed() > SLICE {
                    break 'work;
                }
                // Đọc lại mỗi lần: người ta có thể vừa tắt, hay đổi khoá.
                let settings = self.ai_settings(tenant).await?;
                let Some(settings) = settings.filter(AiSettings::active) else { break 'work };
                if self.look(tenant, &settings, row).await? == Then::Rest {
                    break 'work;
                }
            }
        }
        let transaction = tenant.db().begin_write().await?;
        let Some(settings) = lock(&transaction).await? else { return transaction.rollback().await };
        let update = transaction.update::<AiSettings>().filter(AiSettings::ID.eq(settings.id));
        update.set(AiSettings::JOB_AT, None).exec().await?;
        // Việc xếp vào trong lúc job chạy thấy đã có job nên không tự hẹn: hẹn thay cho nó.
        let next = transaction.find::<AiCheck>().filter(AiCheck::DUE_AT.is_not_null());
        let next =
            next.order_asc(AiCheck::DUE_AT).limit(1).select((AiCheck::DUE_AT,)).all().await?;
        if let Some((Some(at),)) = next.into_iter().next() {
            plan(&self.jobs, &transaction, tenant, at.max(Timestamp::now())).await?;
        }
        transaction.commit().await
    }

    /// Một dòng của hàng chờ: nhận nó, gọi AI nếu còn thứ chưa xem, ghi kết quả, rồi cập nhật mục cần xem lại.
    async fn look(
        &self,
        tenant: &TenantContext,
        settings: &AiSettings,
        row: AiCheck,
    ) -> Result<Then, Error> {
        let Some(known) = self.registry.kind(&row.kind) else {
            // Loại của module không còn cài.
            return self.drop_row(tenant, &row).await;
        };
        let Some(mut row) = self.claim(tenant, row).await? else { return Ok(Then::Next) };
        let mut records = match known.load(tenant, &[row.record_id]).await {
            // Gói của khách tạm không có module đó: giữ kết luận đã có, mai xem lại.
            Err(error) if is_not_enabled(&error) => {
                self.put_off(tenant, &row).await?;
                return Ok(Then::Next);
            }
            records => records?,
        };
        // Dấu của việc đang chờ tính trên mọi ảnh, như lúc xếp hàng ([`queue_for_ai`](Self::queue_for_ai)).
        let waiting = match records.get(&row.record_id) {
            Some(record) => queued(settings, &Parts::of(known, &known.outside(record))?),
            None => String::new(),
        };
        self.only_shown_pictures(tenant, settings, &mut records).await?;
        let Some(record) = records.get(&row.record_id) else {
            return self.drop_row(tenant, &row).await;
        };
        let sent = known.outside(record);
        let parts = Parts::of(known, &sent)?;
        let fresh = Fresh::of(settings, record, &parts, Some(&row));
        // Ghi lại đúng nội dung ĐANG xem, có thể mới hơn lúc xếp hàng: event so với nó. Không có gì phải xem thì để trống, như sau khi ghi kết quả,
        // để từ đây mọi thay đổi đều xếp hàng lại được.
        let reading = if fresh.any() { waiting } else { String::new() };
        if !self.reads(tenant, &row, reading).await? {
            return Ok(Then::Next);
        }
        if fresh.any() {
            let last = row.attempts + 1 >= TRIES;
            let images = if fresh.pictures {
                self.images(tenant, known, record, &parts, last).await
            } else {
                Ok(Vec::new())
            };
            let images = match images {
                Ok(images) => images,
                Err(NotYet::Scanning) => {
                    self.give_back(tenant, &row, Timestamp::now() + SCAN_WAIT).await?;
                    return Ok(Then::Next);
                }
                Err(NotYet::Unreadable) => {
                    self.try_later(tenant, &row, &fresh, &parts).await?;
                    return Ok(Then::Next);
                }
            };
            let texts = fresh.texts && parts.has_texts();
            let mut verdicts = Vec::new();
            // Phần đổi có thể là "không còn gì" (bỏ hết ảnh): ghi lại chứ không có gì để hỏi.
            if texts || !images.is_empty() {
                // Đọc ảnh có thể lâu: chủ ảnh vừa thôi công khai trong lúc đó thì không gửi. Trả dòng lại hàng chờ, lượt sau đọc bản ghi từ đầu và bỏ ảnh đó ra.
                let pictures = parts.pictures();
                let sent: Vec<Uuid> =
                    images.iter().filter_map(|(at, ..)| Some(pictures.get(*at)?.file_id)).collect();
                let public = self.public_now(tenant, sent.iter().copied()).await?;
                if sent.iter().any(|id| !public.contains(id)) {
                    self.give_back(tenant, &row, Timestamp::now()).await?;
                    return Ok(Then::Next);
                }
                let question = parts.question(known, texts, images, None);
                let asked = self.ask(tenant, settings, &question, CALL_TIMEOUT).await?;
                let read = match asked {
                    Asked::Limit => {
                        self.give_back(tenant, &row, Timestamp::now()).await?;
                        return Ok(Then::Rest);
                    }
                    // Vòng sau đọc lại cài đặt: tắt rồi thì dừng, không thì làm tiếp bằng cài đặt mới.
                    Asked::Changed => {
                        self.give_back(tenant, &row, Timestamp::now()).await?;
                        return Ok(Then::Next);
                    }
                    Asked::Answer(answer) => parts.read(&answer),
                    Asked::Failed(failure) => Err(failure),
                };
                match read {
                    Ok(found) => verdicts = found,
                    Err(failure) => {
                        return self.failed(tenant, settings, &row, &fresh, &parts, failure).await;
                    }
                }
                self.worked(tenant, settings).await?;
            }
            // Chỉ thay kết luận của phần vừa xem.
            let kept = row
                .verdicts()?
                .into_iter()
                .filter(|verdict| if verdict.picture { !fresh.pictures } else { !fresh.texts });
            verdicts.extend(kept);
            verdicts.sort_unstable();
            verdicts.dedup();
            row.verdicts = serde_json::to_string(&verdicts).map_err(Error::internal)?;
            fresh.remember(&mut row, &parts);
            row.org_id = record.org_id;
            // Ghi mà CHƯA bỏ khỏi hàng chờ: đứt ở đây thì lần sau thấy dấu băm đã khớp, chỉ cập nhật mục, không gọi AI nữa.
            if !self.save(tenant, &mut row).await? {
                return Ok(Then::Next);
            }
        }
        self.check_from(tenant, known, &[row.record_id], From::Ai).await?;
        // `check` vừa thấy chữ mới hơn thì đã đổi `stamp`: dòng ở lại hàng chờ.
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<AiCheck>().filter(mine(&row));
        let update = update.set(AiCheck::DUE_AT, None).set(AiCheck::ATTEMPTS, 0);
        update.set(AiCheck::FAILED, false).exec().await?;
        transaction.commit().await?;
        Ok(Then::Next)
    }

    /// `None`: bên khác vừa nhận, bản ghi vừa đổi, hay dòng vừa được hoãn ([`put_off`](Self::put_off)) sau khi đọc.
    async fn claim(
        &self,
        tenant: &TenantContext,
        mut row: AiCheck,
    ) -> Result<Option<AiCheck>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let stamp = Uuid::now_v7();
        let due = AiCheck::DUE_AT.lte(Some(Timestamp::now()));
        let update = transaction.update::<AiCheck>().filter(mine(&row)).filter(due);
        let held = Timestamp::now() + HOLD;
        let taken = update.set(AiCheck::DUE_AT, Some(held)).set(AiCheck::STAMP, stamp).exec();
        let taken = taken.await? == 1;
        transaction.commit().await?;
        row.stamp = stamp;
        Ok(taken.then_some(row))
    }

    /// Ghi nội dung đang được xem vào dòng đã nhận. `false`: dòng vừa bị bên khác đổi.
    async fn reads(
        &self,
        tenant: &TenantContext,
        row: &AiCheck,
        queued: String,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<AiCheck>().filter(mine(row));
        let written = update.set(AiCheck::QUEUED, queued).exec().await? == 1;
        transaction.commit().await?;
        Ok(written)
    }

    async fn drop_row(&self, tenant: &TenantContext, row: &AiCheck) -> Result<Then, Error> {
        let transaction = tenant.db().begin_write().await?;
        transaction.delete::<AiCheck>().filter(mine(row)).exec().await?;
        transaction.commit().await?;
        Ok(Then::Next)
    }

    /// Trả lại hàng chờ, tới lượt từ giờ `at`.
    async fn give_back(
        &self,
        tenant: &TenantContext,
        row: &AiCheck,
        at: Timestamp,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<AiCheck>().filter(mine(row));
        update.set(AiCheck::DUE_AT, Some(at)).exec().await?;
        transaction.commit().await
    }

    /// Module của `row` tạm không có trong gói: mọi dòng cùng loại đang đến lượt cũng chờ, bằng một câu, thay vì nhận rồi trả từng dòng.
    async fn put_off(&self, tenant: &TenantContext, row: &AiCheck) -> Result<(), Error> {
        let at = Timestamp::now() + AWAY;
        let due = AiCheck::DUE_AT.lte(Some(Timestamp::now()));
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<AiCheck>().filter(mine(row));
        update.set(AiCheck::DUE_AT, Some(at)).exec().await?;
        let update = transaction.update::<AiCheck>();
        let update = update.filter(AiCheck::KIND.eq(row.kind.clone())).filter(due);
        update.set(AiCheck::DUE_AT, Some(at)).exec().await?;
        transaction.commit().await
    }

    /// Ghi kết quả, với `stamp` mới. `false`: bản ghi vừa đổi, kết quả này về chữ cũ.
    async fn save(&self, tenant: &TenantContext, row: &mut AiCheck) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let stamp = Uuid::now_v7();
        let update = transaction.update::<AiCheck>().filter(mine(row));
        let update = update
            .set(AiCheck::TEXT_HASH, row.text_hash.clone())
            .set(AiCheck::PICTURE_HASH, row.picture_hash.clone())
            .set(AiCheck::VERDICTS, row.verdicts.clone())
            .set(AiCheck::ORG_ID, row.org_id)
            .set(AiCheck::DUE_AT, Some(Timestamp::now()))
            .set(AiCheck::QUEUED, String::new())
            .set(AiCheck::STAMP, stamp);
        let written = update.exec().await? == 1;
        transaction.commit().await?;
        row.stamp = stamp;
        Ok(written)
    }

    /// Lượt gọi không ra kết quả: ai chịu, chờ bao lâu.
    async fn failed(
        &self,
        tenant: &TenantContext,
        settings: &AiSettings,
        row: &AiCheck,
        fresh: &Fresh,
        parts: &Parts<'_>,
        failure: Failure,
    ) -> Result<Then, Error> {
        match failure {
            // `ask` đã ngừng; dòng chờ tới khi có người sửa.
            Failure::Halt(_) => {
                self.give_back(tenant, row, Timestamp::now()).await?;
                Ok(Then::Rest)
            }
            Failure::Busy(wait) => {
                self.give_back(tenant, row, Timestamp::now()).await?;
                self.pause(tenant, settings, wait).await?;
                Ok(Then::Rest)
            }
            Failure::Slow => {
                self.try_later(tenant, row, fresh, parts).await?;
                self.pause(tenant, settings, None).await?;
                Ok(Then::Rest)
            }
            Failure::Broken => {
                self.try_later(tenant, row, fresh, parts).await?;
                let transaction = tenant.db().begin_write().await?;
                let update = transaction.update::<AiSettings>().filter(same_settings(settings));
                let more = AiSettings::BROKEN_COUNT.expr() + Expr::value(1);
                update.set_expr(AiSettings::BROKEN_COUNT, more).exec().await?;
                transaction.commit().await?;
                if settings.broken_count + 1 >= BROKEN_MAX {
                    self.halt(tenant, settings, Halt::Refused).await?;
                    return Ok(Then::Rest);
                }
                Ok(Then::Next)
            }
        }
    }

    /// Bản ghi này có vẻ là thứ làm hỏng: thử lại sau, và sau [`TRIES`] lần thì thôi cho tới khi nó đổi.
    async fn try_later(
        &self,
        tenant: &TenantContext,
        row: &AiCheck,
        fresh: &Fresh,
        parts: &Parts<'_>,
    ) -> Result<(), Error> {
        let attempts = row.attempts + 1;
        let over = attempts >= TRIES;
        let mut after = row.clone();
        if over {
            fresh.remember(&mut after, parts);
        }
        let later = Timestamp::now() + Span::from_hours(i64::from(attempts));
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<AiCheck>().filter(mine(row));
        let update = update
            .set(AiCheck::TEXT_HASH, after.text_hash)
            .set(AiCheck::PICTURE_HASH, after.picture_hash)
            .set(AiCheck::ATTEMPTS, attempts)
            .set(AiCheck::FAILED, over)
            .set(AiCheck::DUE_AT, (!over).then_some(later));
        update.exec().await?;
        transaction.commit().await
    }

    /// Nhà cung cấp bận: cả khách chờ, mỗi lần liên tiếp lâu gấp đôi, nhiều nhất một giờ.
    async fn pause(
        &self,
        tenant: &TenantContext,
        settings: &AiSettings,
        wait: Option<u64>,
    ) -> Result<(), Error> {
        let doubling = 60_i64 << settings.busy_count.clamp(0, 6);
        let asked = wait.and_then(|wait| i64::try_from(wait).ok()).unwrap_or(0);
        let seconds = doubling.max(asked).min(PAUSE_MAX_SECONDS);
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<AiSettings>().filter(same_settings(settings));
        let until = Timestamp::now() + Span::from_secs(seconds);
        let more = AiSettings::BUSY_COUNT.expr() + Expr::value(1);
        let update = update.set(AiSettings::PAUSED_UNTIL, Some(until));
        update.set_expr(AiSettings::BUSY_COUNT, more).exec().await?;
        transaction.commit().await
    }

    /// Có câu trả lời dùng được: các lần hỏng trước không tính nữa.
    async fn worked(&self, tenant: &TenantContext, settings: &AiSettings) -> Result<(), Error> {
        if settings.busy_count == 0 && settings.broken_count == 0 {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        let update = transaction.update::<AiSettings>().filter(same_settings(settings));
        let update = update.set(AiSettings::BUSY_COUNT, 0).set(AiSettings::BROKEN_COUNT, 0);
        update.set(AiSettings::PAUSED_UNTIL, None).exec().await?;
        transaction.commit().await
    }

    /// Nội dung các ảnh, qua đường công khai của `files`: chỉ file đang gắn vào đúng bản ghi này. Ảnh không còn, bị chặn, quá lớn hay lạ kiểu
    /// thì bỏ qua: thiếu một ảnh còn hơn không quét gì. Lỗi khác (kho file đang hỏng) thì quay lại sau, không coi là đã xem;
    /// lần thử cuối (`last`) thì cũng bỏ qua, để một file hỏng không làm phần chữ của bản ghi không bao giờ được xem.
    async fn images(
        &self,
        tenant: &TenantContext,
        known: Known<'_>,
        record: &ContentRecord,
        parts: &Parts<'_>,
        last: bool,
    ) -> Result<Vec<(usize, String, Vec<u8>)>, NotYet> {
        let Some(files) = &self.ai.files else { return Ok(Vec::new()) };
        let mut images = Vec::new();
        for (at, picture) in parts.pictures().iter().enumerate() {
            let holder = picture.held_by.unwrap_or(known.kind.key());
            let opened = async {
                let key = RecordKey::new(holder, record.id)?;
                let file = files.open(tenant, &key, picture.file_id).await?;
                let kind = file.info.content_type.clone();
                let limit = u64::try_from(PICTURE_MAX).map_err(Error::internal)?;
                if file.info.size > limit || !PICTURE_TYPES.contains(&kind.as_str()) {
                    return Ok(None);
                }
                let (mut content, mut bytes) = (file.content, Vec::new());
                while let Some(chunk) = content.next().await {
                    bytes.extend_from_slice(&chunk?);
                    if bytes.len() > PICTURE_MAX {
                        return Ok(None);
                    }
                }
                Ok::<_, Error>(Some((at, kind, bytes)))
            };
            match opened.await {
                Ok(image) => images.extend(image),
                Err(error) if error.code() == "files.scan_pending" => {
                    return Err(NotYet::Scanning);
                }
                Err(error) => {
                    tracing::info!(
                        code = error.code(),
                        "a picture could not be read for the AI check"
                    );
                    if !last && !GONE.contains(&error.code()) {
                        return Err(NotYet::Unreadable);
                    }
                }
            }
        }
        Ok(images)
    }

    /// Bỏ dòng AI của bản ghi không còn, trong lượt quét lại: dấu băm không được sống lâu hơn bản ghi. Một lô sau `after`; trả dòng cuối đã xem,
    /// `None`: hết.
    pub(crate) async fn forget_gone(
        &self,
        tenant: &TenantContext,
        known: Known<'_>,
        after: Uuid,
        limit: u64,
    ) -> Result<Option<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<AiCheck>();
        let find = find.filter(AiCheck::KIND.eq(known.kind.key().to_owned()));
        let find = find.filter(AiCheck::ID.gt(after)).order_asc(AiCheck::ID).limit(limit);
        let mut rows = find.all().await?;
        let Some(last) = rows.last().map(|row| row.id) else { return Ok(None) };
        let ids: Vec<Uuid> = rows.iter().map(|row| row.record_id).collect();
        let there = known.load(tenant, &ids).await?;
        rows.retain(|row| !there.contains_key(&row.record_id));
        if !rows.is_empty() {
            let transaction = tenant.db().begin_write().await?;
            for row in &rows {
                transaction.delete::<AiCheck>().filter(mine(row)).exec().await?;
            }
            transaction.commit().await?;
            // Bản ghi có thể vừa ra khỏi thùng rác giữa lúc nạp và lúc xoá: xét lại, như `close_gone`.
            let ids: Vec<Uuid> = rows.iter().map(|row| row.record_id).collect();
            self.check(tenant, known, &ids).await?;
        }
        Ok(Some(last))
    }
}

impl Fresh {
    /// Phần này đã được xem (hay đã thôi thử): ghi dấu băm của nó vào dòng.
    fn remember(&self, row: &mut AiCheck, parts: &Parts<'_>) {
        if self.texts {
            row.text_hash.clone_from(&parts.text_hash);
        }
        if self.pictures {
            row.picture_hash.clone_from(&parts.picture_hash);
        }
    }
}

pub(crate) struct ScanHandler(pub Arc<ModerationService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ScanHandler {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job.tenant.as_ref();
        let tenant = tenant.ok_or_else(|| Error::internal("an AI check needs its tenant"))?;
        let work: AiScan = serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.run_ai(tenant, work.at).await
    }

    // Hết lượt thử (database lỗi lâu): hẹn lại sau một giờ, để hàng chờ không nằm đó tới lần lưu tới.
    async fn gave_up(&self, job: &JobContext, _: &str) {
        let Some(tenant) = &job.tenant else { return };
        let again = async {
            let transaction = tenant.db().begin_write().await?;
            let update =
                transaction.update::<AiSettings>().filter(AiSettings::JOB_AT.is_not_null());
            update.set(AiSettings::JOB_AT, None).exec().await?;
            plan(&self.0.jobs, &transaction, tenant, Timestamp::now() + LOST).await?;
            transaction.commit().await
        };
        if let Err(error) = again.await {
            tracing::error!(code = error.code(), "the next AI check could not be planned");
        }
    }
}
