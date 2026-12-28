//! Từ chối nhận bản tin: huỷ một chạm (RFC 8058), trang lựa chọn, và người quản trị ghi hộ khi nhận qua email hay điện
//! thoại (NĐ 91/2020/NĐ-CP Điều 20 khoản 2).
//!
//! Từ chối có hiệu lực ngay trong transaction (Điều 13 khoản 4): job gửi thư đọc lại đăng ký trước từng thư. Cùng transaction đó xếp
//! ĐÚNG MỘT thư báo đã nhận yêu cầu (Điều 20 khoản 3, 4), không kèm quảng cáo, và ghi vào nhật ký là đã báo.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::address::{AddressKeys, Hashes, checked};
use super::consent::{ACKNOWLEDGED, EVERY_LIST, Operation, REFUSED, append};
use super::entity::{
    Blocked, Consent, Delivery, PENDING, SUBSCRIBED, Subscriber, Subscription, UNSUBSCRIBED,
};
use super::events;
use super::purpose::WithdrawConsent;
use super::rules::{SOURCE_MAX, finish, link_invalid, optional_line};
use super::scope;
use super::service::{NewsletterService, language, list_names, lock_subscribers, subscriptions_of};
use super::texts;
use crate::mail::try_send_in;
use crate::permissions::NEWSLETTER_MANAGE;

/// Lý do chặn "người này từ chối mọi bản tin": tự gỡ khi chính họ đăng ký lại và xác nhận.
pub(crate) const REFUSED_ALL: &str = "refused_all";

/// Kênh của lần dừng thư vì core vô hiệu đồng ý (`purpose.rs`); cũng là tên core đặt cho kênh đó.
pub(crate) const VOIDED: &str = "voided";

/// Một lần từ chối: ai, bằng cách nào, lúc nào.
pub(crate) struct Refusal {
    pub email: String,
    pub hashes: Hashes,
    /// Mọi dòng nhật ký của lần này chung ID này; cũng là khoá để chỉ gửi một thư báo.
    pub operation_id: Uuid,
    pub channel: String,
    pub note: Option<String>,
    pub actor: Actor,
    pub actor_id: Option<Uuid>,
    /// Lúc nhận yêu cầu.
    pub received_at: Timestamp,
    /// Tên người gửi in trong thư báo (hỏi trước transaction: cài đặt đọc bằng kết nối khác).
    pub sender: String,
    /// Lời từ chối trả lời một lá thư do CHÍNH khách này gửi, dù người đó không còn đăng ký nào ở đây (nhánh có họ đã tách đi).
    pub answers_our_mail: bool,
}

impl Refusal {
    /// Chính người nhận từ chối, ngay bây giờ, qua `channel`.
    pub(crate) fn by_reader(email: &str, hashes: Hashes, channel: &str, sender: &str) -> Self {
        Refusal {
            email: email.to_owned(),
            hashes,
            operation_id: Uuid::now_v7(),
            channel: channel.to_owned(),
            note: None,
            actor: Actor::public(),
            actor_id: None,
            received_at: Timestamp::now(),
            sender: sender.to_owned(),
            answers_our_mail: false,
        }
    }

    /// Không ai từ chối: core vô hiệu đồng ý của người này lúc `at`.
    pub(crate) fn voided(email: &str, hashes: Hashes, sender: &str, at: Timestamp) -> Self {
        let by = Refusal::by_reader(email, hashes, VOIDED, sender);
        Refusal { actor: Actor::system(), received_at: at, ..by }
    }

    fn operation(&self, at: Timestamp) -> Operation<'_> {
        Operation {
            id: self.operation_id,
            action: REFUSED,
            channel: &self.channel,
            source: self.note.as_deref(),
            actor_id: self.actor_id,
            requested_at: self.received_at,
            at,
        }
    }
}

/// Người quản trị ghi lại một yêu cầu từ chối.
#[derive(Debug)]
pub(crate) struct StaffRefusal {
    pub email: String,
    pub channel: String,
    pub received_at: Option<Timestamp>,
    pub note: Option<String>,
    /// Trống: mọi bản tin, kể cả danh sách lập sau này.
    pub list_ids: Vec<Uuid>,
    /// Nút của dòng "không gửi" khi địa chỉ chưa đăng ký ở đâu.
    pub org_id: Option<Uuid>,
}

