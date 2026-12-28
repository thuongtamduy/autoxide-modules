//! Người đăng ký phía quản trị: tìm, nhập danh sách; và danh sách không gửi.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::address::{AddressKeys, Hashes, checked};
use super::consent::{CONFIRMED, EVERY_LIST, IMPORTED, LIST_DELETED, Operation, append};
use super::entity::{
    Blocked, Consent, List, PENDING, SUBSCRIBED, Subscriber, Subscription, UNSUBSCRIBED,
};
use super::events;
use super::leave::Refusal;
use super::purpose::import_needs_consent;
use super::rules::{
    NAME_MAX, SOURCE_MAX, TEXT_MAX, blocked_not_found, finish, line, list_not_found, locale,
    optional_line, text,
};
use super::scope;
use super::service::{NewsletterService, hold_lists, lock_subscribers, subscriptions_of};
use crate::permissions::{NEWSLETTER_MANAGE, NEWSLETTER_READ};

/// Số người tối đa một lần nhập (cũng là trần phần tử một mảng JSON của core).
pub(crate) const IMPORT_MAX: usize = 1_000;
/// Báo tối đa chừng này lỗi một lần nhập.
const IMPORT_ERRORS_MAX: usize = 100;

#[derive(Debug, Default)]
pub(crate) struct SubscriberFilter {
    /// Một phần của email.
    pub email: Option<String>,
    pub list_id: Option<Uuid>,
    pub status: Option<String>,
}

/// Một người đăng ký kèm các đăng ký của họ.
#[derive(Debug)]
pub(crate) struct SubscriberView {
    pub person: Subscriber,
    pub subscriptions: Vec<Subscription>,
}

/// Một lần nhập, chưa kiểm.
#[derive(Debug)]
pub(crate) struct Import {
    /// Họ đã đồng ý ở đâu, bằng cách nào.
    pub consent_source: String,
    /// Chữ họ đã đồng ý.
    pub consent_text: String,
    pub consented_at: Timestamp,
    pub people: Vec<ImportedPerson>,
}

/// Bằng chứng đồng ý đã kiểm, chung cho mọi người của một lần nhập.
pub(super) struct Proof {
    source: String,
    text: String,
    at: Timestamp,
}

impl Proof {
    pub(super) fn check(
        source: &str,
        agreed: &str,
        at: Timestamp,
        problems: &mut Vec<FieldError>,
    ) -> Proof {
        if at > Timestamp::now() {
            problems.push(FieldError::new("consented_at", "future", "must not be in the future"));
        }
        Proof {
            source: line(source, "consent_source", SOURCE_MAX, problems),
            text: text(agreed, "consent_text", TEXT_MAX, true, problems),
            at,
        }
    }
}

#[derive(Debug)]
pub(crate) struct ImportedPerson {
    pub email: String,
    pub name: Option<String>,
    pub locale: Option<String>,
}

/// Kết quả nhập, tính theo địa chỉ.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ImportOutcome {
    pub added: usize,
    pub already_subscribed: usize,
    /// Đã từ chối danh sách này (hay yêu cầu xoá dữ liệu), hay đang bị chặn: không nhập lại.
    pub refused: usize,
}

