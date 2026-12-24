//! Nhãn nội dung do AI tạo (bảng `content_entry_ai`) và quyền `_own` của agent.
//!
//! Căn cứ và lý do từng luật: `docs/DECISIONS.md`, mục `content` (Luật Trí tuệ nhân tạo 134/2025/QH15 Điều 11, Nghị
//! định 142/2026/NĐ-CP Điều 17–18). Tóm tắt:
//! - Nhãn của bản nháp: `none`, `ai_assisted` (AI hỗ trợ), `ai_generated` (AI tạo phần lớn). Lúc đăng, nhãn chép sang
//!   bản đã đăng cùng `ai_reviewed` (một NGƯỜI đã đăng — duyệt — bản đó); endpoint công khai trả cả hai.
//! - Bên gọi không phải người (agent qua API key / OAuth, tài khoản dịch vụ, app…) hay gọi qua tool MCP: mục nó tạo
//!   mang `ai_generated`; nội dung nó sửa (tiêu đề, slug, tóm tắt, thân bài, SEO) nâng nhãn lên `ai_generated`.
//! - Nhãn chỉ hạ được bởi một người có `content.publish` (người chịu trách nhiệm đăng); agent không bao giờ hạ được.
//! - Mục `ai_generated` chỉ một người đăng được: agent (kể cả có `content.publish`) phải gửi duyệt (`review.rs`).
//! - Hồ sơ tác giả và chữ của chuyên mục / thẻ (mỗi ngôn ngữ một nhãn) hiện ngay trên website, không có bản nháp: nhãn
//!   nằm trên chính dòng đó ([`live_label`]), cùng luật nâng / hạ; không có bước duyệt nên không có `ai_reviewed`.
//! - `content.write_own` / `content.delete_own`: chỉ mục do CHÍNH bên gọi tạo — cùng tài khoản, cùng khoá API, cùng loại
//!   bên gọi; mục tạo trước migration m0012 không có dòng nên không ai "sở hữu" theo nghĩa này.
//!
//! Thứ tự khoá: mọi đường ghi dòng `content_entry_ai` khoá dòng mục (`content_entry`, `FOR UPDATE`) trước, nên chạy
//! lần lượt với sửa / đăng / xoá mục và không kẹt nhau. Riêng xoá tài khoản ([`forget_user`]) sửa các dòng này không
//! khoá mục: nó khoá chúng sau cùng rồi commit ngay, không chờ khoá nào khác, nên cũng không kẹt.

use autoxide_kernel::access::{ActorKind, Principal, ScopedPermission};
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Change, Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use uuid::Uuid;

use crate::entity::Entry;
use crate::permissions::{
    CONTENT_DELETE, CONTENT_DELETE_OWN, CONTENT_PUBLISH, CONTENT_READ, CONTENT_WRITE,
    CONTENT_WRITE_OWN,
};
use crate::publish::PUBLISHED;
use crate::publish_own::PublishRight;
use crate::scope;
use crate::service::{EntryService, not_found};

/// Nhãn AI của một mục. Thứ tự khai là thứ tự "mạnh dần": so sánh được (`Generated > Assisted > None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AiLabel {
    None,
    Assisted,
    Generated,
}

impl AiLabel {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            AiLabel::None => "none",
            AiLabel::Assisted => "ai_assisted",
            AiLabel::Generated => "ai_generated",
        }
    }

    /// Đọc giá trị đã lưu. Giá trị lạ (sửa tay database) coi như `ai_generated`: thà báo thừa còn hơn thiếu nhãn.
    pub(crate) fn stored(raw: &str) -> Self {
        match raw {
            "none" => AiLabel::None,
            "ai_assisted" => AiLabel::Assisted,
            _ => AiLabel::Generated,
        }
    }

    /// Nhãn (tuỳ chọn) ở đầu vào API / tool, trường `field`: sai thì ghi lỗi vào `problems`.
    pub(crate) fn check(
        raw: Option<&str>,
        field: &'static str,
        problems: &mut Vec<FieldError>,
    ) -> Option<Self> {
        let raw = raw?;
        let label = AiLabel::parse(raw);
        if label.is_none() {
            problems.push(FieldError::new(
                field,
                "one_of",
                "must be `none`, `ai_assisted` or `ai_generated`",
            ));
        }
        label
    }

    /// Đọc từ đầu vào API; sai thì `None` (handler báo lỗi trường).
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "none" => Some(AiLabel::None),
            "ai_assisted" => Some(AiLabel::Assisted),
            "ai_generated" => Some(AiLabel::Generated),
            _ => None,
        }
    }
}