/// Kết quả một lần ghi yêu cầu từ chối.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RefusalOutcome {
    /// Số danh sách người đó vừa rời.
    pub unsubscribed: usize,
    /// Vừa thêm vào danh sách không gửi.
    pub blocked: bool,
}

impl NewsletterService {
    /// Huỷ một chạm bằng token của thư; đã huỷ rồi thì cũng là xong. `request`: khách của request, nếu có — hộp thư gọi tới địa chỉ chung
    /// không nói là khách nào, token nói. Token không tìm ra gì thì lỗi, như nhau cho token sai, của khách lạ, hay của khách đang bảo trì:
    /// trả "xong" thì hộp thư không gọi lại và lời từ chối mất mà không ai biết (NĐ 91/2020/NĐ-CP Điều 13 khoản 4).
    pub(crate) async fn unsubscribe_by_link(
        &self,
        request: Option<&TenantContext>,
        token: &str,
    ) -> Result<(), Error> {
        let (tenant, raw) = self.open_link(request, token).await?.ok_or_else(link_invalid)?;
        let tenant = &tenant;
        let delivery = self.delivery_of(tenant, raw).await?.ok_or_else(link_invalid)?;
        let Some(subscriber_id) = delivery.subscriber_id else { return Ok(()) };
        let keys = AddressKeys::load(&self.secret, tenant).await?;
        let sender = self.sender_or_site(tenant).await?;
        // Hai transaction kẹt nhau thì database huỷ một bên: chạy lại ở đây, lời từ chối không được mất vì vậy.
        let (keys, sender, list_id) = (&keys, sender.as_str(), delivery.list_id);
        tenant
            .db()
            .write_with_retry(|| self.leave_list(tenant, keys, sender, subscriber_id, list_id))
            .await
    }

    /// Người `subscriber_id` rời danh sách `list_id`, kèm một thư báo.
    async fn leave_list(
        &self,
        tenant: &TenantContext,
        keys: &AddressKeys,
        sender: &str,
        subscriber_id: Uuid,
        list_id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let people = lock_subscribers(&transaction, [subscriber_id]).await?;
        let Some(person) = people.first() else { return Ok(()) };
        let mut leaving = subscriptions_of(&transaction, &people).await?;
        leaving.retain(|row| row.list_id == list_id);
        let hashes = keys.hash(&person.email)?;
        let refusal = Refusal::by_reader(&person.email, hashes, "one_click", sender);
        if self.leave(&transaction, tenant, person, leaving, &refusal).await? > 0 {
            self.acknowledge(&transaction, tenant, &refusal).await?;
        }
        transaction.commit().await
    }

    /// Thư mang token có phần thô `raw`.
    pub(crate) async fn delivery_of(
        &self,
        tenant: &TenantContext,
        raw: &str,
    ) -> Result<Option<Delivery>, Error> {
        tenant
            .db()
            .read_latest()
            .find::<Delivery>()
            .filter(Delivery::TOKEN_HASH.eq(Some(sha256(raw))))
            .one()
            .await
    }

    /// Người đăng ký mang địa chỉ `email` ở các nút thoả `reach` (mọi nút khi `None`), đã khoá.
    pub(crate) async fn lock_people(
        &self,
        transaction: &TenantTx,
        email: &str,
        reach: Option<Cond<Subscriber>>,
    ) -> Result<Vec<Subscriber>, Error> {
        let mut find =
            transaction.find::<Subscriber>().filter(Subscriber::EMAIL.eq(email.to_owned()));
        if let Some(reach) = reach {
            find = find.filter(reach);
        }
        let found: Vec<(Uuid,)> = find.select((Subscriber::ID,)).all().await?;
        lock_subscribers(transaction, found.into_iter().map(|(id,)| id)).await
    }

