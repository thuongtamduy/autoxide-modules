//! Đăng ký công khai, xác nhận hai bước.
//!
//! 1. `POST /public/newsletter/subscribe` chỉ kiểm dạng dữ liệu, token form của core và trần theo địa chỉ mạng, ghi một dòng chờ rồi trả 202. Mọi
//!    thứ phụ thuộc vào địa chỉ email (đã có trong danh sách chưa, có bị chặn không, đủ thư xác nhận chưa) làm trong job, nên cả
//!    nội dung lẫn thời gian trả lời đều không cho biết ai đang đăng ký.
//! 2. Job ghi đăng ký ở trạng thái chờ và gửi thư có link. Chưa bấm thì không nhận gì.
//! 3. `POST …/confirm` với token trong link mới đổi thành đang nhận, và ghi bằng chứng vào nhật ký.
//!
//! Người đang nhận rồi thì không hỏi lại, trừ khi khách nối bản tin với một mục đích của `privacy` mà đồng ý của họ ở đó không có hay
//! không còn hiệu lực: không hỏi thì họ đăng ký lại bao nhiêu lần cũng không nhận được thư nào.

use std::net::IpAddr;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::antispam::{Checked, Claim, Submission, Verdict};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobRegistration};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, link_token};
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::address::{AddressKeys, Hashes, checked, mail_token, mailbox};
use super::consent::{CONFIRMED, Operation, append};
use super::entity::{Blocked, List, PENDING, Request, SUBSCRIBED, Subscriber, Subscription};
use super::events;
use super::homes::FOREIGN_NOTICE;
use super::leave::REFUSED_ALL;
use super::purpose::NoticeRead;
use super::rules::{
    NAME_MAX, SOURCE_MAX, confirm_page_missing, disabled, finish, link_invalid, locale,
    optional_line,
};
use super::service::{NewsletterService, hold_lists, language, lock_subscribers};
use super::settings::{
    CONFIRM_MAILS_PER_DAY, CONFIRM_TTL, SUBSCRIBE_PER_NETWORK_PER_HOUR, host_of, with_token,
};
use super::texts;
use crate::limits;
use crate::people::own_session;
use crate::switches::Part;

/// Số danh sách tối đa trong một lần đăng ký.
const LISTS_PER_SIGNUP: usize = 20;

/// Tên form trong token của core (`GET /api/v1/antispam/token?scope=engage:newsletter`).
pub(crate) const SCOPE: &str = "engage:newsletter";

/// Một danh sách người xem chọn.
#[derive(Debug, Clone)]
pub(crate) struct Choice {
    pub key: String,
    /// Người xem đã đánh dấu ô đồng ý của danh sách này.
    pub consent: bool,
    /// Phiên bản chữ đồng ý họ đã đọc.
    pub consent_version: i32,
}

/// Một lần gửi form đăng ký, chưa kiểm.
#[derive(Debug)]
pub(crate) struct Signup {
    pub email: String,
    pub name: Option<String>,
    pub locale: Option<String>,
    pub source: Option<String>,
    pub lists: Vec<Choice>,
    /// Phiên bản thông báo quyền riêng tư đã hiện, khi khách nối bản tin với một mục đích.
    pub notice_version: Option<i32>,
    /// Ô bẫy: người không thấy nên để trống.
    pub trap: Option<String>,
    /// Token form và lời giải câu đố của core.
    pub form_token: Option<String>,
    pub challenge: Option<String>,
}

/// Đăng ký đã kiểm, sắp ghi vào dòng chờ.
pub(crate) struct Accepted {
    pub email: String,
    pub name: Option<String>,
    pub locale: String,
    pub source: Option<String>,
    pub notice: Option<NoticeRead>,
}