/// Website có phải thông báo nhãn `label` lúc `at` không (luật đang hiệu lực lúc đó). Bảng luật ở `api.rs`: `catalog` dùng chung.
pub(crate) fn notice_required(label: AiLabel, at: Timestamp) -> bool {
    crate::api::ai_notice_required(label.as_str(), at)
}

/// Chữ thông báo cho người đọc ở nơi module tự dựng chữ hiển thị (feed Atom): tiếng Việt khi ngôn ngữ chính là `vi`,
/// còn lại tiếng Anh. `None` với nhãn `none`. Chữ cố định trong code, không lấy từ dữ liệu người dùng.
pub(crate) fn notice_text(label: AiLabel, locale: &str) -> Option<&'static str> {
    let vietnamese =
        locale.split(['-', '_']).next().is_some_and(|primary| primary.eq_ignore_ascii_case("vi"));
    match (label, vietnamese) {
        (AiLabel::None, _) => None,
        (AiLabel::Generated, true) => Some("Nội dung do AI tạo"),
        (AiLabel::Generated, false) => Some("AI-generated content"),
        (AiLabel::Assisted, true) => Some("Nội dung có AI hỗ trợ"),
        (AiLabel::Assisted, false) => Some("AI-assisted content"),
    }
}

/// Dòng nhãn của một mục. Mục tạo trước migration m0012 không có dòng: nhãn `none`, không ai sở hữu theo `_own`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry_ai", scope = tenant)]
pub(crate) struct EntryAi {
    #[record(primary_key)]
    pub entry_id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    /// Nhãn bản nháp ([`AiLabel::as_str`]).
    pub label: String,
    /// Loại bên gọi lúc tạo (`ActorKind::as_str`: `user`, `agent`…); `unknown` khi dòng được thêm sau.
    pub creator_kind: String,
    /// Khoá API đã tạo mục; `None`: tạo trong phiên đăng nhập (hay OAuth).
    pub creator_key_id: Option<Uuid>,
    /// Đang chờ duyệt (`review.rs`).
    pub review_pending: bool,
    pub review_requested_at: Option<Timestamp>,
    /// Người gửi duyệt. Chỉ giữ ID; thành `NULL` khi tài khoản bị xoá.
    pub review_requested_by: Option<Uuid>,
    pub updated_at: Timestamp,
}

impl EntryAi {
    pub(crate) fn label(&self) -> AiLabel {
        AiLabel::stored(&self.label)
    }

    /// Dòng mới cho mục chưa có dòng (mục cũ): không biết ai tạo.
    pub(crate) fn blank(
        tenant: &TenantContext,
        entry_id: Uuid,
        org_id: Uuid,
        now: Timestamp,
    ) -> Self {
        EntryAi {
            entry_id,
            tenant_id: TenantKey::new(tenant.id()),
            org_id,
            label: AiLabel::None.as_str().to_owned(),
            creator_kind: UNKNOWN_CREATOR.to_owned(),
            creator_key_id: None,
            review_pending: false,
            review_requested_at: None,
            review_requested_by: None,
            updated_at: now,
        }
    }
}

const UNKNOWN_CREATOR: &str = "unknown";

/// Bên gọi là một người (đăng nhập hay API key loại `human`; nhân viên hỗ trợ)? Agent, tài khoản dịch vụ, app, SCIM,
/// job hệ thống thì không — họ không "duyệt" được theo nghĩa của luật.
pub(crate) fn is_person(principal: &Principal) -> bool {
    matches!(principal.actor_kind(), ActorKind::Human | ActorKind::Support)
}

