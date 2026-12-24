//! Gửi một đợt: job [`RunCampaign`].
//!
//! 1. **Lập người nhận:** mỗi người đang nhận danh sách lúc bắt đầu được một dòng giao thư. Khoá duy nhất (đợt, người) nên job
//!    chạy lại không thêm được dòng thứ hai.
//! 2. **Từng thư một**, mỗi thư một transaction ngắn ([`NewsletterService::send_one`]): khoá đợt gửi (đã tạm dừng / huỷ thì thôi), khoá
//!    người nhận, KIỂM LẠI đăng ký và danh sách không gửi, đếm số thư 24 giờ qua, rồi xếp thư cho module `mail` (`Mailer::send_in`) và
//!    ghi "đã gửi", CÙNG transaction đó: máy chủ chết lúc nào cũng không mất thư, không gửi hai lần, và người vừa từ chối hay đợt vừa
//!    bị dừng thì không có thư nào lọt qua giữa lúc kiểm và lúc xếp.
//!
//! **Trần 3 thư / địa chỉ / 24 giờ** (NĐ 91/2020/NĐ-CP Điều 13 khoản 5) đếm trên bảng giao thư, sau khi khoá theo địa chỉ
//! (`lock_key`): hai đợt gửi chạy cùng lúc không cùng thấy còn suất. Quá trần thì HOÃN thư đó tới khi thư cũ nhất ra khỏi cửa sổ.
//!
//! **Hỏi lại ngay trước khi thư ra** ([`Wanted`]): thư đã xếp hàng mà người nhận vừa từ chối, rút đồng ý, hay đợt vừa bị huỷ thì module
//! `mail` không gửi (NĐ 91/2020/NĐ-CP Điều 13 khoản 4: từ chối thì phải dừng ngay), dù nó chờ vì vượt mức hay vì máy chủ thư hỏng.
//!
//! **Nhịp trao** ([`NewsletterService::pace`]) thấp hơn mức gửi mà `mail` đang áp cho khách, để thư chờ Ở ĐÂY: chờ ở đây thì đợt tạm dừng là
//! dừng thật, trần 24 giờ khớp giờ thư ra, và hàng đợi của `mail` còn chỗ cho thư khác. Thư đã trao rồi mới tạm dừng thì vẫn ra: bỏ nó là
//! người đó không bao giờ nhận được đợt này.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{PrincipalSnapshot, Rights};
use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantKey, TenantTx, min};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobRegistration};
use autoxide_kernel::mail::{MailRate, MailRecheck};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{TenantContext, link_token};
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::address::{AddressKeys, Hashes, mail_token};
use super::campaigns::sender_incomplete;
use super::compose;
use super::entity::campaign_status::{CANCELED, DONE, FAILED, PAUSED, SCHEDULED, SENDING};
use super::entity::{
    Blocked, Campaign, Delivery, List, SUBSCRIBED, Subscriber, Subscription, delivery_status,
};
use super::events;
use super::rules::{owner_deleted, run_failed};
use super::scope;
use super::service::{NewsletterService, lock_subscribers};
use super::settings::{ADS_PER_DAY, ADS_WINDOW, Sender};
use crate::mail::try_send_in;
use crate::permissions::NEWSLETTER_SEND;

/// Số người lập dòng giao thư mỗi transaction.
const AUDIENCE_BATCH: usize = 500;
/// Số thư mỗi lượt job; hết thì xếp lượt sau, để job của việc khác chen được.
const MAILS_PER_RUN: usize = 200;
/// Số thư trao giữa hai lần đếm lại nhịp.
const PACE_STEP: usize = 10;
const MAX_ATTEMPTS: i32 = 5;

/// Đầu `dedupe_key` của thư quảng cáo; phần sau là ID dòng giao thư (`bounces.rs` đọc lại).
pub(crate) const DELIVERY_KEY: &str = "engage.newsletter_delivery:";

/// Chạy lượt `run` của đợt gửi `campaign_id`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RunCampaign {
    pub campaign_id: Uuid,
    pub run: i32,
}

impl Job for RunCampaign {
    const KIND: &'static str = "engage.run_newsletter_campaign";
}