/// Danh sách trong dòng chờ, kèm đúng chữ người xem đã đồng ý.
#[derive(Debug, Serialize, Deserialize)]
struct Agreed {
    list_id: Uuid,
    consent_version: i32,
    consent_text: String,
    /// Phiên bản thông báo, như bản trước ghi vào dòng chờ: còn nó mà không có `notice` là đọc một thông báo không rõ của mục đích nào.
    #[serde(default)]
    notice_version: Option<i32>,
    /// Kèm khách có thông báo đó: dòng chờ có thể sang khách khác trước khi job chạy.
    #[serde(default)]
    notice: Option<NoticeRead>,
}

/// Xử lý dòng chờ `request_id`. Chỉ mang ID: hàng đợi job không giữ email.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ProcessSignup {
    pub request_id: Uuid,
}

impl Job for ProcessSignup {
    const KIND: &'static str = "engage.process_newsletter_signup";
}

impl NewsletterService {
    /// Nhận một lần đăng ký từ website. Trả `Ok` như nhau cho mọi địa chỉ.
    pub(crate) async fn sign_up(
        &self,
        tenant: &TenantContext,
        client: &ClientInfo,
        principal: Option<&Principal>,
        input: Signup,
    ) -> Result<(), Error> {
        self.takes_signups(tenant).await?;
        let mut problems = Vec::new();
        let email = checked(&input.email, "email", &mut problems);
        let name = optional_line(input.name.as_deref(), "name", NAME_MAX, &mut problems);
        let source = optional_line(input.source.as_deref(), "source", SOURCE_MAX, &mut problems);
        let wanted = input.locale.as_deref().map(|raw| locale(raw, "locale", &mut problems));
        let lists = self.agreed_lists(tenant, &input.lists, &mut problems).await?;
        let notice = self.read_notice(tenant, input.notice_version, &mut problems).await?;
        finish(problems)?;
        let (Some(email), Some(first)) = (email, lists.first()) else {
            return Err(Error::internal("a valid sign-up has an address and a list"));
        };
        let submission = Submission::new(SCOPE, client)
            .principal(principal)
            .honeypot(input.trap.as_deref())
            .form_token(input.form_token.as_deref())
            .challenge(input.challenge.as_deref());
        let spam = self.guard.check(tenant, &submission, &self.guard_limits).await?;
        // Máy chủ website gửi hộ bằng API key thì mọi khách chung một địa chỉ: chỉ tính trần theo key ở trên.
        if principal.is_none() {
            count_network(tenant, client.ip).await?;
        }
        match &spam.verdict {
            // Ô bẫy có chữ: máy điền. Trả lời như đã nhận để nó không biết đường tránh.
            Verdict::Discard { .. } => return Ok(()),
            // Gửi quá nhanh, câu đố không kiểm được: vẫn đi tiếp, vì thư xác nhận chính là bước duyệt, và số thư tới một hộp thư đã có
            // trần. Bỏ đi thì người dùng tính năng tự điền của trình duyệt mất đăng ký mà không biết.
            Verdict::Accept | Verdict::Quarantine { .. } => {}
        }
        let locale = wanted.unwrap_or_else(|| first.locale.clone());
        let notice_version = notice.as_ref().map(|notice| notice.version);
        let accepted = Accepted { email, name, locale, source, notice };
        // Lần gửi này là gì, để phân biệt bấm hai lần với một lần gửi khác dùng lại token. Băm có khoá: bảng token không giữ email.
        let person = AddressKeys::load(&self.secret, tenant).await?.hash(&accepted.email)?.current;
        let chosen: Vec<String> = lists.iter().map(|list| list.id.to_string()).collect();
        let print = sha256(&format!("{person} {} {notice_version:?}", chosen.join(" ")));
        self.queue_signup(tenant, accepted, &lists, Some((&spam, &print))).await
    }

    /// Có nhận đăng ký mới lúc này không: bản tin đang bật, trang xác nhận đã đặt.
    pub(crate) async fn takes_signups(&self, tenant: &TenantContext) -> Result<(), Error> {
        if !self.switches.is_on(tenant, Part::Newsletter).await? {
            return Err(disabled());
        }
        if self.settings.confirm_link(tenant).await?.is_none() {
            return Err(confirm_page_missing());
        }
        Ok(())
    }