/// Tool MCP: bên gọi qua MCP là một AI agent dù dùng API key loại `human` (client OAuth đã là agent ở core). Tool ghi của
/// module gọi hàm này trước khi gọi service, nên nội dung tạo / sửa qua MCP mang nhãn AI và không tính là người duyệt.
// Trả `Principal` mới (by value): `with_actor_kind` tiêu thụ `self`; bên gọi không cần bản cũ nữa.
pub(crate) fn via_tool(principal: Principal) -> Principal {
    // Mọi bên "là người" (kể cả nhân viên hỗ trợ) gọi qua MCP đều thành agent.
    if is_person(&principal) { principal.with_actor_kind(ActorKind::Agent) } else { principal }
}

/// Dòng nhãn của mục `entry_id` trong `transaction`.
pub(crate) async fn find(transaction: &TenantTx, entry_id: Uuid) -> Result<Option<EntryAi>, Error> {
    transaction.find::<EntryAi>().filter(EntryAi::ENTRY_ID.eq(entry_id)).one().await
}

/// Mục `entry` (đã khoá) do chính bên gọi tạo: cùng tài khoản, cùng khoá API (hay cùng không có), cùng loại bên gọi.
pub(crate) fn owns(principal: &Principal, entry: &Entry, row: Option<&EntryAi>) -> bool {
    entry.created_by == Some(principal.user_id())
        && row.is_some_and(|row| {
            row.creator_key_id == principal.api_key_id()
                && row.creator_kind == principal.actor_kind().as_str()
        })
}

/// Được tạo mục ở nút `org` (gọi trong transaction ghi): `content.write`, hay `content.write_own` (mục mới luôn là của
/// mình) ở nút đó. Đặt trang mới dưới một trang cha (`under_parent`) cần `content.write`: trang con chặn xoá trang cha và
/// đi theo địa chỉ của nó, nên chỉ `_own` không được gắn mục vào trang của người khác.
pub(crate) async fn require_create(
    transaction: &TenantTx,
    principal: &Principal,
    org: Uuid,
    under_parent: bool,
) -> Result<(), Error> {
    let full = principal.require_write_at(transaction, &CONTENT_WRITE, scope::target(org)).await;
    if full.is_ok() || under_parent {
        return full;
    }
    let own = principal.require_write_at(transaction, &CONTENT_WRITE_OWN, scope::target(org)).await;
    // Cả hai đều không được: báo lỗi của `content.write` nếu người gọi có nó ở đâu đó (lỗi phạm vi rõ nghĩa hơn).
    if own.is_err() && principal.may_attempt(&CONTENT_WRITE).is_ok() { full } else { own }
}

/// Permission dùng để chọn nút mặc định cho mục mới: `content.write` nếu người gọi có nó ở đâu đó, không thì
/// `content.write_own`.
pub(crate) fn create_permission(principal: &Principal) -> &'static ScopedPermission {
    if principal.may_attempt(&CONTENT_WRITE).is_ok() { &CONTENT_WRITE } else { &CONTENT_WRITE_OWN }
}

/// Được sửa mục `entry` (đã khoá trong `transaction`): `content.write` ở nút của mục, hay `content.write_own` ở đó khi là
/// mục của mình. Không được: 403 (`permission_denied` / `org_out_of_scope` nêu `content.write`); mục ngoài phạm vi đọc
/// thì 404 như không có.
pub(crate) async fn require_write(
    transaction: &TenantTx,
    principal: &Principal,
    entry: &Entry,
) -> Result<(), Error> {
    let target = scope::target(entry.org_id);
    let full = principal.require_write_at(transaction, &CONTENT_WRITE, target).await;
    let Err(error) = full else { return Ok(()) };
    if !scope::is_scope_error(&error) {
        return Err(error);
    }
    if scope::allows(principal, transaction, &CONTENT_WRITE_OWN, entry.org_id).await?
        && owns(principal, entry, find(transaction, entry.id).await?.as_ref())
    {
        return principal.require_write_at(transaction, &CONTENT_WRITE_OWN, target).await;
    }
    Err(hide(transaction, principal, entry, error).await?)
}