/// Kết quả gửi một thư.
enum Sent {
    /// Đã vào hàng đợi của module `mail`.
    Yes,
    /// Không gửi thư này bây giờ (đã bỏ qua, hoãn, hay lượt khác vừa gửi).
    No,
    /// Đợt gửi không còn ở lượt này.
    Stopped,
}

/// Nhịp trao thư lúc này.
enum Pacing {
    /// Trao được chừng này thư nữa (ít nhất một) rồi hỏi lại.
    Room(usize),
    /// Hết suất tới lúc này.
    Full(Timestamp),
}

/// Thứ dùng chung cho mọi thư trong một lượt.
struct Batch {
    campaign: Campaign,
    list: List,
    sender: Sender,
    keys: AddressKeys,
    /// Khoá mục đích trong module `privacy`, khi khách nối bản tin với nó.
    purpose: Option<String>,
}

impl NewsletterService {
    /// Một lượt của đợt gửi. Lượt cũ (đợt đã tạm dừng, huỷ, sửa, hẹn lại) thì không làm gì.
    pub(crate) async fn run_campaign(
        &self,
        tenant: &TenantContext,
        input: &RunCampaign,
    ) -> Result<(), Error> {
        let Some(campaign) = self.current(tenant, input).await? else { return Ok(()) };
        if campaign.status == SCHEDULED {
            if let Err(error) = self.start_scheduled(tenant, &campaign).await {
                // Lỗi của người / dữ liệu (mất quyền, thiếu thông tin người gửi): chạy lại cũng vậy, nên ghi vào đợt gửi.
                let status = error.kind().status();
                if !(400..500).contains(&status) || status == 429 {
                    return Err(error);
                }
                return self.stop(tenant, input, FAILED, error.code()).await;
            }
            // Đợt vừa thành `sending`: đọc lại.
            return self.run_sending(tenant, input).await;
        }
        self.run_sending(tenant, input).await
    }

    async fn run_sending(&self, tenant: &TenantContext, input: &RunCampaign) -> Result<(), Error> {
        while !self.add_audience(tenant, input).await? {}
        let Some(campaign) = self.current(tenant, input).await? else { return Ok(()) };
        if campaign.status != SENDING {
            return Ok(());
        }
        let read = tenant.db().read_latest();
        let list = read.find::<List>().filter(List::ID.eq(campaign.list_id)).one().await?;
        let list = list.ok_or_else(|| {
            Error::internal(format!("newsletter campaign {} has no list", campaign.id))
        })?;
        // Khách bỏ thông tin người gửi giữa chừng: dừng lại, không gửi thư thiếu chân.
        let sender = match self.settings.sender(tenant).await? {
            Ok(sender) => sender,
            Err(missing) => {
                let code = sender_incomplete(&missing);
                return self.stop(tenant, input, PAUSED, code.code()).await;
            }
        };
        let purpose = match self.purpose(tenant).await {
            Ok(purpose) => purpose.map(|purpose| purpose.key),
            Err(error) if error.kind() == ErrorKind::Conflict => {
                return self.stop(tenant, input, PAUSED, error.code()).await;
            }
            Err(error) => return Err(error),
        };
        let keys = AddressKeys::load(&self.secret, tenant).await?;
        let batch = Batch { campaign, list, sender, keys, purpose };
        let mut room = 0;
        for id in self.due(tenant, input.campaign_id).await? {
            if room == 0 {
                room = match self.pace(tenant).await? {
                    Pacing::Room(room) => room,
                    Pacing::Full(until) => {
                        return self.finish_or_continue(tenant, input, Some(until)).await;
                    }
                };
            }
            match self.send_one(tenant, input, &batch, id).await? {
                Sent::Yes => room -= 1,
                Sent::No => {}
                Sent::Stopped => return Ok(()),
            }
        }
        self.finish_or_continue(tenant, input, None).await
    }