    /// Danh sách công khai theo lựa chọn `choices`, mỗi cái đã được đồng ý bằng đúng chữ hiện tại.
    pub(crate) async fn agreed_lists(
        &self,
        tenant: &TenantContext,
        choices: &[Choice],
        problems: &mut Vec<FieldError>,
    ) -> Result<Vec<List>, Error> {
        if choices.is_empty() || choices.len() > LISTS_PER_SIGNUP {
            problems.push(
                FieldError::new("lists", "length", "must name 1 to {max} lists")
                    .with_param("max", LISTS_PER_SIGNUP),
            );
            return Ok(Vec::new());
        }
        let known = tenant
            .db()
            .read_latest()
            .find::<List>()
            .filter(List::KEY.is_in(choices.iter().map(|choice| choice.key.clone())))
            .filter(List::PUBLIC.eq(true))
            .all()
            .await?;
        let mut lists: Vec<List> = Vec::new();
        for (index, choice) in choices.iter().enumerate() {
            let Some(list) = known.iter().find(|list| list.key == choice.key) else {
                let field = format!("lists[{index}].key");
                problems.push(FieldError::new(
                    field,
                    "unknown",
                    "is not a list open to the public",
                ));
                continue;
            };
            // Im lặng không phải đồng ý (Luật 91/2025/QH15 Điều 9): phải gửi `true` cho từng danh sách.
            if !choice.consent {
                let field = format!("lists[{index}].consent");
                problems.push(FieldError::new(
                    field,
                    "required",
                    "must be `true`: the reader has to agree",
                ));
            }
            if choice.consent_version != list.consent_version {
                let field = format!("lists[{index}].consent_version");
                problems.push(FieldError::new(
                    field,
                    "outdated",
                    "is not the current version of the consent text: show the new text and ask again",
                ));
            }
            // Một form là của một website, tức một nút: người đó đồng ý với một người gửi và nhận một thư xác nhận.
            if lists.first().is_some_and(|first| first.org_id != list.org_id) {
                let field = format!("lists[{index}].key");
                problems.push(FieldError::new(
                    field,
                    "other_site",
                    "belongs to another website than the first list: subscribe to it there",
                ));
            }
            if !lists.iter().any(|seen| seen.id == list.id) {
                lists.push(list.clone());
            }
        }
        Ok(lists)
    }

    /// Ghi dòng chờ của `lists` (cùng một nút) và xếp job của nó. `spam`: kết quả kiểm token form và dấu vân tay của
    /// lần gửi; gửi lại đúng lần đó thì không ghi gì, gửi thứ khác bằng token đã dùng thì lỗi.
    pub(crate) async fn queue_signup(
        &self,
        tenant: &TenantContext,
        input: Accepted,
        lists: &[List],
        spam: Option<(&Checked, &str)>,
    ) -> Result<(), Error> {
        let Some(first) = lists.first() else { return Ok(()) };
        let agreed: Vec<Agreed> = lists
            .iter()
            .map(|list| Agreed {
                list_id: list.id,
                consent_version: list.consent_version,
                consent_text: list.consent_text.clone(),
                notice_version: input.notice.as_ref().map(|notice| notice.version),
                notice: input.notice.clone(),
            })
            .collect();
        let id = Uuid::now_v7();
        let request = Request {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id: first.org_id,
            email: input.email,
            name: input.name,
            locale: input.locale,
            source: input.source,
            lists: serde_json::to_string(&agreed).map_err(Error::internal)?,
            counted: false,
            requested_at: Timestamp::now(),
        };
        let transaction = tenant.db().begin_write().await?;
        // Nút (website) đang khoá không nhận gì mới (`org_frozen`), như form và bình luận.
        OrgTree::ensure_writable(&transaction, tenant.id(), OrgId::from_uuid(request.org_id))
            .await?;
        if let Some((spam, print)) = spam
            && let Claim::Replay { result } = spam.claim(&transaction, Some(print)).await?
        {
            transaction.rollback().await?;
            return limits::same_submission(result.as_deref(), print);
        }
        transaction.insert(request).exec().await?;
        let job = ProcessSignup { request_id: id };
        self.jobs.enqueue(&transaction, tenant, &job, EnqueueOptions::default()).await?;
        transaction.commit().await
    }

