//! Ai được làm gì với bình luận.
//!
//! - Người duyệt / quản lý: permission `engage.comments.*` theo phạm vi tổ chức. Bình luận thuộc nút (website) của bài;
//!   luật 404 / 403 / nút khoá là của `modules_common::scope`, gắn với `engage.comments.read`.
//! - Người bình luận: không permission nào; phải là một NGƯỜI đăng nhập bằng phiên của chính họ ([`person`]).

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Executor, TenantTx};
use autoxide_kernel::error::Error;
use modules_common::scope::Unit;
pub(crate) use modules_common::scope::{chain, target};
use uuid::Uuid;

use crate::permissions::COMMENTS_READ;

const UNIT: Unit = Unit::read_with(&COMMENTS_READ);

/// Đọc một dòng của nút `org`; ngoài phạm vi: lỗi `hidden` (404 của loại dòng đó).
pub(crate) async fn read<D: Executor>(
    principal: &Principal,
    db: &D,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    modules_common::scope::read(principal, db, &COMMENTS_READ, org, hidden).await
}

/// Duyệt, gỡ, ghi yêu cầu gỡ, chặn đúng hạn, cả khi nút đang khoá: [`Unit::duty`].
pub(crate) async fn duty(
    principal: &Principal,
    transaction: &TenantTx,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.duty(principal, transaction, permission, org, hidden).await
}

/// Ghi một dòng, TRONG transaction ghi: [`Unit::require_write_at`].
pub(crate) async fn write(
    principal: &Principal,
    transaction: &TenantTx,
    permission: &ScopedPermission,
    org: Uuid,
    hidden: impl FnOnce() -> Error,
) -> Result<(), Error> {
    UNIT.require_write_at(principal, transaction, permission, org, hidden).await
}

/// Bên gọi là một người tự bình luận: phiên đăng nhập của chính họ. API key, AI agent, app và nhân viên nền tảng vào hộ
/// khách thì không — luật chỉ cho tài khoản đã xác thực của người viết được đăng, và nhật ký phải chỉ đúng người viết.
pub(crate) fn person(principal: &Principal) -> Result<Uuid, Error> {
    crate::people::own_session(principal).ok_or_else(|| {
        Error::forbidden(
            "engage.comments_person_required",
            "Only a person signed in to their own account can write comments, not an API key, an app or an agent.",
        )
    })
}