/// Được xoá hẳn mục `entry` (đã khoá): `content.delete` ở nút của mục, hay `content.delete_own` ở đó khi là mục của mình
/// và không đang đăng (gỡ bài khỏi website cần `content.publish`). Không được: 403 nêu `content.delete`; mục ngoài phạm
/// vi đọc thì 404.
pub(crate) async fn require_delete(
    transaction: &TenantTx,
    principal: &Principal,
    entry: &Entry,
) -> Result<(), Error> {
    let target = scope::target(entry.org_id);
    // `content.delete` cần xác nhận lại (Destructive): phiên cũ mà mục là nháp của chính mình thì vẫn xoá được bằng
    // `content.delete_own`, không bắt xác nhận lại.
    let full = principal.require_write_at(transaction, &CONTENT_DELETE, target).await;
    let Err(error) = full else { return Ok(()) };
    if error.code() == "org_frozen" {
        return Err(error);
    }
    if entry.status != PUBLISHED
        && scope::allows(principal, transaction, &CONTENT_DELETE_OWN, entry.org_id).await?
        && owns(principal, entry, find(transaction, entry.id).await?.as_ref())
    {
        return principal.require_write_at(transaction, &CONTENT_DELETE_OWN, target).await;
    }
    Err(hide(transaction, principal, entry, error).await?)
}

/// Lỗi quyền trên mục `entry`: mục ngoài mọi phạm vi của người gọi (không đọc, không tự tạo) thì thành 404.
pub(crate) async fn hide(
    transaction: &TenantTx,
    principal: &Principal,
    entry: &Entry,
    error: Error,
) -> Result<Error, Error> {
    if !scope::is_scope_error(&error) {
        return Ok(error);
    }
    // Mục của chính mình (`_own`) thì người gọi biết nó tồn tại: giữ 403.
    if scope::allows(principal, transaction, &CONTENT_WRITE_OWN, entry.org_id).await?
        && owns(principal, entry, find(transaction, entry.id).await?.as_ref())
    {
        return Ok(error);
    }
    scope::hide_unless_readable(principal, transaction, entry.org_id, error, || not_found(entry.id))
        .await
}

/// Mục mới `entry_id` vừa ghi (cùng `transaction`): ghi dòng nhãn. Bên gọi không phải người: `ai_generated`. Bản dịch
/// (`source`: mục gốc) giữ ít nhất nhãn của mục gốc — dịch nội dung AI vẫn là nội dung AI.
pub(crate) async fn on_create(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    entry_id: Uuid,
    org_id: Uuid,
    source: Option<Uuid>,
) -> Result<(), Error> {
    let inherited = match source {
        Some(source) => find(transaction, source).await?.map_or(AiLabel::None, |row| row.label()),
        None => AiLabel::None,
    };
    let label = if is_person(principal) { inherited } else { AiLabel::Generated };
    let mut row = EntryAi::blank(tenant, entry_id, org_id, Timestamp::now());
    row.label = label.as_str().to_owned();
    row.creator_kind = principal.actor_kind().as_str().to_owned();
    row.creator_key_id = principal.api_key_id();
    transaction.insert(row).exec().await?;
    Ok(())
}

/// Nội dung mục `entry_id` (đã khoá) vừa đổi trong `transaction`: bên gọi không phải người thì nâng nhãn lên
/// `ai_generated` (kèm event). Người sửa: nhãn giữ nguyên.
pub(crate) async fn after_edit(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    entry: &Entry,
) -> Result<(), Error> {
    if is_person(principal) {
        return Ok(());
    }
    let entry_id = entry.id;
    let now = Timestamp::now();
    let row = find(transaction, entry_id).await?;
    let before = row.as_ref().map_or(AiLabel::None, EntryAi::label);
    if before == AiLabel::Generated {
        return Ok(());
    }
    write_label(transaction, tenant, row, entry, AiLabel::Generated, now).await?;
    record_change(outbox, transaction, tenant, principal, entry, before, AiLabel::Generated).await
}

/// Nhãn nháp của mục `entry_id` trong `transaction` (chưa có dòng: `none`), cho phiên bản đang được lưu.
pub(crate) async fn draft_label(transaction: &TenantTx, entry_id: Uuid) -> Result<AiLabel, Error> {
    Ok(find(transaction, entry_id).await?.map_or(AiLabel::None, |row| row.label()))
}