    /// Xử lý dòng chờ `request_id`: ghi đăng ký chờ xác nhận, xếp thư và xoá dòng chờ, cùng một transaction. Chạy lại vô hại.
    pub(crate) async fn process_signup(
        &self,
        tenant: &TenantContext,
        request_id: Uuid,
    ) -> Result<(), Error> {
        let request = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(request_id))
            .one()
            .await?;
        let Some(request) = request else { return Ok(()) };
        // Khách bỏ trang xác nhận trong lúc chờ: lỗi để job thử lại sau; hết lượt thì dòng chờ bị dọn.
        let template =
            self.settings.confirm_link(tenant).await?.ok_or_else(confirm_page_missing)?;
        if !self.may_ask(tenant, &request).await? {
            let transaction = tenant.db().begin_write().await?;
            transaction.delete::<Request>().filter(Request::ID.eq(request.id)).exec().await?;
            return transaction.commit().await;
        }
        let token = mail_token(&self.secret, tenant, request.id).await?;
        // Sổ đồng ý chung là của module khác: hỏi trước transaction.
        let renew = match self.settings.purpose(tenant).await? {
            Some(purpose) => !self.may_receive(tenant, &purpose, &request.email).await?,
            None => false,
        };
        let question = Question {
            request: &request,
            renew,
            confirm_hash: &sha256(&token),
            expires_at: after(Timestamp::now(), CONFIRM_TTL)?,
        };
        let link = with_token(&template, &link_token(tenant, &token));
        // Hỏi trước khi mở transaction: cài đặt đọc bằng kết nối khác.
        let sender = self.sender_or_site(tenant).await?;
        self.store_signup(tenant, &question, &link, &sender).await
    }

    /// Hộp thư của `request` còn suất thư xác nhận trong ngày không. Mỗi dòng chờ chỉ đếm một lần: đánh dấu TRƯỚC khi đếm, nên máy
    /// chủ chết giữa chừng thì lượt sau không đếm lại và không bỏ mất đăng ký (thà dư một thư: trần này của module, không phải của luật).
    async fn may_ask(&self, tenant: &TenantContext, request: &Request) -> Result<bool, Error> {
        if request.counted {
            return Ok(true);
        }
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Request>()
            .set(Request::COUNTED, true)
            .filter(Request::ID.eq(request.id))
            .exec()
            .await?;
        transaction.commit().await?;
        let (mailbox, day) = (mailbox(&request.email), Duration::from_days(1));
        let limit = CONFIRM_MAILS_PER_DAY;
        let over =
            limits::hit(tenant, &format!("newsletter.confirm:{mailbox}"), limit, day).await?;
        Ok(over.is_none())
    }

    /// Ghi các đăng ký chờ xác nhận và xếp thư hỏi. Bỏ danh sách đã xoá hay thôi công khai, và danh sách người đó đang nhận rồi. Địa chỉ
    /// bị chặn (trừ khi chính họ từng từ chối tất cả) thì không hỏi gì.
    async fn store_signup(
        &self,
        tenant: &TenantContext,
        question: &Question<'_>,
        link: &str,
        sender: &str,
    ) -> Result<(), Error> {
        let request = question.request;
        let agreed: Vec<Agreed> = serde_json::from_str(&request.lists).map_err(Error::internal)?;
        let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&request.email)?;
        let transaction = tenant.db().begin_write().await?;
        // Xoá dòng chờ trước tiên, và chỉ đi tiếp khi chính lượt này xoá được: dữ liệu của người này có thể vừa được xoá theo yêu cầu
        // (`privacy.rs` xoá cả dòng chờ), hay job chạy hai lượt cùng lúc.
        let waiting =
            transaction.delete::<Request>().filter(Request::ID.eq(request.id)).exec().await?;
        if waiting == 0 {
            return transaction.rollback().await;
        }
        if is_shut_out(&transaction, &hashes).await? {
            return transaction.commit().await;
        }
        // Đang nhận mà vẫn còn dòng từ chối (hai khách gộp lại, mỗi bên một ý): thư đang bị chặn, chỉ chính họ bấm link mới gỡ được.
        let refused = has_refused(&transaction, &hashes).await?;
        let lists = hold_lists(&transaction, agreed.iter().map(|item| item.list_id)).await?;
        let person = self.find_or_add_person(&transaction, tenant, request, &hashes).await?;
        let mut asked = Vec::new();
        for list in lists.iter().filter(|list| list.public) {
            let Some(item) = agreed.iter().find(|item| item.list_id == list.id) else { continue };
            if ask(&transaction, tenant, &person, list, item, question, refused).await? {
                asked.push(list.name.as_str());
            }
        }
        if !asked.is_empty() {
            let mail = texts::confirm(
                &self.translations,
                language(&request.locale),
                &request.email,
                sender,
                &asked,
                link,
                question.expires_at,
            )
            .dedupe_key(format!("engage.newsletter_confirm:{}", request.id));
            self.mailer.send_in(&transaction, tenant, mail).await?;
        }
        transaction.commit().await
    }

    /// Người mang địa chỉ của `request` ở nút của nó, đã khoá; chưa có thì thêm.
    async fn find_or_add_person(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        request: &Request,
        hashes: &Hashes,
    ) -> Result<Subscriber, Error> {
        let now = Timestamp::now();
        let new = Subscriber {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: request.org_id,
            email: request.email.clone(),
            email_hash: hashes.current.clone(),
            name: request.name.clone(),
            locale: request.locale.clone(),
            user_id: None,
            created_at: now,
            updated_at: now,
        };
        transaction
            .insert(new)
            .on_conflict_do_nothing([
                Subscriber::TENANT_ID.key(),
                Subscriber::ORG_ID.key(),
                Subscriber::EMAIL.key(),
            ])
            .exec()
            .await?;
        // `UPDATE … RETURNING` khoá dòng và đánh dấu "vừa dùng": job dọn không xoá người vừa có đăng ký mới.
        let person = transaction
            .update::<Subscriber>()
            .set(Subscriber::UPDATED_AT, now)
            .filter(Subscriber::ORG_ID.eq(request.org_id))
            .filter(Subscriber::EMAIL.eq(request.email.clone()))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::internal("a newsletter subscriber vanished while being added"))?;
        // Tên và ngôn ngữ của người đã từng xác nhận thì giữ: người gửi form chưa chứng minh được họ là chủ địa chỉ. Chưa ai xác nhận
        // thì theo lần gửi mới nhất: link trong thư mới nhất là link còn dùng được.
        let proven = transaction
            .find::<Subscription>()
            .filter(Subscription::SUBSCRIBER_ID.eq(person.id))
            .filter(Subscription::STATUS.ne(PENDING.to_owned()))
            .exists()
            .await?;
        if !proven {
            transaction
                .update::<Subscriber>()
                .set(Subscriber::NAME, request.name.clone())
                .set(Subscriber::LOCALE, request.locale.clone())
                .filter(Subscriber::ID.eq(person.id))
                .exec()
                .await?;
        }
        Ok(person)
    }

    /// Xác nhận bằng token trong link. Trả các danh sách người đó vừa đồng ý nhận (hay đã xác nhận bằng chính link này).
    /// `principal`: người đang đăng nhập khi bấm — họ giữ được link nên địa chỉ là của họ, và tài khoản được nối vào. `request`: khách
    /// của request; khách của đăng ký do token nêu. Khách đang chỉ đọc thì chưa nhận đồng ý mới nào (link còn hạn thì bấm lại sau).
    pub(crate) async fn confirm(
        &self,
        request: Option<&TenantContext>,
        principal: Option<&Principal>,
        token: &str,
    ) -> Result<Vec<List>, Error> {
        let (tenant, raw) = self.open_link(request, token).await?.ok_or_else(link_invalid)?;
        // Tài khoản thuộc khách của request: link của khách khác thì không nối ID của họ vào dữ liệu bên đó.
        let own = request.is_some_and(|request| request.id() == tenant.id());
        let principal = principal.filter(|_| own);
        let (tenant, hash) = (&tenant, sha256(raw));
        self.grant_consent(tenant, &hash).await?;
        let has_purpose = self.settings.purpose(tenant).await?.is_some();
        let keys = AddressKeys::load(&self.secret, tenant).await?;
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let found = with_confirm_hash(&transaction, &hash).await?;
        let lists = hold_lists(&transaction, found.iter().map(|row| row.list_id)).await?;
        let people =
            lock_subscribers(&transaction, found.iter().map(|row| row.subscriber_id)).await?;
        // Đọc lại sau khi khoá: người đó có thể vừa huỷ hay vừa được xoá.
        let mut confirmed = Vec::new();
        let mut log = Vec::new();
        let operation_id = Uuid::now_v7();
        for row in with_confirm_hash(&transaction, &hash).await? {
            let Some(list) = lists.iter().find(|list| list.id == row.list_id) else { continue };
            let Some(person) = people.iter().find(|person| person.id == row.subscriber_id) else {
                continue;
            };
            if row.confirm_expires_at.is_none_or(|until| until <= now) {
                continue;
            }
            confirmed.push(list.clone());
            if !row.awaits_answer() {
                continue;
            }
            let hashes = keys.hash(&person.email)?;
            if !has_purpose {
                // Đồng ý mới không dựa vào sổ của `privacy`: chữ đồng ý của danh sách là đủ.
                transaction
                    .update::<Subscription>()
                    .set(Subscription::NOTICE_VERSION, None)
                    .set(Subscription::NOTICE_TENANT_ID, None)
                    .set(Subscription::NOTICE_PURPOSE, None)
                    .filter(Subscription::ID.eq(row.id))
                    .exec()
                    .await?;
            }
            self.accept(&transaction, tenant, person, &row).await?;
            // Chính chủ địa chỉ vừa đồng ý lại: lời từ chối tất cả trước đó hết hiệu lực.
            self.lift_refusal(&transaction, tenant, &hashes).await?;
            let operation = Operation {
                id: operation_id,
                action: CONFIRMED,
                channel: "website",
                source: row.source.as_deref(),
                actor_id: None,
                requested_at: row.requested_at.unwrap_or(now),
                at: now,
            };
            let mut proof = operation.about(tenant, person, &hashes.current, &row, &list.name);
            proof.consent_text = row.consent_text.clone();
            proof.consent_version = row.consent_version;
            log.push(proof);
        }
        if confirmed.is_empty() {
            return Err(link_invalid());
        }
        // Chỉ phiên của chính người đó; không thì giữ liên kết đang có.
        if let Some(user) = principal.and_then(own_session) {
            transaction
                .update::<Subscriber>()
                .set(Subscriber::USER_ID, Some(user))
                .filter(Subscriber::ID.is_in(people.iter().map(|person| person.id)))
                .exec()
                .await?;
        }
        append(&transaction, log).await?;
        transaction.commit().await?;
        Ok(confirmed)
    }

    /// Đăng ký `row` thành đang nhận, kèm event.
    async fn accept(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        person: &Subscriber,
        row: &Subscription,
    ) -> Result<(), Error> {
        let now = Timestamp::now();
        transaction
            .update::<Subscription>()
            .set(Subscription::STATUS, SUBSCRIBED.to_owned())
            .set(Subscription::CONFIRMED_AT, Some(now))
            .set(Subscription::UNSUBSCRIBED_AT, None)
            .set(Subscription::UPDATED_AT, now)
            .filter(Subscription::ID.eq(row.id))
            .exec()
            .await?;
        // Người đang nhận chỉ vừa đồng ý lại: đăng ký không đổi.
        if row.status == SUBSCRIBED {
            return Ok(());
        }
        let event = events::Subscribed {
            org_id: row.org_id,
            list_id: row.list_id,
            subscriber_id: person.id,
        };
        let subject = events::subscriber_subject(person.id);
        self.outbox.record(transaction, tenant, Actor::public(), subject, &event).await
    }

    /// Gỡ các dòng chặn "từ chối mọi bản tin" của địa chỉ; dòng chặn vì lý do khác giữ nguyên.
    async fn lift_refusal(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        hashes: &Hashes,
    ) -> Result<(), Error> {
        let rows = transaction
            .find::<Blocked>()
            .filter(Blocked::EMAIL_HASH.is_in(hashes.all.clone()))
            .filter(Blocked::REASON.eq(REFUSED_ALL.to_owned()))
            .all()
            .await?;
        for row in rows {
            transaction.delete::<Blocked>().filter(Blocked::ID.eq(row.id)).exec().await?;
            let event = events::AddressUnblocked { org_id: row.org_id, blocked_id: row.id };
            let subject = events::blocked_subject(row.id);
            self.outbox.record(transaction, tenant, Actor::public(), subject, &event).await?;
        }
        Ok(())
    }

    /// Tên người gửi khách đã đặt, chưa đặt thì tên miền của website.
    pub(crate) async fn sender_or_site(&self, tenant: &TenantContext) -> Result<String, Error> {
        if let Some(name) = self.settings.sender_name(tenant).await? {
            return Ok(name);
        }
        let link = self.settings.confirm_link(tenant).await?;
        Ok(link.as_deref().map(host_of).unwrap_or("-").to_owned())
    }
}

