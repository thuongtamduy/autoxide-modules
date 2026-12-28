//! Tài khoản bình luận: đã tự xác thực số di động Việt Nam chưa (hỏi `auth` qua kernel mỗi lần cần, không giữ bản sao, không bao
//! giờ thấy số) và tên hiển thị. Căn cứ pháp lý: `docs/DECISIONS.md`, mục `engage`.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::entity::{Account, Block};
use super::service::Comments;
use super::{scope, text};
use crate::limits;

/// Số lần đổi tên mỗi ngày.
const RENAMES_PER_DAY: u32 = 10;

/// Người đang đăng nhập, dưới góc nhìn của ô bình luận.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Me {
    pub display_name: Option<String>,
    pub phone_verified: bool,
    /// Lệnh chặn đang có hiệu lực ở nút gốc (toàn website của khách).
    pub blocked: bool,
}

impl Comments {
    pub(crate) async fn me(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Me, Error> {
        let user = scope::person(principal)?;
        let read = tenant.db().read_latest();
        let account = read.find::<Account>().filter(Account::USER_ID.eq(user)).one().await?;
        let root = autoxide_kernel::tenancy::root_of(tenant.id()).as_uuid();
        let now = Timestamp::now();
        let blocked = read
            .find::<Block>()
            .filter(Block::USER_ID.eq(user))
            .filter(Block::ORG_ID.eq(root))
            .filter(Block::LIFTED_AT.is_null())
            .all()
            .await?
            .iter()
            .any(|block| block.active(now));
        Ok(Me {
            display_name: account.and_then(|account| account.display_name),
            phone_verified: self.phone_verified(tenant, user).await?,
            blocked,
        })
    }

    /// Chủ tài khoản đã tự gõ mã gửi tới một số di động Việt Nam (quản trị viên đặt số hộ thì chưa chứng minh gì). Đọc trạng thái mới
    /// nhất: hỏi ngay trước việc cần nó, NGOÀI transaction ghi.
    pub(super) async fn phone_verified(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<bool, Error> {
        let phone = self.verification.phone(tenant, user).await?;
        Ok(phone.is_some_and(|phone| phone.owner_proved_vietnam_mobile()))
    }

    /// Đặt tên hiển thị cho các bình luận SAU này. Bình luận cũ giữ tên lúc gửi; tên mới phải qua duyệt cùng bình luận kế
    /// tiếp (`Account::approved_name`).
    pub(crate) async fn set_name(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        raw: &str,
    ) -> Result<Me, Error> {
        let user = scope::person(principal)?;
        let mut problems = Vec::new();
        let name = text::clean_name(raw, &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let day = Duration::from_days(1);
        limits::check(tenant, &format!("comments.name:{user}"), RENAMES_PER_DAY, day).await?;
        let mut transaction = tenant.db().begin_write().await?;
        let account = lock_account(&transaction, tenant, user).await?;
        if account.forgotten_at.is_some() {
            transaction.rollback().await?;
            // Tài khoản vừa bị xoá mà phiên cũ còn chạy dở thì không ghi lại tên của họ. Còn số điện thoại thì tài khoản còn sống (`auth` xoá hai thứ cùng
            // lúc, và hỏi SAU khi thấy dấu): dấu là của tài khoản cùng ID ở khách kia trước khi hai khách gộp lại.
            if !self.phone_verified(tenant, user).await? {
                return Err(verification_required());
            }
            transaction = tenant.db().begin_write().await?;
            let again = lock_account(&transaction, tenant, user).await?;
            if again.forgotten_at.is_some() && again.updated_at != account.updated_at {
                return Err(verification_required());
            }
            // Lệnh chặn chưa ai gỡ thì lại không có ngày kết thúc: dấu cũ đã tính hạn giữ cho nó.
            transaction
                .update::<Block>()
                .set(Block::ENDED_AT, None)
                .filter(Block::USER_ID.eq(user))
                .filter(Block::UNTIL.is_null())
                .filter(Block::LIFTED_AT.is_null())
                .exec()
                .await?;
        }
        transaction
            .update::<Account>()
            .set(Account::DISPLAY_NAME, Some(name))
            .set(Account::FORGOTTEN_AT, None)
            .set(Account::UPDATED_AT, Timestamp::now())
            .filter(Account::USER_ID.eq(user))
            .exec()
            .await?;
        transaction.commit().await?;
        self.me(tenant, principal).await
    }
}

/// Dòng tài khoản của `user`, đã khoá; chưa có thì tạo.
pub(super) async fn lock_account(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user: Uuid,
) -> Result<Account, Error> {
    let now = Timestamp::now();
    transaction
        .insert(Account {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id: user,
            display_name: None,
            approved_name: None,
            forgotten_at: None,
            created_at: now,
            updated_at: now,
        })
        .on_conflict_do_nothing([Account::TENANT_ID.key(), Account::USER_ID.key()])
        .exec()
        .await?;
    transaction
        .find::<Account>()
        .filter(Account::USER_ID.eq(user))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| Error::internal("the comment account just written is missing"))
}

/// Tài khoản chưa đủ điều kiện luật đặt để đăng chữ.
pub(super) fn verification_required() -> Error {
    Error::forbidden(
        "engage.comments_verification_required",
        "Verify a Vietnamese mobile phone number on your account before you write comments (Vietnamese law requires it).",
    )
}
