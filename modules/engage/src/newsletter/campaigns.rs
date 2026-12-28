//! Đợt gửi: soạn, gửi, hẹn giờ, tạm dừng, tiếp tục, huỷ, xem trước, gửi thử. Gửi thật ở `sending.rs`.
//!
//! `engage.newsletter.manage` soạn được nháp nhưng không gửi được cho ai; gửi và hẹn cần `engage.newsletter.send` cùng `If-Match`,
//! nên thứ được gửi là đúng phiên bản người gửi đã đọc. Sửa một đợt đã hẹn thì nó về nháp: người có quyền gửi phải duyệt lại.

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, count};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::mail::Mail;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::version;
use uuid::Uuid;

use super::address::AddressKeys;
use super::compose::{self, bare_subject};
use super::entity::campaign_status::{CANCELED, DRAFT, FAILED, PAUSED, SCHEDULED, SENDING};
use super::entity::{Blocked, Campaign, Delivery, List, delivery_status};
use super::events;
use super::html::{TAGS_MAX, clean_html, squeeze_lines};
use super::rules::{campaign_not_found, finish, line, list_not_found, text, wrong_campaign_status};
use super::scope;
use super::service::{NewsletterService, hold_lists};
use super::settings::{PURPOSE, Sender};
use crate::find::search_text;
use crate::limits;
use crate::permissions::{NEWSLETTER_DELETE, NEWSLETTER_MANAGE, NEWSLETTER_READ, NEWSLETTER_SEND};
use crate::row_version::next_version;
use modules_common::contact;

const SUBJECT_MAX: usize = 150;
/// Thân chữ thuần và thân HTML (byte, trước và sau khi lọc) tối đa. Gmail cắt thư dài hơn khoảng 102 KB và giấu phần sau — đúng chỗ
/// của thông tin người gửi và các cách từ chối, thứ luật bắt người nhận phải thấy.
const TEXT_BODY_MAX: usize = 20_000;
const HTML_BODY_MAX: usize = 80 * 1024;
/// Giờ hẹn đã qua trong khoảng này là "gửi ngay" (đồng hồ máy người dùng lệch); xa hơn là gõ nhầm.
const PAST_GRACE: Duration = Duration::from_hours(1);
const MAX_AHEAD: Duration = Duration::from_days(366);
/// Số thư thử một người gửi trong một ngày.
const TESTS_PER_DAY: u32 = 20;

/// Đợt gửi mới, chưa kiểm.
#[derive(Debug)]
pub(crate) struct NewCampaign {
    pub list_id: Uuid,
    pub subject: String,
    pub body_text: String,
    pub body_html: Option<String>,
}

/// Thay đổi một đợt gửi; `None` giữ nguyên. `body_html` là chuỗi rỗng: bỏ thân HTML.
#[derive(Debug, Default)]
pub(crate) struct CampaignChanges {
    pub subject: Option<String>,
    pub body_text: Option<String>,
    pub body_html: Option<String>,
}

/// Tiến độ của một đợt gửi, tính theo người nhận.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Progress {
    pub pending: i64,
    pub sent: i64,
    pub skipped: i64,
    pub failed: i64,
}

/// Một lệnh đổi trạng thái.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Command {
    Send,
    Schedule(Timestamp),
    Pause,
    Resume,
    Cancel,
}