    /// Từ chối MỌI bản tin: `people` (mọi người mang địa chỉ này trong cả khách, đã khoá) rời mọi danh sách, và địa chỉ vào danh
    /// sách không gửi ở từng nút của họ và nút `fallback`. Kết quả chỉ đếm người `counts` nhận: người ghi hộ không được biết địa chỉ
    /// còn đăng ký ở nút khác.
    pub(crate) async fn refuse_everything(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        people: &[Subscriber],
        fallback: Option<Uuid>,
        refusal: &Refusal,
        counts: impl Fn(&Subscriber) -> bool,
    ) -> Result<RefusalOutcome, Error> {
        let mut outcome = RefusalOutcome::default();
        let mut total = 0;
        for person in people {
            let theirs = subscriptions_of(transaction, std::slice::from_ref(person)).await?;
            let left = self.leave(transaction, tenant, person, theirs, refusal).await?;
            total += left;
            if counts(person) {
                outcome.unsubscribed += left;
            }
        }
        // Nút người ghi hộ được biết: của những người `counts` nhận, và nút `fallback`.
        let orgs = people.iter().map(|person| (person.org_id, counts(person)));
        let mut log = Vec::new();
        for (org, known) in orgs.chain(fallback.map(|org| (org, true))) {
            if self.block(transaction, tenant, org, REFUSED_ALL, refusal).await? {
                outcome.blocked |= known;
                let operation = refusal.operation(Timestamp::now());
                let email = Some(refusal.email.as_str());
                log.push(operation.about_every_list(tenant, org, email, &refusal.hashes.current));
            }
        }
        // Từ chối là với cả khách: thêm một dòng ở nút gốc, để khi nhánh có người này tách thành khách riêng thì khách còn lại vẫn nhớ.
        // Chỉ HMAC: người ở nhánh xoá dữ liệu của địa chỉ này không với tới dòng ở gốc, nên nó không được giữ email.
        let root = root_of(tenant.id()).as_uuid();
        let at_root = self.block_as(transaction, tenant, root, REFUSED_ALL, refusal, false).await?;
        if at_root && refusal.answers_our_mail && people.is_empty() {
            // Không còn đăng ký nào của họ ở đây, mà lời từ chối vẫn là với người gửi lá thư, và sổ đồng ý của `privacy` còn ở lại. Bằng chứng, thư báo và
            // lần rút đồng ý như mọi lời từ chối khác; job rút cần email trong nhật ký. Khách khác chỉ được báo để thôi gửi thì không: họ chưa từng có email này.
            let operation = refusal.operation(Timestamp::now());
            let email = Some(refusal.email.as_str());
            log.push(operation.about_every_list(tenant, root, email, &refusal.hashes.current));
        }
        let added = !log.is_empty();
        append(transaction, log).await?;
        if added || total > 0 {
            self.acknowledge(transaction, tenant, refusal).await?;
            // Từ chối mọi bản tin là rút đồng ý với mục đích gửi bản tin, nếu khách nối nó với sổ đồng ý chung (`purpose.rs`).
            if self.consents.is_some() {
                let job = WithdrawConsent { operation_id: refusal.operation_id };
                self.jobs.enqueue(transaction, tenant, &job, EnqueueOptions::default()).await?;
            }
        }
        Ok(outcome)
    }

