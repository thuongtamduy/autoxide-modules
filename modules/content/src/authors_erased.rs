//! Sổ hồ sơ tác giả đã xoá vì người đó đòi, hay vì tài khoản của họ bị xoá: khách nhớ ID hồ sơ (không tên, không gì khác) để không nhận lại
//! nó. Tách một nhánh thì hồ sơ dùng chung được chép sang khách mới (`relocation.rs`), nên xoá ở khách này không chạm bản chép kia; không
//! có sổ thì gộp nhánh về là đem hồ sơ đã xoá trở lại. Lượt gộp đọc sổ ở `relocation_check.rs`.
//!
//! Hồ sơ mà người quản lý xoá tay (`DELETE /authors/{id}`) không vào sổ: đó là dọn nội dung, không phải yêu cầu của người trong hồ sơ. Người đó
//! đòi xoá SAU khi hồ sơ đã bị xoá tay thì có vào: yêu cầu xoá ghi ID nó nhận được dù khách không còn hồ sơ. Sổ vì vậy có thể có ID của một
//! liên hệ chưa từng là tác giả; đó là một số ngẫu nhiên không dẫn tới gì. Tài khoản bị xoá thì chỉ ghi các hồ sơ khách còn giữ, không ghi ID
//! tài khoản: lượt tách chép tài khoản sang khách mới với cùng ID, người đó có thể vẫn đang làm việc ở nhánh.

use autoxide_kernel::db::{Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Một hồ sơ đã xoá hay đã được yêu cầu xoá; `id` là ID của hồ sơ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_author_erased", scope = tenant)]
pub(crate) struct ErasedAuthor {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub erased_at: Timestamp,
}

/// Ghi các hồ sơ `authors` vào sổ, trong transaction xoá chúng.
pub(crate) async fn remember(
    transaction: &TenantTx,
    tenant: TenantId,
    authors: impl IntoIterator<Item = Uuid>,
) -> Result<(), Error> {
    let (tenant_id, erased_at) = (TenantKey::new(tenant), Timestamp::now());
    let rows: Vec<ErasedAuthor> =
        authors.into_iter().map(|id| ErasedAuthor { id, tenant_id, erased_at }).collect();
    if rows.is_empty() {
        return Ok(());
    }
    // Đã có trong sổ: hồ sơ từng bị xoá, rồi trở lại từ một lượt gộp chạy lúc chưa có sổ.
    let key = [ErasedAuthor::TENANT_ID.key(), ErasedAuthor::ID.key()];
    transaction.insert_many(rows).on_conflict_do_nothing(key).exec().await?;
    Ok(())
}
