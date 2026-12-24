//! Vị trí hiển thị (`content_placement`): một ô có tên trên website mà khách tự định nghĩa (`home.hero`,
//! `sidebar`…). Website gọi vị trí theo khoá (`GET /public/placements/{key}`) để lấy banner đang hiện ở đó
//! (`banners.rs`), nên đổi banner là đổi dữ liệu, không sửa code website.
//!
//! - Khoá ổn định, duy nhất theo (khách, nút tổ chức), không đổi sau khi tạo (website đã dùng nó); tên chỉ để người
//!   quản trị đọc. Mỗi website (nút) có vị trí của riêng nó; website không có vị trí ở nút mình thì dùng vị trí cùng
//!   khoá của nút trên gần nhất (`banners_public.rs`). Endpoint quản trị gọi vị trí theo khoá kèm `org_id` (bỏ trống:
//!   nút gốc — vị trí dùng chung cả khách, như trước C16).
//! - Dùng chung mọi ngôn ngữ (bố cục website không đổi theo ngôn ngữ); banner mới theo ngôn ngữ.
//! - Phiên bản (`updated_at`, `ETag`) đổi khi sửa tên và khi sắp lại thứ tự banner: hai người sắp lại cùng lúc từ một
//!   phiên bản thì người sau nhận 412.
//! - Mọi lần ghi banner khoá dòng vị trí trước (`FOR UPDATE`; SQLite ghi tuần tự sẵn), nên xoá vị trí không lọt qua
//!   một banner đang được tạo, và đếm / đặt thứ tự banner không tranh nhau.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use uuid::Uuid;

use crate::banners::Banner;
use crate::permissions::{CONTENT_PLACEMENTS_MANAGE, CONTENT_READ};
use crate::redirects_check;
use crate::scope;

pub(crate) const KEY_MAX_LENGTH: usize = 64;
pub(crate) const NAME_MAX_LENGTH: usize = 200;

/// Một vị trí hiển thị. Riêng của module.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_placement", scope = tenant)]
pub(crate) struct Placement {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    /// Khoá ổn định (`home.hero`), duy nhất theo khách.
    pub key: String,
    pub name: String,
    pub created_at: Timestamp,
    /// Đổi khi sửa tên hay sắp lại banner; cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

pub(crate) struct PlacementService {
    outbox: Outbox,
}

impl PlacementService {
    pub(crate) fn new(outbox: Outbox) -> Self {
        PlacementService { outbox }
    }