/// Khôi phục một phiên bản mang nhãn `saved` vào bản nháp của mục `entry` (đã khoá), cùng `transaction` với nội dung:
/// - bên gọi không phải người: như mọi lần sửa ([`after_edit`]), `ai_generated`;
/// - `None` (bản lưu trước khi phiên bản giữ nhãn): không biết nhãn lúc đó, giữ nhãn hiện tại;
/// - nhãn của bản cao hơn: nâng lên, nên bản do AI tạo lại phải có người đăng ([`at_publish`]);
/// - thấp hơn: hạ theo luật của [`EntryService::set_ai_label`] (một người có `content.publish`); người khác vẫn khôi
///   phục được nội dung, nhãn giữ như cũ — thà thừa nhãn hơn thiếu.
pub(crate) async fn restore(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    entry: &Entry,
    saved: Option<AiLabel>,
) -> Result<(), Error> {
    if !is_person(principal) {
        return after_edit(outbox, transaction, tenant, principal, entry).await;
    }
    let Some(saved) = saved else { return Ok(()) };
    let row = find(transaction, entry.id).await?;
    let before = row.as_ref().map_or(AiLabel::None, EntryAi::label);
    if saved == before {
        return Ok(());
    }
    if saved < before {
        let target = scope::target(entry.org_id);
        match principal.require_write_at(transaction, &CONTENT_PUBLISH, target).await {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::Forbidden => return Ok(()),
            // Kể cả `step_up_required` (khách đánh dấu `content.publish` là nhạy cảm): xác nhận lại rồi khôi phục.
            Err(error) => return Err(error),
        }
    }
    write_label(transaction, tenant, row, entry, saved, Timestamp::now()).await?;
    record_change(outbox, transaction, tenant, principal, entry, before, saved).await
}

/// Ghi nhãn `label` vào dòng `row` của mục (thêm dòng nếu mục cũ chưa có).
async fn write_label(
    transaction: &TenantTx,
    tenant: &TenantContext,
    row: Option<EntryAi>,
    entry: &Entry,
    label: AiLabel,
    now: Timestamp,
) -> Result<(), Error> {
    let entry_id = entry.id;
    match row {
        Some(_) => {
            transaction
                .update::<EntryAi>()
                .set(EntryAi::LABEL, label.as_str().to_owned())
                .set(EntryAi::UPDATED_AT, now)
                .filter(EntryAi::ENTRY_ID.eq(entry_id))
                .exec()
                .await?;
        }
        None => {
            let mut row = EntryAi::blank(tenant, entry_id, entry.org_id, now);
            row.label = label.as_str().to_owned();
            transaction.insert(row).exec().await?;
        }
    }
    Ok(())
}

async fn record_change(
    outbox: &Outbox,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    entry: &Entry,
    before: AiLabel,
    after: AiLabel,
) -> Result<(), Error> {
    let event = EntryAiLabelChanged(Change::updated(
        AiLabelSnapshot { org_id: entry.org_id, label: before.as_str().to_owned() },
        AiLabelSnapshot { org_id: entry.org_id, label: after.as_str().to_owned() },
    ));
    outbox
        .record(
            transaction,
            tenant,
            Actor::from(principal),
            crate::events::subject(entry.id),
            &event,
        )
        .await
}

/// Nhãn đi cùng bản đã đăng.
pub(crate) struct PublishedAi {
    pub label: AiLabel,
    /// Một người đã đăng bản này (và nó có nhãn AI).
    pub reviewed: bool,
}

/// Lúc đăng mục `entry_id` (đã khoá, trong transaction đăng): nhãn của bản sắp đăng; yêu cầu duyệt đang chờ xong.
/// Người duyệt là một NGƯỜI có `content.publish`: agent, hay người viết tự đăng bài mình bằng `content.publish_own`
/// (`right`), đăng được mục khác nhưng không tính là đã duyệt. Mục `ai_generated` mà bên đăng không phải người duyệt: 409
/// `content.ai_review_required` (gửi duyệt để người đăng).
pub(crate) async fn at_publish(
    transaction: &TenantTx,
    principal: &Principal,
    right: PublishRight,
    entry_id: Uuid,
) -> Result<PublishedAi, Error> {
    let row = find(transaction, entry_id).await?;
    let label = row.as_ref().map_or(AiLabel::None, EntryAi::label);
    let reviewer = is_person(principal) && right == PublishRight::Any;
    if label == AiLabel::Generated && !reviewer {
        return Err(review_required(entry_id));
    }
    if reviewer && row.as_ref().is_some_and(|row| row.review_pending) {
        // Bản đang chờ duyệt vừa được người duyệt đăng: yêu cầu duyệt xong (event `content.entry_published` kể việc
        // này). Agent đăng (mục không `ai_generated`) thì yêu cầu vẫn chờ: người gửi muốn một người xem.
        transaction
            .update::<EntryAi>()
            .set(EntryAi::REVIEW_PENDING, false)
            .set(EntryAi::REVIEW_REQUESTED_AT, None)
            .set(EntryAi::REVIEW_REQUESTED_BY, None)
            .set(EntryAi::UPDATED_AT, Timestamp::now())
            .filter(EntryAi::ENTRY_ID.eq(entry_id))
            .exec()
            .await?;
    }
    Ok(PublishedAi { label, reviewed: reviewer && label != AiLabel::None })
}