    /// Còn trao được mấy thư ngay bây giờ, chung cho mọi đợt của khách; hết suất: lúc có lại.
    ///
    /// Cửa sổ TRƯỢT, đếm từ bảng giao thư. Không dùng khung cố định: module `mail` mở khung của nó từ thư đầu tiên chứ không theo giờ tròn, nên
    /// một khung của `mail` có thể chứa gần hai khung của ta, vượt mức và dồn hàng đợi. Mỗi lần cấp tối đa [`PACE_STEP`] thư rồi đếm lại: vài đợt
    /// chạy cùng lúc chỉ lố chừng đó.
    async fn pace(&self, tenant: &TenantContext) -> Result<Pacing, Error> {
        let now = Timestamp::now();
        // Đọc lại mỗi lần: mức theo gói dịch vụ và cài đặt của khách, đổi lúc nào cũng được.
        let MailRate { per_minute, per_hour, .. } = self.mailer.rate(tenant).await?;
        let windows = [
            (limit(self.pace.per_minute, per_minute), Duration::from_mins(1)),
            (limit(self.pace.per_hour, per_hour), Duration::from_hours(1)),
        ];
        let (mut room, mut wait_until) = (PACE_STEP, None);
        for (limit, window) in windows {
            let Some(limit) = limit else { continue };
            if limit == 0 {
                // Khách đang bị giữ mọi thư: hỏi lại sau.
                wait_until = wait_until.max(now.checked_add(window));
                continue;
            }
            let since = before(now, window)?;
            let read = tenant.db().read_latest();
            let handed = || read.find::<Delivery>().filter(Delivery::SENT_AT.gt(Some(since)));
            let left = i64::from(limit) - handed().count().await?;
            if left > 0 {
                room = room.min(usize::try_from(left).unwrap_or(PACE_STEP));
                continue;
            }
            // Chờ tới khi đủ chỗ cho một nhóm, không thức dậy vì từng thư một: thư thứ `limit − nhóm + 1`, đếm từ mới nhất, ra khỏi
            // cửa sổ.
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let recent: Vec<(Option<Timestamp>,)> = handed()
                .order_desc(Delivery::SENT_AT)
                .limit((limit - PACE_STEP.min(limit) + 1) as u64)
                .select((Delivery::SENT_AT,))
                .all()
                .await?;
            let oldest = recent.last().and_then(|(at,)| *at).unwrap_or(now);
            wait_until = wait_until.max(oldest.checked_add(window));
        }
        Ok(wait_until.map_or(Pacing::Room(room), Pacing::Full))
    }

    /// Đợt gửi nếu còn ở đúng lượt của job.
    async fn current(
        &self,
        tenant: &TenantContext,
        input: &RunCampaign,
    ) -> Result<Option<Campaign>, Error> {
        tenant
            .db()
            .read_latest()
            .find::<Campaign>()
            .filter(Campaign::ID.eq(input.campaign_id))
            .filter(Campaign::RUN.eq(input.run))
            .filter(Campaign::STATUS.is_in([SCHEDULED.to_owned(), SENDING.to_owned()]))
            .one()
            .await
    }

    /// Đến giờ hẹn: kiểm lại người hẹn còn được gửi không, thông tin người gửi còn đủ không, rồi bắt đầu.
    async fn start_scheduled(
        &self,
        tenant: &TenantContext,
        campaign: &Campaign,
    ) -> Result<(), Error> {
        let requested_by = campaign.requested_by.as_deref().ok_or_else(owner_deleted)?;
        let snapshot: PrincipalSnapshot =
            serde_json::from_str(requested_by).map_err(Error::internal)?;
        // `Standing`: người hẹn đăng xuất hay hết giờ làm thì thư vẫn đi; mất quyền, bị khoá, key bị thu hồi thì không.
        let needs = [NEWSLETTER_SEND.as_ref()];
        let principal = snapshot.recheck(tenant, &self.recheck, Rights::Standing, &needs).await?;
        if let Err(missing) = self.settings.sender(tenant).await? {
            return Err(sender_incomplete(&missing));
        }
        self.purpose(tenant).await?;
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let target = scope::target(campaign.org_id);
        principal.require_write_at(&transaction, &NEWSLETTER_SEND, target).await?;
        let started = transaction
            .update::<Campaign>()
            .set(Campaign::STATUS, SENDING.to_owned())
            .set(Campaign::STARTED_AT, Some(now))
            .set(Campaign::REQUESTED_BY, None)
            .set(Campaign::UPDATED_AT, now)
            .filter(Campaign::ID.eq(campaign.id))
            .filter(Campaign::RUN.eq(campaign.run))
            .filter(Campaign::STATUS.eq(SCHEDULED.to_owned()))
            .exec()
            .await?;
        if started > 0 {
            let by = Actor::from(&principal);
            self.record_campaign(&transaction, tenant, by, campaign, SENDING).await?;
        }
        transaction.commit().await
    }