impl NewsletterService {
    pub(crate) async fn list_subscribers(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: SubscriberFilter,
        page: &PageRequest,
    ) -> Result<Page<SubscriberView>, Error> {
        let scope = scope::within(principal, &NEWSLETTER_READ, Subscriber::ORG_ID)?;
        let mut problems = Vec::new();
        if let Some(status) = &filter.status
            && ![PENDING, SUBSCRIBED, UNSUBSCRIBED].contains(&status.as_str())
        {
            problems.push(FieldError::new(
                "status",
                "choice",
                "must be `pending`, `subscribed` or `unsubscribed`",
            ));
        }
        let email = optional_line(filter.email.as_deref(), "email", 254, &mut problems);
        finish(problems)?;
        let read = tenant.db().read();
        let mut find = read.find::<Subscriber>().filter(scope);
        if let Some(email) = email {
            find = find.filter(Subscriber::EMAIL.contains_verbatim(&email.to_lowercase()));
        }
        if filter.list_id.is_some() || filter.status.is_some() {
            let mut condition = Cond::all();
            if let Some(list_id) = filter.list_id {
                condition = condition.with(Subscription::LIST_ID.eq(list_id));
            }
            if let Some(status) = filter.status {
                condition = condition.with(Subscription::STATUS.eq(status));
            }
            let theirs = read.sub(Subscription::SUBSCRIBER_ID).filter(condition);
            find = find.filter(Subscriber::ID.exists_in(theirs, Subscription::SUBSCRIBER_ID));
        }
        let people = find.page(Subscriber::ID, page).await?;
        let ids: Vec<Uuid> = people.data.iter().map(|person| person.id).collect();
        self.note_read(tenant, principal, "engage.newsletter_subscriber", &ids).await?;
        // Đăng ký của cả trang trong một câu, không hỏi từng người.
        let mut rows: HashMap<Uuid, Vec<Subscription>> = HashMap::new();
        for row in read
            .find::<Subscription>()
            .filter(Subscription::SUBSCRIBER_ID.is_in(ids))
            .order_asc(Subscription::ID)
            .all()
            .await?
        {
            rows.entry(row.subscriber_id).or_default().push(row);
        }
        Ok(people.map(|person| SubscriberView {
            subscriptions: rows.remove(&person.id).unwrap_or_default(),
            person,
        }))
    }

    /// Nhập người đã đồng ý ở nơi khác vào danh sách `list_id`. Bắt buộc ghi họ đồng ý ở đâu, lúc nào, với chữ nào: đó là bằng
    /// chứng khi bị hỏi. Người đã từ chối danh sách này, đã yêu cầu xoá dữ liệu hay đang bị chặn thì bỏ qua.
    pub(crate) async fn import_subscribers(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        list_id: Uuid,
        input: Import,
    ) -> Result<ImportOutcome, Error> {
        self.may_import(tenant).await?;
        let mut problems = Vec::new();
        let Import { consent_source, consent_text, consented_at, people } = input;
        let proof = Proof::check(&consent_source, &consent_text, consented_at, &mut problems);
        if people.is_empty() || people.len() > IMPORT_MAX {
            problems.push(
                FieldError::new("subscribers", "length", "must hold 1 to {max} people")
                    .with_param("max", IMPORT_MAX),
            );
        }
        // Quá trần thì không đọc từng người.
        let rows = people.iter().take(IMPORT_MAX).enumerate();
        let rows = rows.map(|(index, person)| (format!("subscribers[{index}]"), person));
        let people = checked_people(rows, &mut problems);
        finish(problems)?;
        self.add_subscribers(tenant, principal, list_id, &proof, people, false).await
    }

    /// Khách nối bản tin với một mục đích của `privacy` thì không nhập hộ được: người nhập không đồng ý thay người đọc.
    pub(super) async fn may_import(&self, tenant: &TenantContext) -> Result<(), Error> {
        match self.settings.purpose(tenant).await? {
            Some(_) => Err(import_needs_consent()),
            None => Ok(()),
        }
    }