/// 409 kèm tên các cài đặt còn thiếu.
pub(crate) fn sender_incomplete(missing: &[&'static str]) -> Error {
    Error::conflict(
        "engage.newsletter_sender_incomplete",
        "Newsletters cannot be sent before these settings are set: {missing}.",
    )
    .with_param("missing", missing.join(", "))
}

impl NewsletterService {
    pub(crate) async fn create_campaign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewCampaign,
    ) -> Result<Campaign, Error> {
        let mut problems = Vec::new();
        let subject = checked_subject(&input.subject, &mut problems);
        let body_text = checked_text(&input.body_text, &mut problems);
        let body_html = input.body_html.as_deref().and_then(|raw| checked_html(raw, &mut problems));
        finish(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let lists = hold_lists(&transaction, [input.list_id]).await?;
        let list = lists.first().ok_or_else(|| list_not_found(input.list_id))?;
        let missing = || list_not_found(input.list_id);
        scope::write(&transaction, principal, &NEWSLETTER_MANAGE, list.org_id, missing).await?;
        let now = Timestamp::now();
        let campaign = Campaign {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: list.org_id,
            list_id: list.id,
            search_text: search_text(&[&subject]),
            subject,
            body_text,
            body_html,
            status: DRAFT.to_owned(),
            scheduled_at: None,
            run: 0,
            run_tenant_id: None,
            requested_by: None,
            error_code: None,
            started_at: None,
            audience_after: None,
            audience_ready: false,
            finished_at: None,
            created_by: Some(principal.user_id()),
            created_at: now,
            updated_at: now,
        };
        transaction.insert(campaign.clone()).exec().await?;
        let by = Actor::from(principal);
        self.record_campaign(&transaction, tenant, by, &campaign, DRAFT).await?;
        transaction.commit().await?;
        Ok(campaign)
    }

    pub(crate) async fn list_campaigns(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        list_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Campaign>, Error> {
        let scope = scope::within(principal, &NEWSLETTER_READ, Campaign::ORG_ID)?;
        let read = tenant.db().read();
        let mut find = read.find::<Campaign>().filter(scope);
        if let Some(list_id) = list_id {
            find = find.filter(Campaign::LIST_ID.eq(list_id));
        }
        find.page(Campaign::ID, page).await
    }

    pub(crate) async fn get_campaign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(Campaign, Progress), Error> {
        let campaign = self.readable_campaign(tenant, principal, &NEWSLETTER_READ, id).await?;
        let progress = progress_of(tenant, id).await?;
        Ok((campaign, progress))
    }

    /// Sửa nội dung. Chỉ nháp, đợt đã hẹn (về nháp, bỏ hẹn) và đợt hẹn hỏng.
    pub(crate) async fn update_campaign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: CampaignChanges,
        expected: Option<Timestamp>,
    ) -> Result<Campaign, Error> {
        let mut problems = Vec::new();
        let subject = changes.subject.map(|raw| checked_subject(&raw, &mut problems));
        let body_text = changes.body_text.map(|raw| checked_text(&raw, &mut problems));
        let body_html = changes.body_html.map(|raw| checked_html(&raw, &mut problems));
        finish(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before =
            campaign_for_update(&transaction, principal, &NEWSLETTER_MANAGE, id, expected).await?;
        if ![DRAFT, SCHEDULED, FAILED].contains(&before.status.as_str()) {
            return Err(wrong_campaign_status(&before.status));
        }
        let subject = subject.unwrap_or(before.subject);
        let after = Campaign {
            search_text: search_text(&[&subject]),
            subject,
            body_text: body_text.unwrap_or(before.body_text),
            body_html: body_html.unwrap_or(before.body_html),
            status: DRAFT.to_owned(),
            scheduled_at: None,
            requested_by: None,
            error_code: None,
            run: before.run.saturating_add(1),
            updated_at: next_version(before.updated_at),
            ..before
        };
        self.save_campaign(&transaction, tenant, principal, &after).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá đợt chưa gửi cho ai. Đợt đã gửi là bằng chứng (gửi gì, cho ai, lúc nào) nên không xoá được.
    pub(crate) async fn delete_campaign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let campaign =
            campaign_for_update(&transaction, principal, &NEWSLETTER_DELETE, id, expected).await?;
        if ![DRAFT, SCHEDULED, FAILED].contains(&campaign.status.as_str()) {
            return Err(wrong_campaign_status(&campaign.status));
        }
        transaction.delete::<Campaign>().filter(Campaign::ID.eq(id)).exec().await?;
        let event = events::CampaignDeleted {
            org_id: campaign.org_id,
            campaign_id: id,
            list_id: campaign.list_id,
        };
        let subject = events::campaign_subject(id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), subject, &event).await?;
        transaction.commit().await
    }

    /// Gửi, hẹn, tạm dừng, tiếp tục, huỷ. Hai lệnh cùng lúc chạy nối nhau ở dòng đợt gửi, bên sau thấy trạng thái mới.
    pub(crate) async fn command_campaign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        command: Command,
        expected: Option<Timestamp>,
    ) -> Result<Campaign, Error> {
        let now = Timestamp::now();
        if let Command::Schedule(at) = command {
            let early = now.checked_sub(PAST_GRACE).is_some_and(|earliest| at < earliest);
            let late = now.checked_add(MAX_AHEAD).is_some_and(|latest| at > latest);
            if early || late {
                return Err(Error::validation(vec![FieldError::new(
                    "at",
                    "range",
                    "must be a time from now to a year ahead",
                )]));
            }
        }
        let starts = matches!(command, Command::Send | Command::Schedule(_) | Command::Resume);
        let sender = if starts { Some(self.settings.sender(tenant).await?) } else { None };
        if starts {
            // Mục đích ở module `privacy` đặt sai thì không ai được nhận: báo ngay lúc bấm gửi.
            self.purpose(tenant).await?;
        }
        let transaction = tenant.db().begin_write().await?;
        // Danh sách trước đợt gửi: cùng thứ tự khoá với lệnh xoá danh sách, để đợt không bắt đầu trên danh sách đang bị xoá.
        let planned = transaction.find::<Campaign>().filter(Campaign::ID.eq(id)).one().await?;
        let list_id = planned.ok_or_else(|| campaign_not_found(id))?.list_id;
        let lists = hold_lists(&transaction, [list_id]).await?;
        let before =
            campaign_for_update(&transaction, principal, &NEWSLETTER_SEND, id, expected).await?;
        let allowed: &[&str] = match command {
            Command::Send | Command::Schedule(_) => &[DRAFT, SCHEDULED, FAILED],
            Command::Pause => &[SENDING],
            Command::Resume => &[PAUSED],
            Command::Cancel => &[SCHEDULED, SENDING, PAUSED],
        };
        if !allowed.contains(&before.status.as_str()) {
            return Err(wrong_campaign_status(&before.status));
        }
        if starts && lists.is_empty() {
            return Err(list_not_found(list_id));
        }
        if let Some(Err(missing)) = sender {
            return Err(sender_incomplete(&missing));
        }
        let mut after = Campaign {
            run: before.run.saturating_add(1),
            run_tenant_id: Some(tenant.id().as_uuid()),
            error_code: None,
            requested_by: None,
            updated_at: next_version(before.updated_at),
            ..before
        };
        let mut start_at = None;
        match command {
            Command::Send => {
                after.status = SENDING.to_owned();
                after.scheduled_at = None;
                after.started_at = Some(now);
            }
            Command::Schedule(at) => {
                after.status = SCHEDULED.to_owned();
                after.scheduled_at = Some(at);
                let snapshot =
                    serde_json::to_string(&principal.snapshot()).map_err(Error::internal)?;
                after.requested_by = Some(snapshot);
                start_at = Some(at.max(now));
            }
            Command::Pause => after.status = PAUSED.to_owned(),
            Command::Resume => after.status = SENDING.to_owned(),
            Command::Cancel => {
                after.status = CANCELED.to_owned();
                after.finished_at = Some(now);
                transaction
                    .update::<Delivery>()
                    .set(Delivery::STATUS, delivery_status::SKIPPED.to_owned())
                    .set(Delivery::REASON, Some("canceled".to_owned()))
                    .filter(Delivery::CAMPAIGN_ID.eq(id))
                    .filter(Delivery::STATUS.eq(delivery_status::PENDING.to_owned()))
                    .exec()
                    .await?;
            }
        }
        self.save_campaign(&transaction, tenant, principal, &after).await?;
        if starts {
            self.queue_run(&transaction, tenant, &after, start_at).await?;
        }
        transaction.commit().await?;
        Ok(after)
    }

    /// Lá thư như sẽ gửi, với token mẫu (link không dùng được).
    pub(crate) async fn preview_campaign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Mail, Error> {
        let campaign = self.readable_campaign(tenant, principal, &NEWSLETTER_READ, id).await?;
        self.sample(tenant, &campaign, "reader@example.com").await
    }

    /// Gửi thử tới người của chính mình: địa chỉ người gửi, hay địa chỉ trong cài đặt `engage.newsletter_test_emails`. Không gửi thử tới địa
    /// chỉ tuỳ ý được: với người nhận, thư thử là thư quảng cáo họ chưa đồng ý nhận.
    pub(crate) async fn test_campaign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        to: &str,
    ) -> Result<(), Error> {
        let campaign = self.readable_campaign(tenant, principal, &NEWSLETTER_SEND, id).await?;
        let sender = self.complete_sender(tenant).await?;
        let to = contact::normalized(to);
        let mut own = self.settings.test_emails(tenant).await?;
        own.push(sender.email);
        let Some(to) = to.filter(|to| own.contains(to)) else {
            return Err(Error::validation(vec![FieldError::new(
                "email",
                "not_allowed",
                "must be the sender's address or one of the tenant setting `engage.newsletter_test_emails`",
            )]));
        };
        // Người của mình cũng có quyền từ chối.
        let hashes = AddressKeys::load(&self.secret, tenant).await?.hash(&to)?;
        let read = tenant.db().read_latest();
        let refused = read.find::<Blocked>().filter(Blocked::EMAIL_HASH.is_in(hashes.all));
        if refused.exists().await? {
            return Err(Error::validation(vec![FieldError::new(
                "email",
                "blocked",
                "is in the do-not-send list",
            )]));
        }
        let who = principal.user_id();
        let day = Duration::from_days(1);
        limits::check(tenant, &format!("newsletter.test:{who}"), TESTS_PER_DAY, day).await?;
        let mail = self.sample(tenant, &campaign, &to).await?;
        self.mailer.send(tenant, mail).await
    }

    /// Cài đặt còn thiếu để gửi được; rỗng là sẵn sàng.
    pub(crate) async fn missing_settings(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<&'static str>, Error> {
        let mut missing = self.settings.sender(tenant).await?.err().unwrap_or_default();
        if self.purpose_is_broken(tenant).await? {
            missing.push(PURPOSE.name());
        }
        Ok(missing)
    }

    async fn sample(
        &self,
        tenant: &TenantContext,
        campaign: &Campaign,
        to: &str,
    ) -> Result<Mail, Error> {
        let sender = self.complete_sender(tenant).await?;
        let read = tenant.db().read_latest();
        let list = read.find::<List>().filter(List::ID.eq(campaign.list_id)).one().await?;
        let list = list.ok_or_else(|| list_not_found(campaign.list_id))?;
        let translations = &self.translations;
        Ok(compose::campaign_mail(translations, campaign, &list, &sender, to, "sample"))
    }

    async fn complete_sender(&self, tenant: &TenantContext) -> Result<Sender, Error> {
        self.settings.sender(tenant).await?.map_err(|missing| sender_incomplete(&missing))
    }

    /// Đợt `id` ở nút người gọi có `permission`; không thì 404.
    async fn readable_campaign(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &ScopedPermission,
        id: Uuid,
    ) -> Result<Campaign, Error> {
        let read = tenant.db().read_latest();
        let campaign = read.find::<Campaign>().filter(Campaign::ID.eq(id)).one().await?;
        let campaign = campaign.ok_or_else(|| campaign_not_found(id))?;
        let missing = || campaign_not_found(id);
        scope::read(principal, &read, permission, campaign.org_id, missing).await?;
        Ok(campaign)
    }

    /// Ghi đợt gửi sau thay đổi, kèm event.
    async fn save_campaign(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        after: &Campaign,
    ) -> Result<(), Error> {
        transaction
            .update::<Campaign>()
            .set(Campaign::SUBJECT, after.subject.clone())
            .set(Campaign::SEARCH_TEXT, after.search_text.clone())
            .set(Campaign::BODY_TEXT, after.body_text.clone())
            .set(Campaign::BODY_HTML, after.body_html.clone())
            .set(Campaign::STATUS, after.status.clone())
            .set(Campaign::SCHEDULED_AT, after.scheduled_at)
            .set(Campaign::RUN, after.run)
            .set(Campaign::RUN_TENANT_ID, after.run_tenant_id)
            .set(Campaign::REQUESTED_BY, after.requested_by.clone())
            .set(Campaign::ERROR_CODE, after.error_code.clone())
            .set(Campaign::STARTED_AT, after.started_at)
            .set(Campaign::FINISHED_AT, after.finished_at)
            .set(Campaign::UPDATED_AT, after.updated_at)
            .filter(Campaign::ID.eq(after.id))
            .exec()
            .await?;
        let by = Actor::from(principal);
        self.record_campaign(transaction, tenant, by, after, &after.status).await
    }
}