    /// Đồng ý của `people` (đã khoá) hết hiệu lực mà họ không từ chối gì: rời mọi danh sách và rút đồng ý của địa chỉ ở sổ chung. Không vào danh sách không
    /// gửi, không có thư báo: không có yêu cầu nào để báo đã nhận.
    pub(crate) async fn lapse(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        people: &[Subscriber],
        voided: &Refusal,
    ) -> Result<(), Error> {
        let mut total = 0;
        for person in people {
            let theirs = subscriptions_of(transaction, std::slice::from_ref(person)).await?;
            total += self.leave(transaction, tenant, person, theirs, voided).await?;
        }
        // Không rời danh sách nào mà sổ chung vẫn có thể còn đồng ý: người đó đã huỷ một chạm (chỉ rời danh sách), hay vừa bấm xác nhận dở. Job tìm địa chỉ
        // qua dòng nhật ký của lần này, nên ghi một dòng. Event giao lại thì đã có dòng đó rồi.
        if total == 0 && self.consents.is_some() {
            let known = transaction
                .find::<Consent>()
                .filter(Consent::EMAIL.eq(Some(voided.email.clone())))
                .filter(Consent::CHANNEL.eq(VOIDED.to_owned()))
                .filter(Consent::REQUESTED_AT.gte(voided.received_at));
            if known.exists().await? {
                return Ok(());
            }
            let operation = voided.operation(Timestamp::now());
            let (email, hash) = (Some(voided.email.as_str()), &voided.hashes.current);
            let log = people
                .iter()
                .map(|person| operation.about_every_list(tenant, person.org_id, email, hash));
            append(transaction, log.collect()).await?;
        }
        if !people.is_empty() {
            let job = WithdrawConsent { operation_id: voided.operation_id };
            self.jobs.enqueue(transaction, tenant, &job, EnqueueOptions::default()).await?;
        }
        Ok(())
    }

    /// Ghi địa chỉ của `by` vào danh sách không gửi ở nút `org` vì `reason`, nếu chưa có dòng cùng lý do ở đó. Trả `true` khi thêm
    /// dòng mới. Lý do khác không thay được: địa chỉ bị chặn vì thư trả lại mà nay từ chối thì vẫn phải ghi lời từ chối.
    pub(crate) async fn block(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        org: Uuid,
        reason: &str,
        by: &Refusal,
    ) -> Result<bool, Error> {
        self.block_as(transaction, tenant, org, reason, by, true).await
    }

    /// Như [`Self::block`]; `named`: kèm email và ghi chú, không thì chỉ HMAC.
    async fn block_as(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        org: Uuid,
        reason: &str,
        by: &Refusal,
        named: bool,
    ) -> Result<bool, Error> {
        let known = transaction
            .find::<Blocked>()
            .filter(Blocked::ORG_ID.eq(org))
            .filter(Blocked::EMAIL_HASH.is_in(by.hashes.all.clone()))
            .filter(Blocked::REASON.eq(reason.to_owned()))
            .exists()
            .await?;
        if known {
            return Ok(false);
        }
        let row = Blocked {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            set_at_org_id: org,
            email: named.then(|| by.email.clone()),
            email_hash: by.hashes.current.clone(),
            reason: reason.to_owned(),
            note: by.note.clone().filter(|_| named),
            created_by: by.actor_id,
            created_at: Timestamp::now(),
        };
        let id = row.id;
        // Hai yêu cầu cùng lúc: unique index quyết, chỉ một bên thêm được.
        let added = transaction
            .insert(row)
            .on_conflict_do_nothing([
                Blocked::TENANT_ID.key(),
                Blocked::SET_AT_ORG_ID.key(),
                Blocked::EMAIL_HASH.key(),
                Blocked::REASON.key(),
            ])
            .exec()
            .await?;
        if added == 0 {
            return Ok(false);
        }
        let event =
            events::AddressBlocked { org_id: org, blocked_id: id, reason: reason.to_owned() };
        self.outbox
            .record(transaction, tenant, by.actor, events::blocked_subject(id), &event)
            .await?;
        Ok(true)
    }