    /// Thêm `people` (đã kiểm, tối đa [`IMPORT_MAX`]) vào danh sách, trong một transaction. `dry_run`: làm thật rồi bỏ, để kết quả đúng như
    /// lúc nhập.
    pub(super) async fn add_subscribers(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        list_id: Uuid,
        proof: &Proof,
        people: Vec<NewPerson>,
        dry_run: bool,
    ) -> Result<ImportOutcome, Error> {
        let now = Timestamp::now();
        let keys = AddressKeys::load(&self.secret, tenant).await?;
        let mut hashed: Vec<(NewPerson, Hashes)> = Vec::with_capacity(people.len());
        for person in people {
            let hashes = keys.hash(&person.email)?;
            hashed.push((person, hashes));
        }

        let transaction = tenant.db().begin_write().await?;
        let lists = hold_lists(&transaction, [list_id]).await?;
        let list = lists.first().ok_or_else(|| list_not_found(list_id))?;
        let missing = || list_not_found(list_id);
        scope::write(&transaction, principal, &NEWSLETTER_MANAGE, list.org_id, missing).await?;
        let mut outcome = ImportOutcome::default();
        let shut_out = shut_out(&transaction, list, &hashed).await?;
        let total = hashed.len();
        hashed.retain(|(_, hashes)| !hashes.all.iter().any(|hash| shut_out.contains(hash)));
        outcome.refused = total - hashed.len();

        let subscribers = add_people(&transaction, tenant, list, &hashed, now).await?;
        // Hỏi lại sau khi đã khoá mọi người: ai vừa từ chối hay yêu cầu xoá dữ liệu trong lúc lệnh này chờ khoá thì cũng bỏ, và không
        // để lại dòng người vừa thêm.
        let shut_out = self::shut_out(&transaction, list, &hashed).await?;
        let late: HashSet<&str> = hashed
            .iter()
            .filter(|(_, hashes)| hashes.all.iter().any(|hash| shut_out.contains(hash)))
            .map(|(person, _)| person.email.as_str())
            .collect();
        let (late, subscribers): (Vec<_>, Vec<_>) =
            subscribers.into_iter().partition(|person| late.contains(person.email.as_str()));
        outcome.refused += late.len();
        let in_use = transaction.sub(Subscription::SUBSCRIBER_ID);
        transaction
            .delete::<Subscriber>()
            .filter(Subscriber::ID.is_in(late.into_iter().map(|person| person.id)))
            .filter(!Subscriber::ID.exists_in(in_use, Subscription::SUBSCRIBER_ID))
            .exec()
            .await?;
        let mut existing: HashMap<Uuid, Subscription> =
            subscriptions_of(&transaction, &subscribers)
                .await?
                .into_iter()
                .filter(|row| row.list_id == list.id)
                .map(|row| (row.subscriber_id, row))
                .collect();
        let operation = Operation {
            id: Uuid::now_v7(),
            action: IMPORTED,
            channel: "import",
            source: Some(&proof.source),
            actor_id: Some(principal.user_id()),
            requested_at: proof.at,
            at: now,
        };
        let (mut rows, mut waiting, mut log) = (Vec::new(), Vec::new(), Vec::new());
        for person in &subscribers {
            let row = match existing.remove(&person.id) {
                Some(row) if row.status == SUBSCRIBED => {
                    outcome.already_subscribed += 1;
                    continue;
                }
                // Đăng ký cũ mà nhật ký không còn lời từ chối: vẫn tôn trọng trạng thái đang lưu.
                Some(row) if row.status == UNSUBSCRIBED => {
                    outcome.refused += 1;
                    continue;
                }
                Some(row) => {
                    waiting.push(row.id);
                    row
                }
                None => {
                    let row = Subscription {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        org_id: list.org_id,
                        list_id: list.id,
                        subscriber_id: person.id,
                        status: SUBSCRIBED.to_owned(),
                        confirm_hash: None,
                        confirm_expires_at: None,
                        consent_text: None,
                        consent_version: None,
                        notice_version: None,
                        notice_tenant_id: None,
                        source: Some(proof.source.clone()),
                        requested_at: Some(proof.at),
                        confirmed_at: Some(now),
                        unsubscribed_at: None,
                        created_at: now,
                        updated_at: now,
                    };
                    rows.push(row.clone());
                    row
                }
            };
            let mut line = operation.about(tenant, person, &person.email_hash, &row, &list.name);
            line.consent_text = Some(proof.text.clone());
            log.push(line);
        }
        outcome.added = log.len();
        transaction.insert_many(rows).exec().await?;
        transaction
            .update::<Subscription>()
            .set(Subscription::STATUS, SUBSCRIBED.to_owned())
            .set(Subscription::CONFIRM_HASH, None)
            .set(Subscription::CONFIRM_EXPIRES_AT, None)
            .set(Subscription::CONFIRMED_AT, Some(now))
            // Chỉ nhập được khi khách không nối mục đích nào: bằng chứng nay là phiếu đồng ý, không phải thông báo họ đọc lúc điền form.
            .set(Subscription::NOTICE_VERSION, None)
            .set(Subscription::NOTICE_TENANT_ID, None)
            .set(Subscription::UPDATED_AT, now)
            .filter(Subscription::ID.is_in(waiting))
            .exec()
            .await?;
        append(&transaction, log).await?;
        if outcome.added > 0 {
            let event =
                events::Imported { org_id: list.org_id, list_id: list.id, added: outcome.added };
            let subject = events::list_subject(list.id);
            self.outbox
                .record(&transaction, tenant, Actor::from(principal), subject, &event)
                .await?;
        }
        if dry_run {
            transaction.rollback().await?;
        } else {
            transaction.commit().await?;
        }
        Ok(outcome)
    }

