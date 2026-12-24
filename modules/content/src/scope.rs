//! Phạm vi tổ chức (C16): mỗi mục, chuyên mục / thẻ, tác giả, chuyển hướng, vị trí hiển thị thuộc một nút của cây tổ
//! chức (`org_id`, website của nút đó); dữ liệu của cả khách mang nút gốc (`= tenant_id`).
//!
//! Permission của module là `ScopedPermission`: người có `content.write` ở nút X chỉ với tới dữ liệu của X và các nút
//! dưới (theo độ sâu của grant: `unit` / `subtree` / `tenant`). Luật 404 / 403 / nút khoá là của `modules_common::scope`, chung
//! với các module khác; ở đây gắn nó với `content.read` và giữ phần riêng của `content`:
//!
//! - một dòng: [`read`], [`early`], [`write`], [`duty`];
//! - danh sách: `principal.scope(&P, Record::ORG_ID, None)` ngay ở service (luật `mcp-principal` của core đọc chỗ gọi);
//! - nút của dòng mới: [`unit_for_new`] (nút người gọi nêu, hay nút duy nhất họ được ghi).
//!
//! Handler REST chỉ chốt sớm bằng `principal.may_attempt(&P)` (có permission ở đâu đó); service kiểm nút của dòng — nên
//! REST và tool MCP (cùng service) cùng luật.

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::Executor;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use modules_common::scope::Unit;
// `target` không xét "chủ": quyền theo người tạo của module là permission riêng (`content.write_own`, `ai_label.rs`).
pub(crate) use modules_common::scope::{allows, chain, is_scope_error, read, root, target};
use uuid::Uuid;

use crate::permissions::CONTENT_READ;

const UNIT: Unit = Unit::read_with(&CONTENT_READ);

/// Kiểm sớm quyền ghi trước transaction (trước khi gắn ảnh, chọn slug…): [`Unit::require_at`].
pub(crate) async fn early<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_at(principal, db, permission, org, hidden).await
}

/// Ghi một dòng, TRONG transaction ghi: [`Unit::require_write_at`].
pub(crate) async fn write<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_write_at(principal, db, permission, org, hidden).await
}

/// Ẩn nội dung vi phạm đúng hạn, cả khi nút đang khoá: [`Unit::duty`].
pub(crate) async fn duty<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.duty(principal, db, permission, org, hidden).await
}

/// Lỗi quyền trên một dòng: không đọc được dòng thì thành `hidden` (404): [`Unit::conceal`].
pub(crate) async fn hide_unless_readable<D: Executor>(
    principal: &Principal,
    db: &D,
    org: Uuid,
    error: Error,
    hidden: impl FnOnce() -> Error,
) -> Result<Error, Error> {
    UNIT.conceal(principal, db, org, error, hidden).await
}

/// Nút của dòng mới: `given` (người gọi nêu; kiểm quyền ghi ở nút đó do bên gọi làm trong transaction), hay nút duy nhất
/// người gọi ghi được `permission` (gốc khi có quyền toàn khách; nhiều nút thì 422 `org_required`, trường `org_id`).
pub(crate) async fn unit_for_new(
    tenant: &TenantContext,
    principal: &Principal,
    permission: &ScopedPermission,
    given: Option<Uuid>,
) -> Result<Uuid, Error> {
    match given {
        Some(org) => Ok(org),
        None => {
            let unit = principal.default_unit(&tenant.db().read_latest(), permission).await?;
            Ok(unit.as_uuid())
        }
    }
}

/// Chốt sớm của handler khi một trong vài permission là đủ (`content.write` hay `content.write_own`…): `Ok` nếu người
/// gọi có ít nhất một ở đâu đó; không có cái nào thì lỗi của cái đầu.
pub(crate) fn may_attempt_any(
    principal: &Principal,
    permissions: &[&ScopedPermission],
) -> Result<(), Error> {
    let mut first = None;
    for permission in permissions {
        match principal.may_attempt(permission) {
            Ok(()) => return Ok(()),
            Err(error) => {
                first.get_or_insert(error);
            }
        }
    }
    first.map_or(Ok(()), Err)
}