    /// Cho `person` (đã khoá) rời các đăng ký `rows`: đổi trạng thái, bỏ link xác nhận còn treo, ghi nhật ký và event. Trả số
    /// danh sách thật sự rời. Đăng ký chưa xác nhận thì xoá: người đó chưa từng đồng ý nên không có gì để từ chối.
    pub(crate) async fn leave(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        person: &Subscriber,
        rows: Vec<Subscription>,
        refusal: &Refusal,
    ) -> Result<usize, Error> {
        let now = Timestamp::now();
        let (pending, rest): (Vec<_>, Vec<_>) =
            rows.into_iter().partition(|row| row.status == PENDING);
        transaction
            .delete::<Subscription>()
            .filter(Subscription::ID.is_in(pending.iter().map(|row| row.id)))
            .exec()
            .await?;
        // Người đã từ chối từ trước vẫn có thể còn một link xác nhận (ai đó vừa gửi lại email của họ): bỏ luôn.
        transaction
            .update::<Subscription>()
            .set(Subscription::CONFIRM_HASH, None)
            .set(Subscription::CONFIRM_EXPIRES_AT, None)
            .filter(Subscription::ID.is_in(rest.iter().map(|row| row.id)))
            .exec()
            .await?;
        let left: Vec<_> = rest.into_iter().filter(|row| row.status == SUBSCRIBED).collect();
        if left.is_empty() {
            return Ok(0);
        }
        transaction
            .update::<Subscription>()
            .set(Subscription::STATUS, UNSUBSCRIBED.to_owned())
            .set(Subscription::UNSUBSCRIBED_AT, Some(now))
            .set(Subscription::UPDATED_AT, now)
            .filter(Subscription::ID.is_in(left.iter().map(|row| row.id)))
            .exec()
            .await?;
        let names = list_names(transaction, left.iter().map(|row| row.list_id)).await?;
        let operation = refusal.operation(now);
        let log = left
            .iter()
            .map(|row| {
                let name = names.get(&row.list_id).map_or("", String::as_str);
                operation.about(tenant, person, &refusal.hashes.current, row, name)
            })
            .collect();
        append(transaction, log).await?;
        for row in &left {
            let event = events::Unsubscribed {
                org_id: row.org_id,
                list_id: row.list_id,
                subscriber_id: person.id,
                channel: refusal.channel.clone(),
            };
            let subject = events::subscriber_subject(person.id);
            self.outbox.record(transaction, tenant, refusal.actor, subject, &event).await?;
        }
        Ok(left.len())
    }

    /// Xếp MỘT thư báo cho cả lần từ chối và ghi vào nhật ký là đã báo, cùng transaction. Gọi sau khi các dòng từ chối đã ghi.
    ///
    /// Bộ gửi không nhận địa chỉ này thì vẫn từ chối được, chỉ không có thư báo: lời từ chối không bao giờ hỏng vì một lá thư.
    pub(crate) async fn acknowledge(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        refusal: &Refusal,
    ) -> Result<(), Error> {
        let refused: Vec<Consent> = transaction
            .find::<Consent>()
            .filter(Consent::OPERATION_ID.eq(refusal.operation_id))
            .filter(Consent::ACTION.eq(REFUSED.to_owned()))
            .order_asc(Consent::ID)
            .all()
            .await?;
        let Some(first) = refused.first() else { return Ok(()) };
        let person = transaction
            .find::<Subscriber>()
            .filter(Subscriber::EMAIL.eq(refusal.email.clone()))
            .order_asc(Subscriber::ID)
            .one()
            .await?;
        // Từ chối mọi bản tin thì không kể tên: thư nói "mọi bản tin".
        let everything = refused.iter().any(|row| row.list_id == EVERY_LIST);
        let names: Vec<&str> = if everything {
            Vec::new()
        } else {
            refused.iter().map(|row| row.list_name.as_str()).collect()
        };
        let mail = texts::refusal(
            &self.translations,
            language(person.as_ref().map_or("vi", |person| person.locale.as_str())),
            &refusal.email,
            &refusal.sender,
            &names,
            (first.requested_at, first.at),
        )
        .dedupe_key(format!("engage.newsletter_refusal:{}", refusal.operation_id));
        if !try_send_in(&self.mailer, transaction, tenant, mail).await? {
            tracing::error!(operation_id = %refusal.operation_id, "a refusal was not acknowledged by mail");
            return Ok(());
        }
        let now = Timestamp::now();
        let acknowledged = refused
            .into_iter()
            .map(|row| Consent {
                id: Uuid::now_v7(),
                action: ACKNOWLEDGED.to_owned(),
                at: now,
                // HMAC đủ để tra: không chép email thêm một lần nữa.
                email: None,
                source: None,
                ..row
            })
            .collect();
        append(transaction, acknowledged).await
    }