    pub(crate) async fn list_blocked(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: Option<String>,
        page: &PageRequest,
    ) -> Result<Page<Blocked>, Error> {
        let scope = scope::within(principal, &NEWSLETTER_READ, Blocked::ORG_ID)?;
        let mut problems = Vec::new();
        let email = email.as_deref().and_then(|raw| checked(raw, "email", &mut problems));
        finish(problems)?;
        let hashes = match email {
            Some(email) => Some(AddressKeys::load(&self.secret, tenant).await?.hash(&email)?),
            None => None,
        };
        let read = tenant.db().read();
        let mut find = read.find::<Blocked>().filter(scope);
        if let Some(hashes) = hashes {
            find = find.filter(Blocked::EMAIL_HASH.is_in(hashes.all));
        }
        let found = find.page(Blocked::ID, page).await?;
        let ids: Vec<Uuid> = found.data.iter().map(|row| row.id).collect();
        self.note_read(tenant, principal, "engage.newsletter_blocked", &ids).await?;
        // Bản chép từ khách cũ mà email chưa kịp bỏ (`homes.rs`): người của khách này không được thấy.
        Ok(found.map(|row| match row.org_id == row.set_at_org_id {
            true => row,
            false => Blocked { email: None, note: None, created_by: None, ..row },
        }))
    }

    /// Thêm địa chỉ vào danh sách không gửi (người quản trị). Đã có thì trả dòng đang có.
    pub(crate) async fn block_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        email: &str,
        note: Option<String>,
        org: Option<Uuid>,
    ) -> Result<Blocked, Error> {
        let mut problems = Vec::new();
        let email = checked(email, "email", &mut problems).unwrap_or_default();
        let note = optional_line(note.as_deref(), "note", SOURCE_MAX, &mut problems);
        finish(problems)?;
        let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&email)?;
        let org = match org {
            Some(org) => org,
            None => principal
                .default_unit(&tenant.db().read_latest(), &NEWSLETTER_MANAGE)
                .await?
                .as_uuid(),
        };
        let mut by = Refusal::by_reader(&email, hashes, "other", "");
        by.note = note;
        by.actor = Actor::from(principal);
        by.actor_id = Some(principal.user_id());
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &NEWSLETTER_MANAGE, scope::target(org)).await?;
        self.block(&transaction, tenant, org, "manual", &by).await?;
        let row = transaction
            .find::<Blocked>()
            .filter(Blocked::ORG_ID.eq(org))
            .filter(Blocked::EMAIL_HASH.is_in(by.hashes.all))
            .filter(Blocked::REASON.eq("manual".to_owned()))
            .one()
            .await?
            .ok_or_else(|| Error::internal("a blocked address vanished while being added"))?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Bỏ một dòng khỏi danh sách không gửi. Người đó chỉ nhận lại thư nếu còn (hay lại có) đăng ký đang hiệu lực.
    pub(crate) async fn unblock_address(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<Blocked>()
            .filter(Blocked::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| blocked_not_found(id))?;
        let missing = || blocked_not_found(id);
        scope::write(&transaction, principal, &NEWSLETTER_MANAGE, row.org_id, missing).await?;
        transaction.delete::<Blocked>().filter(Blocked::ID.eq(id)).exec().await?;
        let event = events::AddressUnblocked { org_id: row.org_id, blocked_id: id };
        let subject = events::blocked_subject(id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await
    }
}

/// Một người sắp nhập, đã kiểm.
pub(super) struct NewPerson {
    email: String,
    name: Option<String>,
    locale: Option<String>,
}

