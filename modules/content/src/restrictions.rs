//! Ẩn bài / trang vì lý do pháp lý (yêu cầu của cơ quan, khiếu nại, tự phát hiện). Căn cứ và lý do thiết kế:
//! `docs/DECISIONS.md`, mục `content`, "Ẩn vì lý do pháp lý".
//!
//! Lệnh ẩn là một LỚP PHỦ, không phải trạng thái đăng mới: bản đã đăng nằm nguyên trong `content_published` với cờ
//! `restricted`, nên địa chỉ vẫn giữ chỗ (trả 451, không ai đăng đè lên), trang con vẫn chạy, và gỡ ẩn là hiện lại đúng bản
//! cũ. Mọi đường đọc công khai lọc cờ này bằng [`shown`].
//!
//! - Một mục có thể mang nhiều lệnh ẩn (hai cơ quan, một khiếu nại…): còn một lệnh chưa gỡ thì còn ẩn.
//! - Ảnh của mục thôi mở được bằng địa chỉ riêng của chúng (`closing.rs`), trừ ảnh bản ghi khác còn dùng: câu trả lời nêu những ảnh đó.
//! - Đang ẩn: không đăng, xoá, chuyển nút, dịch, xem trước công khai được (409 `content.entry_restricted`). Sửa nháp, gỡ,
//!   lưu trữ thì được: chúng không đưa nội dung trở lại.
//! - Sổ (`content_restriction`) giữ nguyên văn bản đang đăng lúc ẩn, sống lâu hơn mục, dọn sau hạn luật đặt
//!   (`api/takedown_law.rs`).
//! - Kiểm dữ liệu nhập và hạn là luật chung với các module khác ẩn trang công khai (`api/takedown.rs`).
//! - Ẩn là việc có hạn luật đặt nên chạy cả khi khách chỉ đọc hay nút đang khoá ([`scope::duty`]). Gỡ ẩn kèm đăng bản nháp là
//!   việc biên tập thường nên không có ngoại lệ đó.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::caller;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{TakedownRequest, check_erase_reason, check_lift, ensure_lift_basis};
use crate::closing;
use crate::entity::{Entry, EntryListing};
use crate::images::CheckedImages;
use crate::permissions::{
    CONTENT_PUBLISH, CONTENT_READ, CONTENT_RESTRICTIONS_LIFT, CONTENT_RESTRICTIONS_MANAGE,
};
use crate::public::PublishedListing;
use crate::publish::{Action, Published};
use crate::redirects::{AUTO, Redirect};
use crate::restrictions_events::{
    EntryRestricted, EntryRestrictionLifted, EntryVisibilityChanged, RestrictionContentErased,
    RestrictionSnapshot, order_subject,
};
use crate::schedules;
use crate::scope;
use crate::seo::{STAGE_PUBLISHED, SeoRow};
use crate::service::{EntryService, not_found};
use crate::tree;

/// Một lệnh ẩn.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_restriction", scope = tenant)]
pub(crate) struct Restriction {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub entry_id: Uuid,
    pub source: String,
    pub urgent: bool,
    pub reason: String,
    pub basis: String,
    /// Cơ quan yêu cầu, và cách yêu cầu tới ([`CHANNELS`]).
    pub authority: Option<String>,
    pub channel: Option<String>,
    pub reference: Option<String>,
    pub note: Option<String>,
    pub received_at: Timestamp,
    pub due_at: Timestamp,
    /// Ai ẩn / gỡ ẩn: giữ ID cả khi tài khoản đã xoá, tới hết hạn giữ sổ (luật bắt lưu người xử lý).
    pub restricted_by: Uuid,
    pub restricted_by_kind: String,
    pub created_at: Timestamp,
    pub kind: String,
    pub locale: String,
    pub title: String,
    /// Địa chỉ đã đăng lúc ẩn; `None` khi mục không đang đăng.
    pub published_path: Option<String>,
    pub lifted_at: Option<Timestamp>,
    pub lifted_by: Option<Uuid>,
    pub lifted_by_kind: Option<String>,
    pub lift_reason: Option<String>,
    /// Căn cứ được hiện lại; luôn có khi lệnh ẩn theo yêu cầu của cơ quan.
    pub lift_basis: Option<String>,
    /// Nguyên văn đã bị xoá sớm theo yêu cầu ([`EntryService::erase_restriction_content`]): lúc nào, ai, vì sao.
    pub content_erased_at: Option<Timestamp>,
    pub content_erased_by: Option<Uuid>,
    pub content_erased_by_kind: Option<String>,
    pub erase_reason: Option<String>,
}