/// Khoá đợt `id`, kiểm quyền rồi mới kiểm phiên bản.
async fn campaign_for_update(
    transaction: &TenantTx,
    principal: &Principal,
    permission: &ScopedPermission,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Campaign, Error> {
    let campaign = transaction
        .find::<Campaign>()
        .filter(Campaign::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| campaign_not_found(id))?;
    let missing = || campaign_not_found(id);
    scope::write(transaction, principal, permission, campaign.org_id, missing).await?;
    if expected.is_some_and(|expected| expected != campaign.updated_at) {
        return Err(version::changed());
    }
    Ok(campaign)
}

async fn progress_of(tenant: &TenantContext, id: Uuid) -> Result<Progress, Error> {
    let read = tenant.db().read_latest();
    let rows: Vec<(String, i64)> = read
        .find::<Delivery>()
        .filter(Delivery::CAMPAIGN_ID.eq(id))
        .select((Delivery::STATUS, count()))
        .group_by(Delivery::STATUS)
        .all()
        .await?;
    let mut progress = Progress::default();
    for (status, number) in rows {
        match status.as_str() {
            delivery_status::SENT => progress.sent += number,
            delivery_status::SKIPPED => progress.skipped += number,
            delivery_status::FAILED => progress.failed += number,
            _ => progress.pending += number,
        }
    }
    Ok(progress)
}

fn checked_subject(raw: &str, problems: &mut Vec<FieldError>) -> String {
    line(bare_subject(raw), "subject", SUBJECT_MAX, problems)
}

fn checked_text(raw: &str, problems: &mut Vec<FieldError>) -> String {
    let text = text(raw, "body_text", TEXT_BODY_MAX, true, problems);
    // Bỏ khoảng trắng cuối dòng: dòng `-- ` là dấu mở chữ ký, ứng dụng thư gập hay làm mờ mọi thứ sau nó, tức cả chân thư.
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    squeeze_lines(&lines.join("\n"))
}

/// Thân HTML đã lọc; `None` khi người soạn không gửi gì. Có gửi mà lọc xong chẳng còn gì thì báo lỗi: im lặng là mất nội dung (vd một ghi
/// chú `<!--` không đóng nuốt cả bài).
fn checked_html(raw: &str, problems: &mut Vec<FieldError>) -> Option<String> {
    let too_big = |html: &str| html.len() > HTML_BODY_MAX || html.contains('\0');
    let clean = if too_big(raw) { None } else { clean_html(raw) };
    match clean {
        Some(clean) if !too_big(&clean) => {
            if clean.trim().is_empty() && !raw.trim().is_empty() {
                problems.push(FieldError::new(
                    "body_html",
                    "empty",
                    "contains nothing a mail can show: look for a comment or a tag that is not closed",
                ));
            }
            Some(clean).filter(|clean| !clean.trim().is_empty())
        }
        _ => {
            problems.push(
                FieldError::new(
                    "body_html",
                    "too_large",
                    "must be HTML of at most {max} bytes and {tags} tags",
                )
                .with_param("max", HTML_BODY_MAX)
                .with_param("tags", TAGS_MAX),
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn than_chu_khong_mo_chu_ky_va_than_html_khong_mat_im_lang() {
        let mut problems = Vec::new();
        assert_eq!(checked_text("Tin\n-- \nShop\t", &mut problems), "Tin\n--\nShop");
        assert_eq!(checked_html("  ", &mut problems), None);
        assert!(problems.is_empty());
        assert_eq!(checked_html("<!-- <b x --><p>Nội dung quan trọng</p>", &mut problems), None);
        assert_eq!(problems[0].code, "empty");
    }
}
