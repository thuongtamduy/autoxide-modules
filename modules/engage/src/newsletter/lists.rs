//! Danh sách bản tin: tạo, sửa, xoá, đọc; danh sách công khai cho website.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use super::consent::{LIST_DELETED, Operation, append};
use super::entity::campaign_status::{DRAFT, FAILED, PAUSED, SCHEDULED, SENDING};
use super::entity::{Campaign, List, SUBSCRIBED, Subscriber, Subscription};
use super::events::{self, ListSnapshot};
use super::rules::{
    LISTS_MAX, NAME_MAX, TEXT_MAX, finish, key, line, list_exists, list_in_use, list_not_found,
    locale, text, too_many_lists,
};
use super::scope;
use super::service::NewsletterService;
use crate::find::search_text;
use crate::permissions::{NEWSLETTER_DELETE, NEWSLETTER_MANAGE, NEWSLETTER_READ};
use crate::row_version::next_version;

/// Danh sách mới, chưa kiểm.
#[derive(Debug)]
pub(crate) struct NewList {
    pub key: String,
    pub name: String,
    pub description: String,
    pub locale: String,
    pub public: bool,
    pub consent_text: String,
    /// `None`: nút duy nhất người gọi được ghi.
    pub org_id: Option<Uuid>,
}

/// Thay đổi một danh sách; `None` giữ nguyên. Khoá, ngôn ngữ và nút không đổi được: website, bằng chứng đồng ý và phạm vi
/// quyền đang dựa vào chúng.
#[derive(Debug, Default)]
pub(crate) struct ListChanges {
    pub name: Option<String>,
    pub description: Option<String>,
    pub public: Option<bool>,
    pub consent_text: Option<String>,
}