/// Kiểm mọi người, bỏ địa chỉ lặp. `people` kèm tên trường của từng người, để lỗi nói đúng chỗ. Kết quả xếp theo địa chỉ: hai lần nhập cùng lúc
/// chèn cùng email mà khác thứ tự thì kẹt nhau, cùng thứ tự thì chỉ chờ nhau.
pub(super) fn checked_people<'a>(
    people: impl Iterator<Item = (String, &'a ImportedPerson)>,
    problems: &mut Vec<FieldError>,
) -> Vec<NewPerson> {
    let mut seen = HashSet::new();
    let mut checked_people = Vec::new();
    for (field, person) in people {
        if problems.len() >= IMPORT_ERRORS_MAX {
            break;
        }
        let at = |name: &str| format!("{field}.{name}");
        let email = checked(&person.email, &at("email"), problems);
        let name = optional_line(person.name.as_deref(), &at("name"), NAME_MAX, problems);
        let locale = person.locale.as_deref().map(|raw| locale(raw, &at("locale"), problems));
        if let Some(email) = email
            && seen.insert(email.clone())
        {
            checked_people.push(NewPerson { email, name, locale });
        }
    }
    checked_people.sort_by(|one, other| one.email.cmp(&other.email));
    checked_people
}

/// HMAC của những người không được nhập vào `list`: đang bị chặn, hay việc cuối cùng nhật ký ghi về họ (ở danh sách này hay với mọi
/// danh sách) là từ chối hoặc yêu cầu xoá.
async fn shut_out(
    transaction: &TenantTx,
    list: &List,
    people: &[(NewPerson, Hashes)],
) -> Result<HashSet<String>, Error> {
    let hashes: Vec<String> =
        people.iter().flat_map(|(_, hashes)| hashes.all.iter().cloned()).collect();
    let blocked: Vec<(String,)> = transaction
        .find::<Blocked>()
        .filter(Blocked::EMAIL_HASH.is_in(hashes.clone()))
        .select((Blocked::EMAIL_HASH,))
        .all()
        .await?;
    let mut last: HashMap<String, (Timestamp, bool)> = HashMap::new();
    let history: Vec<(String, String, Timestamp)> = transaction
        .find::<Consent>()
        .filter(Consent::EMAIL_HASH.is_in(hashes))
        .filter(Consent::LIST_ID.is_in([list.id, EVERY_LIST]))
        .select((Consent::EMAIL_HASH, Consent::ACTION, Consent::AT))
        .all()
        .await?;
    for (hash, action, at) in history {
        let refused = ![CONFIRMED, IMPORTED, LIST_DELETED].contains(&action.as_str());
        let latest = last.entry(hash).or_insert((at, refused));
        // Cùng lúc thì lời từ chối thắng.
        if at > latest.0 || (at == latest.0 && refused) {
            *latest = (at, refused);
        }
    }
    let refused = last.into_iter().filter(|(_, (_, refused))| *refused).map(|(hash, _)| hash);
    Ok(blocked.into_iter().map(|(hash,)| hash).chain(refused).collect())
}

/// Thêm những người chưa có ở nút của `list`, rồi khoá và trả tất cả.
async fn add_people(
    transaction: &TenantTx,
    tenant: &TenantContext,
    list: &List,
    people: &[(NewPerson, Hashes)],
    now: Timestamp,
) -> Result<Vec<Subscriber>, Error> {
    let rows = people.iter().map(|(person, hashes)| Subscriber {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: list.org_id,
        email: person.email.clone(),
        email_hash: hashes.current.clone(),
        name: person.name.clone(),
        locale: person.locale.clone().unwrap_or_else(|| list.locale.clone()),
        user_id: None,
        created_at: now,
        updated_at: now,
    });
    transaction
        .insert_many(rows)
        .on_conflict_do_nothing([
            Subscriber::TENANT_ID.key(),
            Subscriber::ORG_ID.key(),
            Subscriber::EMAIL.key(),
        ])
        .exec()
        .await?;
    let found: Vec<(Uuid,)> = transaction
        .find::<Subscriber>()
        .filter(Subscriber::ORG_ID.eq(list.org_id))
        .filter(Subscriber::EMAIL.is_in(people.iter().map(|(person, _)| person.email.clone())))
        .select((Subscriber::ID,))
        .all()
        .await?;
    let ids: Vec<Uuid> = found.into_iter().map(|(id,)| id).collect();
    // Đánh dấu "vừa dùng" để job dọn không xoá người đang được thêm đăng ký.
    let people = lock_subscribers(transaction, ids.clone()).await?;
    transaction
        .update::<Subscriber>()
        .set(Subscriber::UPDATED_AT, now)
        .filter(Subscriber::ID.is_in(ids))
        .exec()
        .await?;
    Ok(people)
}