    /// Tạo vị trí. Khoá đã có: 409 `content.placement_exists`.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        key: &str,
        name: &str,
    ) -> Result<Placement, Error> {
        let mut problems = Vec::new();
        let key = check_key(key, &mut problems);
        let name = check_text("name", name, 1, NAME_MAX_LENGTH, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let org = scope::unit_for_new(tenant, principal, &CONTENT_PLACEMENTS_MANAGE, org).await?;
        let now = Timestamp::now();
        let placement = Placement {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            key,
            name,
            created_at: now,
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await?;
        principal
            .require_write_at(&transaction, &CONTENT_PLACEMENTS_MANAGE, scope::target(org))
            .await?;
        // Unique index quyết khoá trùng, kể cả hai request cùng lúc.
        transaction
            .insert(placement.clone())
            .exec()
            .await
            .map_err(|error| exists(error, &placement.key))?;
        let event = PlacementCreated(Change::created(snapshot(&placement)));
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                subject(placement.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(placement_id = %placement.id, "content placement created");
        Ok(placement)
    }

    /// Một trang danh sách vị trí, keyset theo id.
    /// Chỉ vị trí trong phạm vi `content.read` của người gọi (index `(tenant_id, org_id, id)`).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Placement>, Error> {
        let no_owner: Option<autoxide_kernel::db::Col<Placement, Uuid>> = None;
        let scope = principal.scope(&CONTENT_READ, Placement::ORG_ID, no_owner)?;
        tenant.db().read().find::<Placement>().filter(scope).page(Placement::ID, page).await
    }

    /// Vị trí theo khoá ở nút `org` (`None`: nút gốc). Không có, hay ngoài phạm vi `content.read`: 404
    /// `content.placement_not_found`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        key: &str,
    ) -> Result<Placement, Error> {
        let read = tenant.db().read();
        let placement = find_at(&read, at(tenant, org), key).await?;
        scope::read(principal, &read, &CONTENT_READ, placement.org_id, || not_found(key)).await?;
        Ok(placement)
    }

    /// Đổi tên vị trí (khoá không đổi). `expected`: phiên bản đã đọc (`If-Match`).
    pub(crate) async fn rename(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        key: &str,
        name: &str,
        expected: Option<Timestamp>,
    ) -> Result<Placement, Error> {
        let mut problems = Vec::new();
        let name = check_text("name", name, 1, NAME_MAX_LENGTH, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        let before = lock_for_write(&transaction, tenant, principal, org, key).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        if before.name == name {
            // Như cũ: không đổi phiên bản, không event.
            transaction.rollback().await?;
            return Ok(before);
        }
        let after = Placement { name, updated_at: Timestamp::now(), ..before.clone() };
        transaction
            .update::<Placement>()
            .set(Placement::NAME, after.name.clone())
            .set(Placement::UPDATED_AT, after.updated_at)
            .filter(Placement::ID.eq(before.id))
            .exec()
            .await?;
        let event = PlacementUpdated(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                subject(before.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá vị trí. Còn banner (mọi ngôn ngữ): 409 `content.placement_in_use` — xoá banner trước.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        key: &str,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng vị trí: banner đang được tạo (cũng khoá dòng này trước) chạy xong trước, nên lần đếm dưới thấy nó.
        let before = lock_for_write(&transaction, tenant, principal, org, key).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(version::changed());
        }
        let in_use = transaction
            .find::<Banner>()
            .filter(Banner::PLACEMENT_ID.eq(before.id))
            .exists()
            .await?;
        if in_use {
            return Err(Error::conflict(
                "content.placement_in_use",
                "The placement `{key}` still has banners; delete them first.",
            )
            .with_param("key", before.key.clone()));
        }
        transaction.delete::<Placement>().filter(Placement::ID.eq(before.id)).exec().await?;
        let event = PlacementDeleted(Change::deleted(snapshot(&before)));
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                subject(before.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(placement_id = %before.id, "content placement deleted");
        Ok(())
    }
}

/// Một vị trí theo khoá ở một nút (`org`; `None`: nút gốc).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlacementRef<'a> {
    pub org: Option<Uuid>,
    pub key: &'a str,
}

/// Nút của vị trí khi người gọi không nêu: nút gốc (vị trí dùng chung cả khách).
pub(crate) fn at(tenant: &TenantContext, org: Option<Uuid>) -> Uuid {
    org.unwrap_or_else(|| scope::root(tenant))
}

/// Vị trí `key` của nút `org`. Không có: 404.
async fn find_at(
    handle: &impl autoxide_kernel::db::Handle<Access = autoxide_kernel::db::InTenant>,
    org: Uuid,
    key: &str,
) -> Result<Placement, Error> {
    handle
        .find::<Placement>()
        .filter(Placement::ORG_ID.eq(org))
        .filter(Placement::KEY.eq(key.trim().to_owned()))
        .one()
        .await?
        .ok_or_else(|| not_found(key))
}

/// Đọc trước (ngoài transaction) vị trí `key` của nút `org` để kiểm sớm `content.placements.manage` (trước khi gắn ảnh
/// của banner); lệnh ghi kiểm lại trong transaction ([`lock_for_write`]).
pub(crate) async fn check_manage(
    tenant: &TenantContext,
    principal: &Principal,
    org: Option<Uuid>,
    key: &str,
) -> Result<Placement, Error> {
    let read = tenant.db().read_latest();
    let placement = find_at(&read, at(tenant, org), key).await?;
    scope::early(principal, &read, &CONTENT_PLACEMENTS_MANAGE, placement.org_id, || not_found(key))
        .await?;
    Ok(placement)
}

/// Khoá dòng vị trí `key` của nút `org` (`None`: gốc) tới hết transaction (PostgreSQL `FOR UPDATE`; SQLite ghi tuần tự
/// sẵn) rồi kiểm `content.placements.manage` ở nút đó. Không có, hay ngoài phạm vi đọc: 404.
pub(crate) async fn lock_for_write(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    org: Option<Uuid>,
    key: &str,
) -> Result<Placement, Error> {
    let placement = transaction
        .find::<Placement>()
        .filter(Placement::ORG_ID.eq(at(tenant, org)))
        .filter(Placement::KEY.eq(key.trim().to_owned()))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| not_found(key))?;
    scope::write(principal, transaction, &CONTENT_PLACEMENTS_MANAGE, placement.org_id, || {
        not_found(key)
    })
    .await?;
    Ok(placement)
}

// ---- kiểm dữ liệu vào -------------------------------------------------------------------------------------------

/// Khoá: chữ thường ASCII và số, nối bằng MỘT `.`, `-` hay `_` (`home.hero`, `sidebar-left`), tối đa
/// [`KEY_MAX_LENGTH`] ký tự.
pub(crate) fn check_key(raw: &str, problems: &mut Vec<FieldError>) -> String {
    let key = raw.trim();
    if !is_key(key) {
        problems.push(
            FieldError::new(
                "key",
                "format",
                "must be lower-case letters a-z and digits joined by single `.`, `-` or `_`, at most {max_length} characters",
            )
            .with_param("max_length", KEY_MAX_LENGTH),
        );
    }
    key.to_owned()
}

pub(crate) fn is_key(key: &str) -> bool {
    let mut previous_separator = true;
    (1..=KEY_MAX_LENGTH).contains(&key.len())
        && key.bytes().all(|byte| {
            let separator = matches!(byte, b'.' | b'-' | b'_');
            let ok = byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || (separator && !previous_separator);
            previous_separator = separator;
            ok
        })
        && !previous_separator
}

/// Chữ hiển thị (tên vị trí, tiêu đề / chữ phụ banner): bỏ khoảng trắng đầu cuối, dài `min..=max` ký tự, không ký tự
/// điều khiển (cả xuống dòng, U+2028 / U+2029) hay ký tự vô hình (đảo chiều chữ, độ rộng 0…) dùng để giả mạo hiển thị
/// — cùng danh sách với SEO và đích chuyển hướng.
pub(crate) fn check_text(
    field: &'static str,
    raw: &str,
    min: usize,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    let text = raw.trim();
    let length = text.chars().count();
    if length < min || length > max {
        let error = if min == 0 {
            FieldError::new(field, "length", "must be at most {max_length} characters")
        } else {
            FieldError::new(
                field,
                "length",
                "must be 1 to {max_length} characters, not only spaces",
            )
        };
        problems.push(error.with_param("max_length", max));
    }
    if text.chars().any(|c| {
        c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') || redirects_check::is_invisible(c)
    }) {
        problems.push(FieldError::new(
            field,
            "format",
            "must not contain control characters, line breaks or invisible characters",
        ));
    }
    text.to_owned()
}

// ---- lỗi --------------------------------------------------------------------------------------------------------

// `code` là hợp đồng với client và là i18n key; bản tiếng Việt ở `locales/vi.json`, mô tả ở `ERRORS.md`.

pub(crate) fn not_found(key: &str) -> Error {
    Error::not_found("content.placement_not_found", "There is no placement `{key}`.")
        .with_param("key", key.trim())
}

fn exists(error: Error, key: &str) -> Error {
    if is_unique_violation(&error) {
        Error::conflict(
            "content.placement_exists",
            "A placement with the key `{key}` already exists.",
        )
        .with_param("key", key)
    } else {
        error
    }
}

// ---- event ------------------------------------------------------------------------------------------------------

pub(crate) const PLACEMENT_CREATED: EventInfo =
    EventInfo::of::<PlacementCreated>("A display placement of the website was created.")
        .about_unit();
pub(crate) const PLACEMENT_UPDATED: EventInfo =
    EventInfo::of::<PlacementUpdated>("A display placement of the website was renamed.")
        .about_unit();
pub(crate) const PLACEMENT_DELETED: EventInfo =
    EventInfo::of::<PlacementDeleted>("A display placement of the website was deleted.")
        .about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![PLACEMENT_CREATED, PLACEMENT_UPDATED, PLACEMENT_DELETED]
}

/// A display placement, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PlacementSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub key: String,
    pub name: String,
}