/// Cùng bảng, chỉ cột nguyên văn: bản gốc tới hơn 512 KiB nên danh sách không kéo nó lên. Chỉ đọc.
#[derive(Record, Clone, Debug)]
#[record(table = "content_restriction", scope = tenant)]
pub(crate) struct RestrictionContent {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub content: Option<String>,
}

/// Việc gỡ ẩn, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct Lift {
    pub reason: String,
    /// Văn bản hay xác nhận cho phép hiện lại; bắt buộc khi lệnh ẩn theo yêu cầu của cơ quan (NĐ 147/2024 Điều 24 khoản 4: biện
    /// pháp ngăn chặn chỉ gỡ sau khi vi phạm đã được xử lý theo yêu cầu của cơ quan).
    pub basis: Option<String>,
    /// Đăng luôn bản nháp đã sửa.
    pub publish: bool,
}

/// Việc gỡ ẩn đã kiểm, cho [`EntryService::lift_in`].
struct Lifting<'a> {
    found: &'a Restriction,
    why: String,
    basis: Option<String>,
    expected: Option<Timestamp>,
    /// Ảnh của bản nháp, khi đăng luôn nó.
    images: Option<&'a CheckedImages>,
}

/// Lọc sổ.
#[derive(Debug, Clone, Default)]
pub(crate) struct RestrictionFilter {
    pub entry_id: Option<Uuid>,
    /// `true`: chỉ lệnh chưa gỡ; `false`: chỉ lệnh đã gỡ.
    pub active: Option<bool>,
}

/// Lệnh ẩn sau một việc, kèm phiên bản mới của mục (`If-Match` của việc kế tiếp).
#[derive(Debug, Clone)]
pub(crate) struct Restricted {
    pub restriction: Restriction,
    pub entry_version: Timestamp,
    /// Mục còn ẩn không (còn lệnh khác chưa gỡ).
    pub entry_restricted: bool,
    /// Bản dịch của mục mà người đọc vẫn thấy: (id, ngôn ngữ). Chúng là mục riêng nên phải ẩn từng bản; nêu ra để không sót
    /// trong hạn luật đặt.
    pub visible_translations: Vec<(Uuid, String)>,
    /// Ảnh của bản đang đăng mà ai có địa chỉ vẫn mở được sau lệnh ẩn: (id file, địa chỉ).
    pub visible_images: Vec<(Uuid, String)>,
}

/// Điều kiện của MỌI truy vấn công khai trên bản đã đăng: bỏ mục đang bị ẩn.
pub(crate) fn shown() -> Cond<PublishedListing> {
    Cond::all().with(PublishedListing::RESTRICTED.eq(false))
}