/// Mục `entry_id` bị xoá (cùng transaction): dòng nhãn đi cùng.
pub(crate) async fn delete_for_entry(transaction: &TenantTx, entry_id: Uuid) -> Result<(), Error> {
    transaction.delete::<EntryAi>().filter(EntryAi::ENTRY_ID.eq(entry_id)).exec().await?;
    Ok(())
}

/// Tài khoản `user_id` bị xoá: bỏ dấu người gửi duyệt (yêu cầu vẫn chờ: bài thuộc website).
pub(crate) async fn forget_user(transaction: &TenantTx, user_id: Uuid) -> Result<u64, Error> {
    transaction
        .update::<EntryAi>()
        .set(EntryAi::REVIEW_REQUESTED_BY, None)
        .filter(EntryAi::REVIEW_REQUESTED_BY.eq(Some(user_id)))
        .exec()
        .await
}

/// Nhãn và yêu cầu duyệt của một mục, như API trả.
#[derive(Debug, Clone)]
pub(crate) struct AiState {
    pub entry_id: Uuid,
    pub label: AiLabel,
    pub review_pending: bool,
    pub review_requested_at: Option<Timestamp>,
    pub review_requested_by: Option<Uuid>,
    /// Phiên bản của mục (`ETag`).
    pub version: Timestamp,
}

impl AiState {
    pub(crate) fn of(entry: &Entry, row: Option<&EntryAi>) -> Self {
        AiState {
            entry_id: entry.id,
            label: row.map_or(AiLabel::None, EntryAi::label),
            review_pending: row.is_some_and(|row| row.review_pending),
            review_requested_at: row.and_then(|row| row.review_requested_at),
            review_requested_by: row.and_then(|row| row.review_requested_by),
            version: entry.updated_at,
        }
    }
}

impl EntryService {
    /// Nhãn AI và yêu cầu duyệt của mục `id`.
    pub(crate) async fn ai_state(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<AiState, Error> {
        let read = tenant.db().read();
        let entry = read
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, &CONTENT_READ, entry.org_id, || not_found(id)).await?;
        let row = read.find::<EntryAi>().filter(EntryAi::ENTRY_ID.eq(id)).one().await?;
        Ok(AiState::of(&entry, row.as_ref()))
    }

    /// Đặt nhãn AI của bản nháp mục `id`. Nâng: ai sửa được mục là được. Hạ: chỉ một người có `content.publish` (403
    /// `content.ai_label_locked`). Đổi nhãn là đổi mục: phiên bản mới, mục đang đăng có thay đổi chưa đăng.
    pub(crate) async fn set_ai_label(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        label: AiLabel,
        expected: Option<Timestamp>,
    ) -> Result<AiState, Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut entry = transaction
            .find::<Entry>()
            .filter(Entry::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // Quyền trước, phiên bản sau: người không đủ quyền không biết được mục có vừa đổi hay không.
        require_write(&transaction, principal, &entry).await?;
        if expected.is_some_and(|expected| expected != entry.updated_at) {
            return Err(version::changed());
        }
        let row = find(&transaction, id).await?;
        let before = row.as_ref().map_or(AiLabel::None, EntryAi::label);
        if label == before {
            transaction.rollback().await?;
            return Ok(AiState::of(&entry, row.as_ref()));
        }
        if label < before {
            require_lower(&transaction, principal, entry.org_id, id).await?;
        }
        let now = Timestamp::now();
        write_label(&transaction, tenant, row.clone(), &entry, label, now).await?;
        let mut update =
            transaction.update::<Entry>().set(Entry::UPDATED_AT, now).filter(Entry::ID.eq(id));
        if entry.status == PUBLISHED {
            // Bản đã đăng giữ nhãn cũ tới khi đăng lại.
            update = update.set(Entry::HAS_UNPUBLISHED_CHANGES, true);
            entry.has_unpublished_changes = true;
        }
        update.exec().await?;
        entry.updated_at = now;
        record_change(self.outbox(), &transaction, tenant, principal, &entry, before, label)
            .await?;
        let after = find(&transaction, id).await?;
        transaction.commit().await?;
        tracing::info!(entry_id = %id, label = label.as_str(), "content AI label changed");
        Ok(AiState::of(&entry, after.as_ref()))
    }
}