/// Địa chỉ còn dòng "từ chối mọi bản tin".
async fn has_refused(transaction: &TenantTx, hashes: &Hashes) -> Result<bool, Error> {
    transaction
        .find::<Blocked>()
        .filter(Blocked::EMAIL_HASH.is_in(hashes.all.clone()))
        .filter(Blocked::REASON.eq(REFUSED_ALL.to_owned()))
        .exists()
        .await
}

/// Địa chỉ bị chặn vì lý do khác lời từ chối của chính họ.
async fn is_shut_out(transaction: &TenantTx, hashes: &Hashes) -> Result<bool, Error> {
    transaction
        .find::<Blocked>()
        .filter(Blocked::EMAIL_HASH.is_in(hashes.all.clone()))
        .filter(Blocked::REASON.ne(REFUSED_ALL.to_owned()))
        .exists()
        .await
}

/// Tính một lần đăng ký của địa chỉ mạng `ip`; quá trần thì 429.
pub(super) async fn count_network(tenant: &TenantContext, ip: Option<IpAddr>) -> Result<(), Error> {
    let sender = limits::by_network("newsletter.subscribe", ip);
    limits::check(tenant, &sender, SUBSCRIBE_PER_NETWORK_PER_HOUR, Duration::from_hours(1)).await
}

