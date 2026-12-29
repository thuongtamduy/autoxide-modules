//! Dấu khách vừa tách ra: ghi trong transaction chép của lượt tách, lấy ra đúng một lần ở việc dọn sau tách (`relocation_check.rs`).
//!
//! Việc dọn chạy theo event của core VÀ theo job làm bù, mà job làm bù chạy cho mọi khách từng tắt rồi bật lại module: không có dấu thì khách chưa
//! từng tách cũng bị báo lại, còn khách bật module muộn thì không biết phải nhìn lại từ lúc nào.

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_split", scope = tenant)]
pub(crate) struct SplitMark {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub split_at: Timestamp,
}

/// Khách `tenant` đang được tạo từ một nhánh.
pub(crate) async fn put(created: &TenantTx, tenant: TenantId) -> Result<(), Error> {
    let tenant_id = TenantKey::new(tenant);
    let mark = SplitMark { id: Uuid::now_v7(), tenant_id, split_at: Timestamp::now() };
    created.insert(mark).on_conflict_do_nothing([SplitMark::TENANT_ID.key()]).exec().await?;
    Ok(())
}

/// Lấy dấu ra: lúc khách tách, `None` khi không vừa tách hay đã xong việc.
pub(crate) async fn take(transaction: &TenantTx) -> Result<Option<Timestamp>, Error> {
    let Some(mark) = transaction.find::<SplitMark>().one().await? else { return Ok(None) };
    transaction.delete::<SplitMark>().filter(SplitMark::ID.eq(mark.id)).exec().await?;
    Ok(Some(mark.split_at))
}