/// Được hạ nhãn của `id` (thuộc nút `org`): một NGƯỜI có `content.publish` ở nút đó; không thì 403
/// `content.ai_label_locked`.
async fn require_lower(
    transaction: &TenantTx,
    principal: &Principal,
    org: Uuid,
    id: Uuid,
) -> Result<(), Error> {
    let publisher = scope::allows(principal, transaction, &CONTENT_PUBLISH, org).await?;
    if !(is_person(principal) && publisher) {
        return Err(label_locked(id));
    }
    // Hạ nhãn là việc nhạy cảm (bỏ thông báo cho người đọc): dùng `require` để có kiểm xác nhận lại nếu khách đánh dấu
    // `content.publish` là nhạy cảm.
    principal.require_write_at(transaction, &CONTENT_PUBLISH, scope::target(org)).await
}

/// Một lần ghi thứ hiện ngay trên website: hồ sơ tác giả, chữ của chuyên mục / thẻ trong một ngôn ngữ.
pub(crate) struct LiveEdit {
    /// Id của hồ sơ / chuyên mục / thẻ (cho câu lỗi) và nút của nó.
    pub id: Uuid,
    pub org: Uuid,
    /// Nhãn đang lưu (thứ mới tạo: `none`).
    pub before: AiLabel,
    /// Nhãn người gọi đặt; `None`: không gửi.
    pub asked: Option<AiLabel>,
    /// Lệnh có ghi nội dung người đọc thấy (tên, giới thiệu, ảnh…).
    pub writes_content: bool,
}

/// Nhãn sau lần ghi `edit` (gọi trong transaction ghi, đã khoá dòng), cùng luật với bản nháp của mục: bên gọi không
/// phải người mà ghi nội dung thì `ai_generated`; nâng thì ai ghi được là được; hạ thì theo [`require_lower`].
pub(crate) async fn live_label(
    transaction: &TenantTx,
    principal: &Principal,
    edit: LiveEdit,
) -> Result<AiLabel, Error> {
    let current =
        if edit.writes_content && !is_person(principal) { AiLabel::Generated } else { edit.before };
    let Some(asked) = edit.asked else { return Ok(current) };
    if asked < current {
        require_lower(transaction, principal, edit.org, edit.id).await?;
    }
    Ok(asked)
}

pub(crate) fn review_required(id: Uuid) -> Error {
    Error::conflict(
        "content.ai_review_required",
        "Entry `{id}` is labelled AI-generated: a person with `content.publish` must publish or transfer it. Request a review of a draft, or ask such a person.",
    )
    .with_param("id", id)
}

fn label_locked(id: Uuid) -> Error {
    Error::forbidden(
        "content.ai_label_locked",
        "Only a person with `content.publish` can lower the AI label of `{id}`.",
    )
    .with_param("id", id)
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) const ENTRY_AI_LABEL_CHANGED: EventInfo = EventInfo::of::<EntryAiLabelChanged>(
    "The AI label of the draft of a post or page changed (set by an editor, raised because an AI agent edited it, or restored with a saved version).",
).about_unit();

/// The AI label of a draft, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AiLabelSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    /// `none`, `ai_assisted` or `ai_generated`.
    pub label: String,
}

/// Payload of `content.entry_ai_label_changed`: the label `before` and `after`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryAiLabelChanged(pub Change<AiLabelSnapshot>);

impl Event for EntryAiLabelChanged {
    const NAME: &'static str = "content.entry_ai_label_changed";
}