    /// Người quản trị ghi hộ yêu cầu từ chối nhận qua email hay điện thoại. Không có `list_ids`: từ chối mọi bản tin, kể cả khi
    /// địa chỉ chưa đăng ký ở đâu.
    ///
    /// Từ chối mọi bản tin là với cả khách: rời danh sách ở MỌI nút, kể cả nút người ghi hộ không có quyền (bớt thư thì không
    /// cần quyền ở đó) và nút đang khoá. Chỉ nêu `list_ids` thì chỉ chạm danh sách ở nút người gọi có quyền.
    pub(crate) async fn record_refusal(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: StaffRefusal,
    ) -> Result<RefusalOutcome, Error> {
        let now = Timestamp::now();
        let mut problems = Vec::new();
        let email = checked(&input.email, "email", &mut problems).unwrap_or_default();
        if !matches!(input.channel.as_str(), "email" | "phone" | "other") {
            problems.push(FieldError::new(
                "channel",
                "choice",
                "must be `email`, `phone` or `other`",
            ));
        }
        let note = optional_line(input.note.as_deref(), "note", SOURCE_MAX, &mut problems);
        let received_at = input.received_at.unwrap_or(now);
        if received_at > now {
            problems.push(FieldError::new("received_at", "future", "must not be in the future"));
        }
        finish(problems)?;
        principal.may_attempt(&NEWSLETTER_MANAGE)?;
        let refusal = Refusal {
            hashes: AddressKeys::load(&self.secret, tenant).await?.hash(&email)?,
            email,
            operation_id: Uuid::now_v7(),
            channel: input.channel,
            note,
            actor: Actor::from(principal),
            actor_id: Some(principal.user_id()),
            received_at,
            sender: self.sender_or_site(tenant).await?,
            answers_our_mail: false,
        };
        let (refusal, lists, org) = (&refusal, input.list_ids.as_slice(), input.org_id);
        tenant
            .db()
            .write_with_retry(|| self.store_refusal(tenant, principal, refusal, lists, org))
            .await
    }

    async fn store_refusal(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        refusal: &Refusal,
        list_ids: &[Uuid],
        org: Option<Uuid>,
    ) -> Result<RefusalOutcome, Error> {
        let reach = scope::within(principal, &NEWSLETTER_MANAGE, Subscriber::ORG_ID)?;
        let transaction = tenant.db().begin_write().await?;
        let outcome = if list_ids.is_empty() {
            let people = self.lock_people(&transaction, &refusal.email, None).await?;
            let within: Vec<(Uuid,)> = transaction
                .find::<Subscriber>()
                .filter(reach)
                .filter(Subscriber::ID.is_in(people.iter().map(|person| person.id)))
                .select((Subscriber::ID,))
                .all()
                .await?;
            // Không ai ở nút của người gọi: ghi thêm một dòng ở nút đó, dù địa chỉ có đăng ký ở nút khác hay không.
            let fallback = match (within.is_empty(), org) {
                (false, _) => None,
                (true, Some(org)) => Some(org),
                (true, None) => {
                    Some(principal.default_unit(&transaction, &NEWSLETTER_MANAGE).await?.as_uuid())
                }
            };
            if let Some(org) = fallback {
                let target = scope::target(org);
                principal.require_write_at(&transaction, &NEWSLETTER_MANAGE, target).await?;
            }
            let counts = |person: &Subscriber| within.iter().any(|(id,)| *id == person.id);
            self.refuse_everything(&transaction, tenant, &people, fallback, refusal, counts).await?
        } else {
            let people = self.lock_people(&transaction, &refusal.email, Some(reach)).await?;
            let mut unsubscribed = 0;
            for person in &people {
                let mut theirs =
                    subscriptions_of(&transaction, std::slice::from_ref(person)).await?;
                theirs.retain(|row| list_ids.contains(&row.list_id));
                unsubscribed += self.leave(&transaction, tenant, person, theirs, refusal).await?;
            }
            if unsubscribed > 0 {
                self.acknowledge(&transaction, tenant, refusal).await?;
            }
            RefusalOutcome { unsubscribed, blocked: false }
        };
        transaction.commit().await?;
        Ok(outcome)
    }
}
