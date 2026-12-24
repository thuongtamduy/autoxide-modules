//! Phạm vi tổ chức: mỗi dòng dữ liệu thuộc một nút của cây tổ chức (`org_id`, website của nút đó); dữ liệu của cả khách mang nút gốc
//! (`= tenant_id`). Người có quyền ở nút X chỉ với tới dữ liệu của X và các nút dưới (theo độ sâu của grant). Cơ chế là của kernel;
//! ở đây là cách báo lỗi mà mọi module cùng giữ, để không lộ dòng của chi nhánh khác:
//!
//! - ngoài phạm vi ĐỌC: báo như không có (404, lỗi `hidden` của loại dòng đó);
//! - đọc được mà không làm được: giữ 403 của kernel;
//! - ghi vào nút đang khoá: `org_frozen`.
//!
//! Danh sách thì gọi `principal.scope(&P, Record::ORG_ID, None)` ngay ở service (luật `mcp-principal` của core đọc chỗ gọi).

use std::collections::HashSet;

use autoxide_kernel::access::{Decision, OrgTarget, Principal, ScopedPermission};
use autoxide_kernel::db::Executor;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use uuid::Uuid;

/// Đích kiểm quyền của một dòng thuộc nút `org`, không xét "chủ" (độ sâu `own` ở đây như `unit`).
pub fn target(org: Uuid) -> OrgTarget {
    OrgTarget::unowned(OrgId::from_uuid(org))
}

/// Nút gốc của khách: nút của dữ liệu dùng chung cả khách.
pub fn root(tenant: &TenantContext) -> Uuid {
    root_of(tenant.id()).as_uuid()
}

/// Chuỗi nút mà dữ liệu ở đó "nhìn thấy được" từ nút `org`: chính nó, các nút trên, và nút gốc (kế thừa xuống). Nút không có trong
/// cây (khách chưa dựng cây): chỉ nó và gốc.
pub async fn chain<D: Executor>(
    db: &D,
    tenant: &TenantContext,
    org: Uuid,
) -> Result<Vec<Uuid>, Error> {
    let mut chain: Vec<Uuid> = OrgTree::ancestors(db, tenant.id(), OrgId::from_uuid(org))
        .await?
        .into_iter()
        .map(|unit| unit.as_uuid())
        .collect();
    for always in [org, root(tenant)] {
        if !chain.contains(&always) {
            chain.push(always);
        }
    }
    Ok(chain)
}

/// Những nút trong `units` còn ở khách này. Gửi thông báo về nhiều nút mà có một nút vừa bị xoá hay tách đi thì core từ chối cả lần gửi.
pub async fn standing<D: Executor>(
    db: &D,
    tenant: &TenantContext,
    units: impl IntoIterator<Item = Uuid>,
) -> Result<Vec<Uuid>, Error> {
    let units: Vec<OrgId> = units.into_iter().map(OrgId::from_uuid).collect();
    let known = OrgTree::ancestors_of(db, tenant.id(), &units).await?;
    let known: HashSet<OrgId> = known.into_iter().map(|(unit, _)| unit).collect();
    // Khách chưa dựng cây chỉ có nút gốc, và cây không có dòng nào cho nó.
    let here = |unit: &OrgId| *unit == root_of(tenant.id()) || known.contains(unit);
    Ok(units.into_iter().filter(here).map(|unit| unit.as_uuid()).collect())
}

/// Lỗi "không với tới dòng này" của kernel (thiếu permission, hay có mà ngoài phạm vi), khác với nút đang khoá hay đòi xác nhận lại.
pub fn is_scope_error(error: &Error) -> bool {
    matches!(error.code(), "org_out_of_scope" | "permission_denied")
}

/// Người gọi dùng được `permission` trên dòng của nút `org` (đọc).
pub async fn allows<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
) -> Result<bool, Error> {
    Ok(principal.check(db, permission, target(org)).await? == Decision::Allow)
}