/// Payload of `content.placement_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PlacementCreated(pub Change<PlacementSnapshot>);
impl Event for PlacementCreated {
    const NAME: &'static str = "content.placement_created";
}

/// Payload of `content.placement_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PlacementUpdated(pub Change<PlacementSnapshot>);
impl Event for PlacementUpdated {
    const NAME: &'static str = "content.placement_updated";
}

/// Payload of `content.placement_deleted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PlacementDeleted(pub Change<PlacementSnapshot>);
impl Event for PlacementDeleted {
    const NAME: &'static str = "content.placement_deleted";
}

pub(crate) fn subject(id: Uuid) -> Option<String> {
    Some(format!("content.placement:{id}"))
}

fn snapshot(placement: &Placement) -> PlacementSnapshot {
    PlacementSnapshot {
        org_id: placement.org_id,
        key: placement.key.clone(),
        name: placement.name.clone(),
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn khoa_vi_tri_dung_dang() {
        for key in ["home.hero", "sidebar-left", "top_strip", "a", "a1.b2-c3_d4"] {
            assert!(is_key(key), "{key}");
        }
        for key in [
            "",
            "Home",
            "home..hero",
            ".home",
            "home.",
            "home hero",
            "trang-chủ",
            "a/b",
            &"a".repeat(65),
        ] {
            assert!(!is_key(key), "{key}");
        }
    }

    #[test]
    fn chu_hien_thi_chan_ky_tu_la() {
        let mut problems = Vec::new();
        assert_eq!(check_text("title", "  Khuyến mãi  ", 1, 200, &mut problems), "Khuyến mãi");
        assert!(problems.is_empty());
        check_text("title", "a\u{202E}b", 1, 200, &mut problems);
        check_text("title", "a\nb", 1, 200, &mut problems);
        check_text("title", "   ", 1, 200, &mut problems);
        check_text("subtitle", &"x".repeat(501), 0, 500, &mut problems);
        let codes: Vec<&str> = problems.iter().map(|problem| problem.code.as_ref()).collect();
        assert_eq!(codes, ["format", "format", "length", "length"]);
        let mut problems = Vec::new();
        assert_eq!(check_text("subtitle", "", 0, 500, &mut problems), "");
        assert!(problems.is_empty());
    }
}