    /// Lập dòng giao thư cho nhóm người nhận kế tiếp. `true`: đã đủ mọi người (hay đợt không còn chạy).
    async fn add_audience(
        &self,
        tenant: &TenantContext,
        input: &RunCampaign,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let campaign = transaction
            .find::<Campaign>()
            .filter(Campaign::ID.eq(input.campaign_id))
            .filter(Campaign::RUN.eq(input.run))
            .filter(Campaign::STATUS.eq(SENDING.to_owned()))
            .for_update()
            .one()
            .await?;
        let Some(campaign) = campaign.filter(|campaign| !campaign.audience_ready) else {
            return Ok(true);
        };
        let now = Timestamp::now();
        let started_at = campaign.started_at.unwrap_or(now);
        let mut find = transaction
            .find::<Subscription>()
            .filter(Subscription::LIST_ID.eq(campaign.list_id))
            .filter(Subscription::STATUS.eq(SUBSCRIBED.to_owned()))
            .filter(Subscription::CONFIRMED_AT.lte(Some(started_at)));
        if let Some(after) = campaign.audience_after {
            find = find.filter(Subscription::SUBSCRIBER_ID.gt(after));
        }
        let readers =
            find.order_asc(Subscription::SUBSCRIBER_ID).limit(AUDIENCE_BATCH as u64).all().await?;
        let ready = readers.len() < AUDIENCE_BATCH;
        let last = readers.last().map(|row| row.subscriber_id).or(campaign.audience_after);
        let hashes: Vec<(Uuid, String)> = transaction
            .find::<Subscriber>()
            .filter(Subscriber::ID.is_in(readers.iter().map(|row| row.subscriber_id)))
            .select((Subscriber::ID, Subscriber::EMAIL_HASH))
            .all()
            .await?;
        let mut hashes: HashMap<Uuid, String> = hashes.into_iter().collect();
        let rows = readers.into_iter().filter_map(|reader| {
            Some(Delivery {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: campaign.org_id,
                campaign_id: campaign.id,
                list_id: campaign.list_id,
                subscription_id: reader.id,
                subscriber_id: Some(reader.subscriber_id),
                email_hash: hashes.remove(&reader.subscriber_id)?,
                status: delivery_status::PENDING.to_owned(),
                token_hash: None,
                reason: None,
                due_at: now,
                sent_at: None,
                created_at: now,
            })
        });
        transaction
            .insert_many(rows)
            .on_conflict_do_nothing([
                Delivery::TENANT_ID.key(),
                Delivery::CAMPAIGN_ID.key(),
                Delivery::SUBSCRIBER_ID.key(),
            ])
            .exec()
            .await?;
        transaction
            .update::<Campaign>()
            .set(Campaign::AUDIENCE_AFTER, last)
            .set(Campaign::AUDIENCE_READY, ready)
            .filter(Campaign::ID.eq(campaign.id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(ready)
    }

    /// Các thư tới lượt: đang chờ và đến hạn.
    async fn due(&self, tenant: &TenantContext, campaign_id: Uuid) -> Result<Vec<Uuid>, Error> {
        let found: Vec<(Uuid,)> = tenant
            .db()
            .read_latest()
            .find::<Delivery>()
            .filter(Delivery::CAMPAIGN_ID.eq(campaign_id))
            .filter(Delivery::STATUS.eq(delivery_status::PENDING.to_owned()))
            .filter(Delivery::DUE_AT.lte(Timestamp::now()))
            .order_asc(Delivery::DUE_AT)
            .order_asc(Delivery::ID)
            .limit(MAILS_PER_RUN as u64)
            .select((Delivery::ID,))
            .all()
            .await?;
        Ok(found.into_iter().map(|(id,)| id).collect())
    }

    /// Kiểm lại mọi điều kiện rồi gửi thư `id`, một transaction. Thứ tự khoá: đợt gửi → người nhận → dòng giao thư → địa chỉ; xoá dữ
    /// liệu cũng khoá người trước dòng giao thư nên không kẹt nhau.
    async fn send_one(
        &self,
        tenant: &TenantContext,
        input: &RunCampaign,
        batch: &Batch,
        id: Uuid,
    ) -> Result<Sent, Error> {
        // Sổ đồng ý chung là dữ liệu của module khác: hỏi ngay trước transaction, không hỏi được bên trong.
        let agreed = self.has_consent(tenant, batch, id).await?;
        let raw = mail_token(&self.secret, tenant, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let running = transaction
            .find::<Campaign>()
            .filter(Campaign::ID.eq(input.campaign_id))
            .filter(Campaign::RUN.eq(input.run))
            .filter(Campaign::STATUS.eq(SENDING.to_owned()))
            .for_share()
            .one()
            .await?;
        if running.is_none() {
            return Ok(Sent::Stopped);
        }
        let row = transaction.find::<Delivery>().filter(Delivery::ID.eq(id)).one().await?;
        let person = match row.and_then(|row| row.subscriber_id) {
            Some(subscriber) => {
                lock_subscribers(&transaction, [subscriber]).await?.into_iter().next()
            }
            None => None,
        };
        let row =
            transaction.find::<Delivery>().filter(Delivery::ID.eq(id)).for_update().one().await?;
        let now = Timestamp::now();
        // Đọc lại sau khi khoá: lượt khác có thể vừa gửi hay vừa hoãn nó.
        let due = |row: &Delivery| row.status == delivery_status::PENDING && row.due_at <= now;
        let Some(row) = row.filter(due) else { return Ok(Sent::No) };
        let Some(person) = person else {
            return self.close(transaction, &row, delivery_status::SKIPPED, "erased").await;
        };
        let hashes = batch.keys.hash(&person.email)?;
        let mut refusal =
            refusal_of(&transaction, &batch.campaign, &person, &hashes, batch.purpose.is_some())
                .await?;
        if !agreed {
            refusal = refusal.or(Some("no_consent"));
        }
        if let Some(reason) = refusal {
            return self.close(transaction, &row, delivery_status::SKIPPED, reason).await;
        }
        let key = format!("engage.newsletter.address:{}", hashes.current);
        transaction.lock_key(&key).await?;
        if let Some(free_at) = next_free_slot(&transaction, &hashes, id, now).await? {
            transaction
                .update::<Delivery>()
                .set(Delivery::DUE_AT, free_at)
                .set(Delivery::REASON, Some("daily_limit".to_owned()))
                .filter(Delivery::ID.eq(id))
                .exec()
                .await?;
            transaction.commit().await?;
            return Ok(Sent::No);
        }
        let mail = compose::campaign_mail(
            &self.translations,
            &batch.campaign,
            &batch.list,
            &batch.sender,
            &person.email,
            &link_token(tenant, &raw),
        )
        .dedupe_key(format!("{DELIVERY_KEY}{id}"))
        .recheck();
        // Địa chỉ của một tài khoản: xoá tài khoản thì nhật ký thư của core cũng bỏ dòng này.
        let mail = match person.user_id {
            Some(user) => mail.to_user(user),
            None => mail,
        };
        if !try_send_in(&self.mailer, &transaction, tenant, mail).await? {
            // Địa chỉ này không gửi được: thư khác vẫn đi.
            return self.close(transaction, &row, delivery_status::FAILED, "refused").await;
        }
        transaction
            .update::<Delivery>()
            .set(Delivery::STATUS, delivery_status::SENT.to_owned())
            .set(Delivery::TOKEN_HASH, Some(sha256(&raw)))
            .set(Delivery::EMAIL_HASH, hashes.current)
            .set(Delivery::REASON, None)
            .set(Delivery::SENT_AT, Some(now))
            .filter(Delivery::ID.eq(id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(Sent::Yes)
    }

    /// Người nhận thư `id` có đồng ý trong sổ chung của module `privacy` không; khách không nối mục đích nào thì luôn có.
    async fn has_consent(
        &self,
        tenant: &TenantContext,
        batch: &Batch,
        id: Uuid,
    ) -> Result<bool, Error> {
        let Some(purpose) = &batch.purpose else { return Ok(true) };
        let read = tenant.db().read_latest();
        let row = read.find::<Delivery>().filter(Delivery::ID.eq(id)).one().await?;
        let person = match row.and_then(|row| row.subscriber_id) {
            Some(person) => {
                read.find::<Subscriber>().filter(Subscriber::ID.eq(person)).one().await?
            }
            None => None,
        };
        match person {
            Some(person) => self.may_receive(tenant, purpose, &person.email).await,
            // Dữ liệu vừa được xoá: transaction gửi thấy và bỏ thư.
            None => Ok(true),
        }
    }

    /// Kết thúc thư `row` mà không gửi, vì `reason`.
    async fn close(
        &self,
        transaction: TenantTx,
        row: &Delivery,
        status: &str,
        reason: &str,
    ) -> Result<Sent, Error> {
        transaction
            .update::<Delivery>()
            .set(Delivery::STATUS, status.to_owned())
            .set(Delivery::REASON, Some(reason.to_owned()))
            .filter(Delivery::ID.eq(row.id))
            .exec()
            .await?;
        transaction.commit().await?;
        Ok(Sent::No)
    }

    /// Hết thư tới lượt: xong đợt, hay xếp lượt sau (ngay, hoặc khi thư hoãn sớm nhất tới hạn; không sớm hơn `not_before`).
    async fn finish_or_continue(
        &self,
        tenant: &TenantContext,
        input: &RunCampaign,
        not_before: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let campaign = transaction
            .find::<Campaign>()
            .filter(Campaign::ID.eq(input.campaign_id))
            .filter(Campaign::RUN.eq(input.run))
            .filter(Campaign::STATUS.eq(SENDING.to_owned()))
            .for_update()
            .one()
            .await?;
        let Some(campaign) = campaign else { return Ok(()) };
        let left: Vec<(Option<Timestamp>,)> = transaction
            .find::<Delivery>()
            .filter(Delivery::CAMPAIGN_ID.eq(campaign.id))
            .filter(Delivery::STATUS.eq(delivery_status::PENDING.to_owned()))
            .select((min(Delivery::DUE_AT),))
            .all()
            .await?;
        let now = Timestamp::now();
        let next = left.first().and_then(|(due_at,)| *due_at);
        match next {
            Some(at) => {
                let options = EnqueueOptions::default().run_at(at.max(not_before.unwrap_or(now)));
                let options = options.max_attempts(MAX_ATTEMPTS);
                self.jobs.enqueue(&transaction, tenant, input, options).await?;
            }
            None => {
                transaction
                    .update::<Campaign>()
                    .set(Campaign::STATUS, DONE.to_owned())
                    .set(Campaign::FINISHED_AT, Some(now))
                    .set(Campaign::UPDATED_AT, now)
                    .filter(Campaign::ID.eq(campaign.id))
                    .exec()
                    .await?;
                let by = Actor::system();
                self.record_campaign(&transaction, tenant, by, &campaign, DONE).await?;
            }
        }
        transaction.commit().await
    }

    /// Dừng đợt gửi ở trạng thái `status` vì `code`, nếu nó còn ở lượt của job.
    pub(crate) async fn stop(
        &self,
        tenant: &TenantContext,
        input: &RunCampaign,
        status: &str,
        code: &str,
    ) -> Result<(), Error> {
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let stopped = transaction
            .update::<Campaign>()
            .set(Campaign::STATUS, status.to_owned())
            .set(Campaign::ERROR_CODE, Some(code.to_owned()))
            .set(Campaign::REQUESTED_BY, None)
            .set(Campaign::UPDATED_AT, now)
            .filter(Campaign::ID.eq(input.campaign_id))
            .filter(Campaign::RUN.eq(input.run))
            .filter(Campaign::STATUS.is_in([SCHEDULED.to_owned(), SENDING.to_owned()]))
            .returning()
            .await?;
        for campaign in &stopped {
            let by = Actor::system();
            self.record_campaign(&transaction, tenant, by, campaign, status).await?;
            tracing::warn!(campaign_id = %campaign.id, status, code, "newsletter campaign stopped");
        }
        transaction.commit().await
    }

    /// Xếp lượt hiện tại của `campaign`, chạy từ `at`.
    pub(crate) async fn queue_run(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        campaign: &Campaign,
        at: Option<Timestamp>,
    ) -> Result<(), Error> {
        let mut options = EnqueueOptions::default().max_attempts(MAX_ATTEMPTS);
        if let Some(at) = at {
            options = options.run_at(at);
        }
        let job = RunCampaign { campaign_id: campaign.id, run: campaign.run };
        self.jobs.enqueue(transaction, tenant, &job, options).await?;
        Ok(())
    }

    /// Event "đợt gửi đổi sang `status`".
    pub(crate) async fn record_campaign(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        by: Actor,
        campaign: &Campaign,
        status: &str,
    ) -> Result<(), Error> {
        let event = events::CampaignChanged {
            org_id: campaign.org_id,
            campaign_id: campaign.id,
            list_id: campaign.list_id,
            status: status.to_owned(),
        };
        let subject = events::campaign_subject(campaign.id);
        self.outbox.record(transaction, tenant, by, subject, &event).await
    }
}

/// Số thư quảng cáo trao được trong một cửa sổ: bốn phần năm mức của `mail` (`mail`, phần còn lại cho thư khác của khách), không quá trần riêng
/// `own` (0: không đặt). `None`: không giới hạn.
fn limit(own: u32, mail: Option<u32>) -> Option<u32> {
    let own = Some(own).filter(|own| *own > 0);
    // Mức 1 thư thì vẫn trao một: làm tròn xuống 0 là đợt không bao giờ xong.
    let share = mail.map(|mail| (mail - mail / 5).min(mail.saturating_sub(1)).max(mail.min(1)));
    match (own, share) {
        (Some(own), Some(share)) => Some(own.min(share)),
        (own, share) => own.or(share),
    }
}

/// Module `mail` hỏi ngay trước khi một thư quảng cáo ra khỏi hàng đợi: còn gửi không. Cùng điều kiện với lúc xếp ([`refusal_of`]).
pub(crate) struct Wanted(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl MailRecheck for Wanted {
    async fn still_wanted(&self, tenant: &TenantContext, dedupe_key: &str) -> Result<bool, Error> {
        let id = dedupe_key.strip_prefix(DELIVERY_KEY).and_then(|id| Uuid::parse_str(id).ok());
        let Some(id) = id else { return Ok(false) };
        self.0.still_wanted(tenant, id).await
    }
}

impl NewsletterService {
    async fn still_wanted(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        // Không còn dòng nào: dữ liệu đã xoá, hay đã sang khách khác.
        let row = read.find::<Delivery>().filter(Delivery::ID.eq(id)).one().await?;
        let Some(row) = row else { return Ok(false) };
        let campaign = read.find::<Campaign>().filter(Campaign::ID.eq(row.campaign_id));
        let campaign = campaign.one().await?.filter(|campaign| campaign.status != CANCELED);
        let person = match row.subscriber_id {
            Some(id) => read.find::<Subscriber>().filter(Subscriber::ID.eq(id)).one().await?,
            None => None,
        };
        let (Some(campaign), Some(person)) = (campaign, person) else { return Ok(false) };
        // Mục đích đang hỏng thì là lỗi: `mail` thử lại sau, không gửi mà cũng không bỏ thư.
        let purpose = self.purpose(tenant).await?;
        let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&person.email)?;
        let refusal = refusal_of(&read, &campaign, &person, &hashes, purpose.is_some()).await?;
        if refusal.is_some() {
            return Ok(false);
        }
        match purpose {
            Some(purpose) => self.may_receive(tenant, &purpose.key, &person.email).await,
            None => Ok(true),
        }
    }
}

fn before(now: Timestamp, wait: Duration) -> Result<Timestamp, Error> {
    now.checked_sub(wait).ok_or_else(|| Error::internal("a newsletter time is out of range"))
}

/// Vì sao KHÔNG được gửi cho `person` lúc này; `None` là được.
// Chung cho transaction lúc xếp thư và `read_latest` lúc thư sắp ra: hai loại handle là hai kiểu khác nhau.
async fn refusal_of<D: Queries + Sync>(
    transaction: &D,
    campaign: &Campaign,
    person: &Subscriber,
    hashes: &Hashes,
    has_purpose: bool,
) -> Result<Option<&'static str>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let subscription = transaction
        .find::<Subscription>()
        .filter(Subscription::LIST_ID.eq(campaign.list_id))
        .filter(Subscription::SUBSCRIBER_ID.eq(person.id))
        .filter(Subscription::STATUS.eq(SUBSCRIBED.to_owned()))
        .one()
        .await?;
    let Some(subscription) = subscription else { return Ok(Some("unsubscribed")) };
    // Người này đồng ý qua một mục đích của `privacy`, và chỉ sổ ở đó biết họ đã rút lại chưa. Khách không nối mục đích nào (dữ liệu
    // vừa sang khách khác, hay bỏ cài đặt) thì không hỏi được: không gửi, tới khi họ xác nhận lại.
    if !has_purpose && subscription.notice_version.is_some() {
        return Ok(Some("no_consent"));
    }
    let blocked = transaction
        .find::<Blocked>()
        .filter(Blocked::EMAIL_HASH.is_in(hashes.all.clone()))
        .exists()
        .await?;
    Ok(blocked.then_some("blocked"))
}

/// `None`: địa chỉ còn suất cho thư `id` trong 24 giờ qua (không đếm chính nó). Hết suất: lúc sớm nhất có lại.
async fn next_free_slot(
    transaction: &TenantTx,
    hashes: &Hashes,
    id: Uuid,
    now: Timestamp,
) -> Result<Option<Timestamp>, Error> {
    let window = before(now, ADS_WINDOW)?;
    let recent: Vec<(Option<Timestamp>,)> = transaction
        .find::<Delivery>()
        .filter(Delivery::EMAIL_HASH.is_in(hashes.all.clone()))
        .filter(Delivery::SENT_AT.gt(Some(window)))
        .filter(Delivery::ID.ne(id))
        .order_desc(Delivery::SENT_AT)
        .limit(ADS_PER_DAY as u64)
        .select((Delivery::SENT_AT,))
        .all()
        .await?;
    if recent.len() < ADS_PER_DAY {
        return Ok(None);
    }
    // Thư cũ nhất trong số đủ trần ra khỏi cửa sổ thì có lại một suất.
    Ok(recent.last().and_then(|(at,)| *at).and_then(|at| at.checked_add(ADS_WINDOW)))
}

/// Chạy job [`RunCampaign`].
pub(crate) struct RunCampaignJob(Arc<NewsletterService>);

impl RunCampaignJob {
    pub(crate) fn registration(service: Arc<NewsletterService>) -> JobRegistration {
        JobRegistration::new(RunCampaign::KIND, Arc::new(RunCampaignJob(service)))
    }
}

fn input_of(job: &JobContext) -> Result<RunCampaign, Error> {
    serde_json::from_value(job.payload.clone()).map_err(Error::internal)
}

#[autoxide_kernel::async_trait]
impl JobHandler for RunCampaignJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        self.0.run_campaign(tenant, &input_of(job)?).await
    }

    /// Hết lượt thử: đợt đang gửi thành tạm dừng (bấm tiếp tục là gửi nốt), đợt hẹn giờ thành hỏng — không nằm chờ mãi.
    async fn gave_up(&self, job: &JobContext, error: &str) {
        let Some(tenant) = &job.tenant else { return };
        let stopped = async {
            let input = input_of(job)?;
            let campaign = self.0.current(tenant, &input).await?;
            let status = match campaign.as_ref().map(|campaign| campaign.status.as_str()) {
                Some(SCHEDULED) => FAILED,
                _ => PAUSED,
            };
            self.0.stop(tenant, &input, status, run_failed().code()).await
        };
        if let Err(problem) = stopped.await {
            tracing::error!(job_id = %job.id, error, %problem, "newsletter campaign could not be stopped");
        }
    }
}