impl EntryService {
    /// Ẩn mục `entry_id`. Cần `content.restrictions.manage` và `content.read` ở nút của mục. `expected`: phiên bản mục
    /// (`If-Match`). Mục nháp / lưu trữ cũng ẩn được: chặn nó được đăng.
    pub(crate) async fn restrict(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        input: TakedownRequest,
        expected: Option<Timestamp>,
    ) -> Result<Restricted, Error> {
        let now = Timestamp::now();
        let input = input.check(now)?;
        let transaction = tenant.db().begin_write().await?;
        let entry = lock_entry(&transaction, entry_id).await?.ok_or_else(|| not_found(entry_id))?;
        scope::duty(principal, &transaction, &CONTENT_RESTRICTIONS_MANAGE, entry.org_id, || {
            not_found(entry_id)
        })
        .await?;
        if expected.is_some_and(|expected| expected != entry.updated_at) {
            return Err(version::changed());
        }
        let published =
            transaction.find::<Published>().filter(Published::ENTRY_ID.eq(entry_id)).one().await?;
        let content = match &published {
            Some(published) => Some(original(&transaction, published).await?),
            None => None,
        };
        let (content, image_ids) = content.unzip();
        let body = published.as_ref().map(|published| published.body.clone());
        let restriction = Restriction {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: entry.org_id,
            entry_id,
            source: input.source.as_str().to_owned(),
            urgent: input.source.urgent(),
            reason: input.reason,
            basis: input.basis,
            authority: input.authority,
            channel: input.channel,
            reference: input.reference,
            note: input.note,
            received_at: input.received_at,
            due_at: input.due_at,
            restricted_by: principal.user_id(),
            restricted_by_kind: caller::kind(principal).as_str().to_owned(),
            created_at: now,
            kind: entry.kind.clone(),
            locale: entry.locale.clone(),
            title: published.as_ref().map_or(&entry.title, |published| &published.title).clone(),
            published_path: published.map(|published| published.path),
            lifted_at: None,
            lifted_by: None,
            lifted_by_kind: None,
            lift_reason: None,
            lift_basis: None,
            content_erased_at: None,
            content_erased_by: None,
            content_erased_by_kind: None,
            erase_reason: None,
        };
        transaction.insert(restriction.clone()).exec().await?;
        if content.is_some() {
            transaction
                .update::<RestrictionContent>()
                .set(RestrictionContent::CONTENT, content)
                .filter(RestrictionContent::ID.eq(restriction.id))
                .exec()
                .await?;
        }
        mark(&transaction, entry_id, true, now).await?;
        closing::queue(&transaction, tenant, entry_id).await?;
        // Lịch đăng còn chờ đằng nào cũng hỏng (không đăng được mục đang ẩn): huỷ ngay để người hẹn thấy. Lịch gỡ thì giữ. Event huỷ lịch
        // nằm ở chủ đề của bài, cùng lúc với lệnh ẩn: ghi tên người làm là nói luôn ai ra lệnh, nên người làm là hệ thống.
        let (actor, publish) = (Actor::system(), Action::Publish);
        schedules::after_manual_change(
            self.outbox(),
            &transaction,
            tenant,
            actor,
            entry_id,
            publish,
        )
        .await?;
        let event = EntryRestricted(RestrictionSnapshot::of(&restriction, true));
        self.record_order(&transaction, tenant, principal, restriction.id, &event).await?;
        self.visibility_changed(&transaction, tenant, &entry).await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %entry_id, restriction_id = %restriction.id, source = %restriction.source, "content entry restricted");
        let image_ids = image_ids.unwrap_or_default();
        let visible_images =
            self.close_images(tenant, principal, entry_id, body.as_deref(), image_ids).await;
        // Chỉ để nhắc: đọc từ bản sao trễ một chút cũng được.
        let read = tenant.db().read();
        // Lệnh ẩn đã ghi xong: câu nhắc này hỏng thì vẫn trả lời thành công, không để người gọi tưởng bài chưa bị ẩn.
        let visible_translations = crate::public_load::translations(&read, entry_id)
            .await
            .inspect_err(|error| {
                tracing::warn!(entry_id = %entry_id, %error, "translations of a restricted entry not read");
            })
            .unwrap_or_default()
            .into_iter()
            .map(|other| (other.entry_id, other.locale))
            .collect();
        Ok(Restricted {
            restriction,
            entry_version: now,
            entry_restricted: true,
            visible_translations,
            visible_images,
        })
    }

    /// Gỡ lệnh ẩn `id`. Cần `content.restrictions.lift` (và `content.read`) ở nút của mục. `lift.publish`: đăng luôn bản nháp hiện tại (đã sửa) thay bản cũ, cùng transaction nên bản vi phạm không hiện lại giây nào; cần thêm
    /// `content.publish` và mọi luật đăng. `expected`: phiên bản của MỤC.
    pub(crate) async fn lift_restriction(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        lift: Lift,
        expected: Option<Timestamp>,
    ) -> Result<Restricted, Error> {
        let publish = lift.publish;
        let (why, basis) = check_lift(&lift.reason, lift.basis)?;
        let found = latest(tenant, id).await?;
        let entry_id = found.entry_id;
        // Trước transaction: hỏi `files` về ảnh của bản nháp, và mở chúng (chính lệnh ẩn đang đóng).
        let action = Action::Publish;
        let images = match publish {
            true => Some(self.images_to_lift(tenant, principal, &found).await?),
            false => None,
        };
        let lift = Lifting { found: &found, why, basis, expected, images: images.as_ref() };
        let lifted = self.lift_in(tenant, principal, lift).await;
        if let Some(images) = &images {
            self.after_change(tenant, principal, entry_id, action, images).await;
        }
        let (restriction, now, others, body) = lifted?;
        // Còn lý do khác để đóng (lệnh ẩn khác, mục đang lưu trữ) thì ảnh vẫn đóng.
        self.held().closer().settle_now(tenant, Actor::from(principal), entry_id).await;
        if let Some(body) = body {
            self.held().hold_body(tenant, principal, entry_id, &body, None).await;
        }
        Ok(Restricted {
            restriction,
            entry_version: now,
            entry_restricted: others,
            visible_translations: Vec::new(),
            visible_images: Vec::new(),
        })
    }

    /// Transaction của [`lift_restriction`](Self::lift_restriction). Trả lệnh ẩn đã gỡ, phiên bản mới của mục, mục còn ẩn không, và
    /// thân bài vừa đăng.
    async fn lift_in(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        lift: Lifting<'_>,
    ) -> Result<(Restriction, Timestamp, bool, Option<String>), Error> {
        let Lifting { found, why, basis, expected, images } = lift;
        let (id, entry_id, action) = (found.id, found.entry_id, Action::Publish);
        let publish = images.is_some();
        let hidden = || restriction_not_found(id);
        let transaction = tenant.db().begin_write().await?;
        if publish {
            tree::lock_if_page(&transaction, tenant, entry_id).await?;
        }
        // Khoá mục trước, đọc lệnh ẩn sau: hai người gỡ cùng lúc thì người sau thấy lệnh đã gỡ. Mục chỉ mất khi lệnh này đã
        // gỡ từ lâu (đang ẩn thì không xoá được).
        let entry = lock_entry(&transaction, entry_id).await?;
        let org = entry.as_ref().map_or(found.org_id, |entry| entry.org_id);
        scope::duty(principal, &transaction, &CONTENT_RESTRICTIONS_LIFT, org, hidden).await?;
        if publish {
            // Đăng bản đã sửa ở đây là việc của người chịu trách nhiệm đăng: `content.publish_own` không đủ, dù bài của mình.
            scope::write(principal, &transaction, &CONTENT_PUBLISH, org, hidden).await?;
        }
        let current = lock(&transaction, id).await?;
        let Some(entry) = entry.filter(|_| current.lifted_at.is_none()) else {
            return Err(already_lifted(id));
        };
        if expected.is_some_and(|expected| expected != entry.updated_at) {
            return Err(version::changed());
        }
        ensure_lift_basis(&current.source, basis.as_deref())?;
        let mut now = Timestamp::now();
        let restriction = transaction
            .update::<Restriction>()
            .set(Restriction::LIFTED_AT, Some(now))
            .set(Restriction::LIFTED_BY, Some(principal.user_id()))
            .set(Restriction::LIFTED_BY_KIND, Some(caller::kind(principal).as_str().to_owned()))
            .set(Restriction::LIFT_REASON, Some(why))
            .set(Restriction::LIFT_BASIS, basis)
            .filter(Restriction::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(hidden)?;
        let others = transaction
            .find::<Restriction>()
            .filter(Restriction::ENTRY_ID.eq(entry_id))
            .filter(Restriction::LIFTED_AT.is_null())
            .exists()
            .await?;
        mark(&transaction, entry_id, others, now).await?;
        closing::queue(&transaction, tenant, entry_id).await?;
        let event = EntryRestrictionLifted(RestrictionSnapshot::of(&restriction, others));
        self.record_order(&transaction, tenant, principal, id, &event).await?;
        self.visibility_changed(&transaction, tenant, &entry).await?;
        let mut body = None;
        if let Some(images) = images {
            // Còn lệnh ẩn khác thì chính luật đăng từ chối (409 `content.entry_restricted`) và cả việc gỡ này bị bỏ.
            let after = self
                .change_status_in(&transaction, tenant, principal, entry_id, action, None, images)
                .await?;
            now = after.updated_at;
            // Như đăng tay: lịch đăng hẹn trong lúc ẩn không còn việc gì.
            schedules::after_manual_change(
                self.outbox(),
                &transaction,
                tenant,
                Actor::from(principal),
                entry_id,
                action,
            )
            .await?;
            body = Some(after.body);
        }
        transaction.commit().await?;
        tracing::info!(entry_id = %entry_id, restriction_id = %id, still_restricted = others, "content restriction lifted");
        Ok((restriction, now, others, body))
    }

    /// Xoá hẳn nguyên văn (và tiêu đề, địa chỉ) giữ trong lệnh ẩn `id`, trước hạn: người bị xâm phạm đòi huỷ bỏ, hay chủ dữ liệu
    /// cá nhân đòi xoá. Phần còn lại của sổ ở lại, kèm ai xoá và vì sao. Lệnh ẩn còn hiệu lực thì không xoá được: vụ việc chưa
    /// xong mà mất chứng cứ. Đã xoá rồi thì không đổi gì. Bản đang đăng, bản nháp, phiên bản của mục
    /// là việc của các lệnh khác.
    pub(crate) async fn erase_restriction_content(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        why: &str,
    ) -> Result<Restriction, Error> {
        let why = check_erase_reason(why)?;
        let hidden = || restriction_not_found(id);
        let transaction = tenant.db().begin_write().await?;
        let found = lock(&transaction, id).await?;
        scope::duty(principal, &transaction, &CONTENT_RESTRICTIONS_LIFT, found.org_id, hidden)
            .await?;
        if found.content_erased_at.is_some() {
            transaction.rollback().await?;
            return Ok(found);
        }
        if found.lifted_at.is_none() {
            return Err(still_active(id));
        }
        transaction
            .update::<RestrictionContent>()
            .set(RestrictionContent::CONTENT, None)
            .filter(RestrictionContent::ID.eq(id))
            .exec()
            .await?;
        let after = transaction
            .update::<Restriction>()
            .set(Restriction::TITLE, String::new())
            .set(Restriction::PUBLISHED_PATH, None)
            .set(Restriction::CONTENT_ERASED_AT, Some(Timestamp::now()))
            .set(Restriction::CONTENT_ERASED_BY, Some(principal.user_id()))
            .set(
                Restriction::CONTENT_ERASED_BY_KIND,
                Some(caller::kind(principal).as_str().to_owned()),
            )
            .set(Restriction::ERASE_REASON, Some(why))
            .filter(Restriction::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(hidden)?;
        let event = RestrictionContentErased {
            org_id: after.org_id,
            restriction_id: id,
            entry_id: after.entry_id,
        };
        self.record_order(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await?;
        tracing::info!(restriction_id = %id, "content of a restriction erased");
        Ok(after)
    }

    /// Event về lệnh `order`, do `principal` làm.
    async fn record_order<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        order: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let (actor, subject) = (Actor::from(principal), order_subject(order));
        self.outbox().record(transaction, tenant, actor, subject, event).await
    }

    /// Event về chính mục vừa bị ẩn hay thôi ẩn. Người làm là hệ thống: ai xem được mục cũng thấy event này.
    async fn visibility_changed(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        entry: &Entry,
    ) -> Result<(), Error> {
        let event = EntryVisibilityChanged { org_id: entry.org_id, entry_id: entry.id };
        let (actor, subject) = (Actor::system(), crate::events::subject(entry.id));
        self.outbox().record(transaction, tenant, actor, subject, &event).await
    }

    /// Sổ trong phạm vi của người gọi ([`ledger_scope`]), mới nhất trước.
    pub(crate) async fn restrictions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &RestrictionFilter,
        page: &PageRequest,
    ) -> Result<Page<Restriction>, Error> {
        let read = tenant.db().read();
        let mut find = read.find::<Restriction>().filter(ledger_scope(principal)?);
        if let Some(entry_id) = filter.entry_id {
            find = find.filter(Restriction::ENTRY_ID.eq(entry_id));
        }
        match filter.active {
            Some(true) => find = find.filter(Restriction::LIFTED_AT.is_null()),
            Some(false) => find = find.filter(Restriction::LIFTED_AT.is_not_null()),
            None => {}
        }
        find.page(Restriction::ID, page).await
    }

    /// Lệnh ẩn `id` kèm nguyên văn bản đang đăng lúc ẩn (`None`: lúc đó mục không đang đăng).
    pub(crate) async fn restriction(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(Restriction, Option<Value>), Error> {
        let hidden = || restriction_not_found(id);
        let read = tenant.db().read_latest();
        let found = latest(tenant, id).await?;
        // Như danh sách: `content.read`, và một trong hai quyền về lệnh ẩn, ở nút của mục.
        scope::read(principal, &read, &CONTENT_READ, found.org_id, hidden).await?;
        if !scope::allows(principal, &read, &CONTENT_RESTRICTIONS_MANAGE, found.org_id).await? {
            scope::read(principal, &read, &CONTENT_RESTRICTIONS_LIFT, found.org_id, hidden).await?;
        }
        let content = read
            .find::<RestrictionContent>()
            .filter(RestrictionContent::ID.eq(id))
            .one()
            .await?
            .and_then(|row| row.content);
        let content = content.map(|raw| serde_json::from_str(&raw)).transpose();
        Ok((found, content.map_err(Error::internal)?))
    }
}

/// Chuyển hướng tự động `row` là địa chỉ cũ của mục đang bị ẩn thì không được sửa hay xoá: địa chỉ đó phải tiếp tục trả 451 (409
/// `content.entry_restricted`). Người gọi đã qua khâu kiểm quyền trên chính dòng này.
pub(crate) async fn keep_redirect(transaction: &TenantTx, row: &Redirect) -> Result<(), Error> {
    let Some(entry_id) = row.entry_id.filter(|_| row.source == AUTO) else { return Ok(()) };
    let hidden = transaction
        .find::<EntryListing>()
        .filter(EntryListing::ID.eq(entry_id))
        .filter(EntryListing::RESTRICTED.eq(true))
        .exists()
        .await?;
    if hidden { Err(entry_restricted(entry_id)) } else { Ok(()) }
}

/// Dòng sổ người gọi đọc được: có `content.read` VÀ (quyền ẩn HAY quyền gỡ ẩn) ở nút của mục — sổ mang nguyên văn bài, và người
/// chỉ được gỡ ẩn cũng phải tìm thấy lệnh cần gỡ. Thiếu hẳn một vế: 403.
fn ledger_scope(principal: &Principal) -> Result<Cond<Restriction>, Error> {
    const NO_OWNER: Option<Col<Restriction, Uuid>> = None;
    let readable = principal.scope(&CONTENT_READ, Restriction::ORG_ID, NO_OWNER)?;
    let manage = principal.scope(&CONTENT_RESTRICTIONS_MANAGE, Restriction::ORG_ID, NO_OWNER);
    let lift = principal.scope(&CONTENT_RESTRICTIONS_LIFT, Restriction::ORG_ID, NO_OWNER);
    let either = match (manage, lift) {
        (Ok(manage), Ok(lift)) => Cond::any().with(manage).with(lift),
        (Ok(one), Err(_)) | (Err(_), Ok(one)) => one,
        (Err(error), Err(_)) => return Err(error),
    };
    Ok(Cond::all().with(readable).with(either))
}

/// Đọc lệnh ẩn `id` ngoài transaction, bản mới nhất.
async fn latest(tenant: &TenantContext, id: Uuid) -> Result<Restriction, Error> {
    let read = tenant.db().read_latest();
    let found = read.find::<Restriction>().filter(Restriction::ID.eq(id)).one().await?;
    found.ok_or_else(|| restriction_not_found(id))
}

/// Khoá và đọc lệnh ẩn `id`.
async fn lock(transaction: &TenantTx, id: Uuid) -> Result<Restriction, Error> {
    let find = transaction.find::<Restriction>().filter(Restriction::ID.eq(id));
    find.for_update().one().await?.ok_or_else(|| restriction_not_found(id))
}

pub(crate) async fn lock_entry(transaction: &TenantTx, id: Uuid) -> Result<Option<Entry>, Error> {
    transaction.find::<Entry>().filter(Entry::ID.eq(id)).for_update().one().await
}

/// Đặt cờ ẩn trên mục (đổi phiên bản) và trên bản đã đăng.
async fn mark(
    transaction: &TenantTx,
    entry_id: Uuid,
    restricted: bool,
    now: Timestamp,
) -> Result<(), Error> {
    transaction
        .update::<Entry>()
        .set(Entry::RESTRICTED, restricted)
        .set(Entry::UPDATED_AT, now)
        .filter(Entry::ID.eq(entry_id))
        .exec()
        .await?;
    transaction
        .update::<Published>()
        .set(Published::RESTRICTED, restricted)
        .filter(Published::ENTRY_ID.eq(entry_id))
        .exec()
        .await?;
    Ok(())
}

/// Nguyên văn thứ người đọc thấy lúc ẩn, để giữ làm chứng cứ: bản đã đăng có thể bị thay hay mất sau khi gỡ ẩn. Kèm ID mọi ảnh của
/// nó.
async fn original(
    transaction: &TenantTx,
    published: &Published,
) -> Result<(String, Vec<Uuid>), Error> {
    let seo = transaction
        .find::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.eq(published.entry_id))
        .filter(SeoRow::STAGE.eq(STAGE_PUBLISHED.to_owned()))
        .one()
        .await?;
    let body: Value = serde_json::from_str(&published.body).map_err(Error::internal)?;
    let mut image_ids = crate::body::images_in(&body);
    image_ids.extend(seo.iter().flat_map(|seo| [seo.og_file_id, seo.featured_file_id]).flatten());
    image_ids.sort_unstable();
    image_ids.dedup();
    let original = json!({
        "title": published.title,
        "excerpt": published.excerpt,
        "body": body,
        "meta_title": seo.as_ref().map(|seo| &seo.meta_title),
        "meta_description": seo.as_ref().map(|seo| &seo.meta_description),
        "image_ids": image_ids,
        "published_at": published.published_at,
        "updated_at": published.updated_at,
    });
    Ok((original.to_string(), image_ids))
}

/// Việc bị chặn vì mục `id` đang ẩn.
pub(crate) fn entry_restricted(id: Uuid) -> Error {
    Error::conflict(
        "content.entry_restricted",
        "Entry `{id}` is hidden for legal reasons: lift the restriction first.",
    )
    .with_param("id", id)
}

fn already_lifted(id: Uuid) -> Error {
    Error::conflict("content.restriction_lifted", "Restriction `{id}` was already lifted.")
        .with_param("id", id)
}

fn still_active(id: Uuid) -> Error {
    Error::conflict(
        "content.restriction_active",
        "Restriction `{id}` is still in force, so its content must be kept; lift it first.",
    )
    .with_param("id", id)
}

pub(crate) fn restriction_not_found(id: Uuid) -> Error {
    Error::not_found("content.restriction_not_found", "There is no restriction `{id}`.")
        .with_param("id", id)
}