impl NewsletterService {
    pub(crate) async fn create_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewList,
    ) -> Result<List, Error> {
        let mut problems = Vec::new();
        let key = key(&input.key, "key", &mut problems);
        let name = line(&input.name, "name", NAME_MAX, &mut problems);
        let description = text(&input.description, "description", TEXT_MAX, false, &mut problems);
        let locale = locale(&input.locale, "locale", &mut problems);
        let consent = text(&input.consent_text, "consent_text", TEXT_MAX, true, &mut problems);
        finish(problems)?;
        let org = match input.org_id {
            Some(org) => org,
            None => principal
                .default_unit(&tenant.db().read_latest(), &NEWSLETTER_MANAGE)
                .await?
                .as_uuid(),
        };
        let now = Timestamp::now();
        let list = List {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            search_text: search_text(&[&name, &key]),
            key,
            name,
            description,
            locale,
            public: input.public,
            consent_text: consent,
            consent_version: 1,
            created_by: Some(principal.user_id()),
            created_at: now,
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &NEWSLETTER_MANAGE, scope::target(org)).await?;
        // Đếm rồi mới thêm: khoá theo nút để hai lệnh cùng lúc không cùng thấy còn chỗ.
        transaction.lock_key(&format!("engage.newsletter.lists:{org}")).await?;
        let count = transaction.find::<List>().filter(List::ORG_ID.eq(org)).count().await?;
        if count >= LISTS_MAX {
            return Err(too_many_lists());
        }
        transaction.insert(list.clone()).exec().await.map_err(|error| {
            if is_unique_violation(&error) { list_exists(&list.key) } else { error }
        })?;
        let event = events::ListCreated(Change::created(ListSnapshot::from(&list)));
        let subject = events::list_subject(list.id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await?;
        Ok(list)
    }

    pub(crate) async fn list_lists(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<List>, Error> {
        let scope = scope::within(principal, &NEWSLETTER_READ, List::ORG_ID)?;
        let read = tenant.db().read();
        read.find::<List>().filter(scope).page(List::ID, page).await
    }

    pub(crate) async fn get_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<List, Error> {
        let read = tenant.db().read_latest();
        let list = read.find::<List>().filter(List::ID.eq(id)).one().await?;
        let list = list.ok_or_else(|| list_not_found(id))?;
        scope::read(principal, &read, &NEWSLETTER_READ, list.org_id, || list_not_found(id)).await?;
        Ok(list)
    }

    /// Sửa danh sách. Đổi chữ đồng ý thì tăng phiên bản: người đăng ký sau đó đồng ý với chữ mới, bằng chứng cũ giữ chữ cũ.
    pub(crate) async fn update_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: ListChanges,
        expected: Option<Timestamp>,
    ) -> Result<List, Error> {
        let mut problems = Vec::new();
        let name = changes.name.map(|raw| line(&raw, "name", NAME_MAX, &mut problems));
        let description = changes
            .description
            .map(|raw| text(&raw, "description", TEXT_MAX, false, &mut problems));
        let consent = changes
            .consent_text
            .map(|raw| text(&raw, "consent_text", TEXT_MAX, true, &mut problems));
        finish(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before =
            scope::list_for_update(&transaction, principal, &NEWSLETTER_MANAGE, id).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        let mut after = before.clone();
        after.name = name.unwrap_or(after.name);
        after.search_text = search_text(&[&after.name, &after.key]);
        after.description = description.unwrap_or(after.description);
        after.public = changes.public.unwrap_or(after.public);
        if let Some(consent) = consent.filter(|consent| *consent != before.consent_text) {
            after.consent_text = consent;
            after.consent_version = before.consent_version.saturating_add(1);
        }
        after.updated_at = next_version(after.updated_at);
        transaction
            .update::<List>()
            .set(List::NAME, after.name.clone())
            .set(List::SEARCH_TEXT, after.search_text.clone())
            .set(List::DESCRIPTION, after.description.clone())
            .set(List::PUBLIC, after.public)
            .set(List::CONSENT_TEXT, after.consent_text.clone())
            .set(List::CONSENT_VERSION, after.consent_version)
            .set(List::UPDATED_AT, after.updated_at)
            .filter(List::ID.eq(id))
            .exec()
            .await?;
        let change = Change::updated(ListSnapshot::from(&before), ListSnapshot::from(&after));
        let subject = events::list_subject(id);
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                subject,
                &events::ListUpdated(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá danh sách và mọi đăng ký của nó. Nhật ký đồng ý giữ đủ hạn; người không còn đăng ký nào do job dọn xoá.
    pub(crate) async fn delete_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let list = scope::list_for_update(&transaction, principal, &NEWSLETTER_DELETE, id).await?;
        if expected.is_some_and(|expected| expected != list.updated_at) {
            return Err(version::changed());
        }
        // Đợt đang gửi hay sắp gửi cần danh sách; nháp thì xoá theo. Lệnh gửi cũng giữ dòng danh sách nên không chen vào được.
        let active = [SCHEDULED, SENDING, PAUSED].map(str::to_owned);
        let campaigns = transaction.find::<Campaign>().filter(Campaign::LIST_ID.eq(id));
        if campaigns.filter(Campaign::STATUS.is_in(active)).exists().await? {
            return Err(list_in_use());
        }
        let drafts = transaction
            .find::<Campaign>()
            .filter(Campaign::LIST_ID.eq(id))
            .filter(Campaign::STATUS.is_in([DRAFT.to_owned(), FAILED.to_owned()]))
            .order_asc(Campaign::ID)
            .for_update()
            .all()
            .await?;
        let gone = drafts.iter().map(|draft| draft.id);
        transaction.delete::<Campaign>().filter(Campaign::ID.is_in(gone)).exec().await?;
        for draft in drafts {
            let event = events::CampaignDeleted {
                org_id: draft.org_id,
                campaign_id: draft.id,
                list_id: id,
            };
            let (by, subject) = (Actor::from(principal), events::campaign_subject(draft.id));
            self.outbox.record(&transaction, tenant, by, subject, &event).await?;
        }
        self.close_proofs(&transaction, tenant, principal, &list).await?;
        transaction.delete::<Subscription>().filter(Subscription::LIST_ID.eq(id)).exec().await?;
        transaction.delete::<List>().filter(List::ID.eq(id)).exec().await?;
        let event = events::ListDeleted(Change::deleted(ListSnapshot::from(&list)));
        let subject = events::list_subject(id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await
    }

    /// Ghi vào nhật ký rằng danh sách `list` bị xoá lúc những người này đang nhận: hạn giữ bằng chứng tính từ hôm nay, không phải từ
    /// lúc họ đồng ý (có thể đã nhiều năm).
    async fn close_proofs(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        list: &List,
    ) -> Result<(), Error> {
        let now = Timestamp::now();
        let operation = Operation {
            id: Uuid::now_v7(),
            action: LIST_DELETED,
            channel: "other",
            source: None,
            actor_id: Some(principal.user_id()),
            requested_at: now,
            at: now,
        };
        let mut after = Uuid::nil();
        loop {
            let rows = transaction
                .find::<Subscription>()
                .filter(Subscription::LIST_ID.eq(list.id))
                .filter(Subscription::STATUS.eq(SUBSCRIBED.to_owned()))
                .filter(Subscription::SUBSCRIBER_ID.gt(after))
                .order_asc(Subscription::SUBSCRIBER_ID)
                .limit(500)
                .all()
                .await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.subscriber_id;
            let ids = rows.iter().map(|row| row.subscriber_id);
            let people = transaction.find::<Subscriber>().filter(Subscriber::ID.is_in(ids));
            let people: HashMap<Uuid, Subscriber> =
                people.all().await?.into_iter().map(|person| (person.id, person)).collect();
            let log = rows
                .iter()
                .filter_map(|row| {
                    let person = people.get(&row.subscriber_id)?;
                    let mut line =
                        operation.about(tenant, person, &person.email_hash, row, &list.name);
                    // Không khoá từng người: ai vừa được xoá dữ liệu thì email không được quay lại. HMAC đủ để tra.
                    line.email = None;
                    Some(line)
                })
                .collect();
            append(transaction, log).await?;
        }
    }

    /// Danh sách website cho người xem đăng ký.
    pub(crate) async fn public_lists(
        &self,
        tenant: &TenantContext,
        locale: Option<String>,
        org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<List>, Error> {
        let read = tenant.db().read();
        let mut find = read.find::<List>().filter(List::PUBLIC.eq(true));
        if let Some(locale) = locale {
            find = find.filter(List::LOCALE.eq(locale));
        }
        if let Some(org) = org {
            find = find.filter(List::ORG_ID.eq(org));
        }
        find.page(List::ID, page).await
    }
}