/// Lần hỏi xác nhận đang ghi: dòng chờ, băm của token trong thư, hạn của link.
struct Question<'a> {
    request: &'a Request,
    confirm_hash: &'a str,
    expires_at: Timestamp,
    /// Hỏi cả danh sách họ đang nhận: đồng ý trong sổ chung không có hay không còn hiệu lực.
    renew: bool,
}

/// Ghi câu hỏi "có nhận `list` không" cho `person` (đã khoá). `false`: họ đang nhận rồi, không hỏi. Trạng thái không đổi ở đây:
/// người đã từ chối vẫn là đã từ chối tới khi chính họ bấm link.
async fn ask(
    transaction: &TenantTx,
    tenant: &TenantContext,
    person: &Subscriber,
    list: &List,
    agreed: &Agreed,
    question: &Question<'_>,
    refused: bool,
) -> Result<bool, Error> {
    let now = Timestamp::now();
    let existing = transaction
        .find::<Subscription>()
        .filter(Subscription::LIST_ID.eq(list.id))
        .filter(Subscription::SUBSCRIBER_ID.eq(person.id))
        .one()
        .await?;
    let request = question.request;
    let notice_tenant_id = agreed.notice.as_ref().map(|notice| notice.tenant_id);
    let notice_purpose = agreed.notice.as_ref().map(|notice| notice.purpose.clone());
    match existing {
        Some(row) => {
            // Đang nhận nhờ đồng ý qua một mục đích mà khách nay không nối: hỏi lại, vì lúc gửi họ bị bỏ qua (`sending.rs`). Giữ dấu đó
            // tới khi họ bấm link: ai cũng gửi được email của người khác vào form.
            let stale = agreed.notice_version.is_none() && row.notice_version.is_some();
            if row.status == SUBSCRIBED && !question.renew && !stale && !refused {
                return Ok(false);
            }
            let notice_version =
                agreed.notice_version.or(row.notice_version.map(|_| FOREIGN_NOTICE));
            transaction
                .update::<Subscription>()
                .set(Subscription::CONFIRM_HASH, Some(question.confirm_hash.to_owned()))
                .set(Subscription::CONFIRM_EXPIRES_AT, Some(question.expires_at))
                .set(Subscription::CONSENT_TEXT, Some(agreed.consent_text.clone()))
                .set(Subscription::CONSENT_VERSION, Some(agreed.consent_version))
                .set(Subscription::NOTICE_VERSION, notice_version)
                .set(Subscription::NOTICE_TENANT_ID, notice_tenant_id)
                .set(Subscription::NOTICE_PURPOSE, notice_purpose)
                .set(Subscription::SOURCE, request.source.clone())
                .set(Subscription::REQUESTED_AT, Some(request.requested_at))
                .set(Subscription::UPDATED_AT, now)
                .filter(Subscription::ID.eq(row.id))
                .exec()
                .await?;
        }
        None => {
            let row = Subscription {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: list.org_id,
                list_id: list.id,
                subscriber_id: person.id,
                status: PENDING.to_owned(),
                confirm_hash: Some(question.confirm_hash.to_owned()),
                confirm_expires_at: Some(question.expires_at),
                consent_text: Some(agreed.consent_text.clone()),
                consent_version: Some(agreed.consent_version),
                notice_version: agreed.notice_version,
                notice_tenant_id,
                notice_purpose,
                source: request.source.clone(),
                requested_at: Some(request.requested_at),
                confirmed_at: None,
                unsubscribed_at: None,
                created_at: now,
                updated_at: now,
            };
            transaction.insert(row).exec().await?;
        }
    }
    Ok(true)
}

async fn with_confirm_hash(transaction: &TenantTx, hash: &str) -> Result<Vec<Subscription>, Error> {
    transaction
        .find::<Subscription>()
        .filter(Subscription::CONFIRM_HASH.eq(Some(hash.to_owned())))
        .order_asc(Subscription::ID)
        .all()
        .await
}

fn after(at: Timestamp, wait: Duration) -> Result<Timestamp, Error> {
    at.checked_add(wait).ok_or_else(|| Error::internal("a newsletter deadline is out of range"))
}

/// Chạy job [`ProcessSignup`].
pub(crate) struct ProcessSignupJob(Arc<NewsletterService>);

impl ProcessSignupJob {
    pub(crate) fn registration(service: Arc<NewsletterService>) -> JobRegistration {
        JobRegistration::new(ProcessSignup::KIND, Arc::new(ProcessSignupJob(service)))
    }
}

#[autoxide_kernel::async_trait]
impl JobHandler for ProcessSignupJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let input: ProcessSignup =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.process_signup(tenant, input.request_id).await
    }
}