/// Đọc một dòng của nút `org` cần `permission`; có quyền đó mà ngoài phạm vi thì `hidden` (404). Không có quyền đó ở đâu cả thì giữ
/// 403 `permission_denied`: câu trả lời giống nhau với mọi dòng nên không lộ gì. Muốn 404 ở cả hai: [`Unit::require_at`].
pub async fn read<D: Executor>(
    principal: &Principal,
    db: &D,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    principal
        .require_at(db, permission, target(org))
        .await
        .map_err(|error| if error.code() == "org_out_of_scope" { hidden() } else { error })
}

/// Các phép kiểm cần biết "người gọi có ĐỌC được dòng không" để chọn giữa 404 và 403. Gắn sẵn quyền đọc của loại dữ liệu, để không
/// chỗ gọi nào truyền nhầm nó với quyền đang đòi:
///
/// ```ignore
/// const UNIT: scope::Unit = scope::Unit::read_with(&NOTES_READ);
/// UNIT.require_write_at(principal, &transaction, &NOTES_WRITE, note.org_id, || not_found(id)).await?;
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Unit {
    readable: &'static ScopedPermission,
}

impl Unit {
    pub const fn read_with(readable: &'static ScopedPermission) -> Self {
        Unit { readable }
    }

    /// Kiểm sớm `permission` trước transaction (trước khi gắn ảnh, gọi module khác…); lệnh ghi kiểm lại bằng
    /// [`require_write_at`](Self::require_write_at). Cùng cách báo với nó, trừ `org_frozen`.
    pub async fn require_at<D: Executor>(
        self,
        principal: &Principal,
        db: &D,
        permission: &ScopedPermission,
        org: Uuid,
        hidden: impl FnOnce() -> Error,
    ) -> Result<(), Error> {
        match principal.require_at(db, permission, target(org)).await {
            Ok(()) => Ok(()),
            Err(error) => Err(self.conceal(principal, db, org, error, hidden).await?),
        }
    }

    /// Ghi một dòng của nút `org`, gọi TRONG transaction ghi và trước khi kiểm phiên bản (người không đủ quyền không biết dòng có vừa
    /// đổi hay không). Không đọc được dòng → `hidden` (404); đọc được → giữ 403; nút đang khoá → `org_frozen`.
    pub async fn require_write_at<D: Executor>(
        self,
        principal: &Principal,
        transaction: &D,
        permission: &ScopedPermission,
        org: Uuid,
        hidden: impl FnOnce() -> Error,
    ) -> Result<(), Error> {
        match principal.require_write_at(transaction, permission, target(org)).await {
            Ok(()) => Ok(()),
            Err(error) => Err(self.conceal(principal, transaction, org, error, hidden).await?),
        }
    }

    /// Việc luật bắt phải làm đúng hạn (ẩn, gỡ nội dung vi phạm) trên dòng của nút `org`, TRONG transaction ghi. Khác
    /// [`require_write_at`](Self::require_write_at): chỉ kiểm quyền và phạm vi, KHÔNG đòi nút đang mở — website của nút bị khoá vẫn hiện
    /// nội dung cũ, nên vẫn phải làm được trong 6 / 24 giờ. Đòi cả quyền đọc: câu trả lời mang nội dung của dòng.
    pub async fn duty<D: Executor>(
        self,
        principal: &Principal,
        transaction: &D,
        permission: &ScopedPermission,
        org: Uuid,
        hidden: impl FnOnce() -> Error,
    ) -> Result<(), Error> {
        read(principal, transaction, self.readable, org, hidden).await?;
        principal.require_at(transaction, permission, target(org)).await
    }

    /// Lỗi quyền trên một dòng của nút `org`: người gọi không đọc được dòng thì thành `hidden` (404) để không lộ dòng tồn tại; còn
    /// lại giữ nguyên lỗi.
    pub async fn conceal<D: Executor>(
        self,
        principal: &Principal,
        db: &D,
        org: Uuid,
        error: Error,
        hidden: impl FnOnce() -> Error,
    ) -> Result<Error, Error> {
        if is_scope_error(&error) && !allows(principal, db, self.readable, org).await? {
            return Ok(hidden());
        }
        Ok(error)
    }
}
