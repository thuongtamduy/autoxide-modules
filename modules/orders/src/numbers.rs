//! Số đơn: `DH<năm tháng ngày>-<thứ tự trong ngày>`, vd `DH261226-0042`. Đọc qua điện thoại được, và nói luôn ngày đặt.
//!
//! Đếm bằng một dòng mỗi ngày mỗi khách: hai đơn cùng lúc thì đơn sau chờ đơn trước ở dòng đó. Cấp trong chính transaction biến lần đặt thành đơn, nên đơn hỏng
//! không ăn mất số nào. Vì vậy phải là khoá CUỐI CÙNG transaction đó giữ, và transaction phải ngắn.

use autoxide_kernel::db::{Bounds, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;

use crate::entity::Counter;
use crate::law;

const PREFIX: &str = "DH";

pub(crate) async fn next(
    transaction: &TenantTx,
    tenant: &TenantContext,
    now: Timestamp,
) -> Result<String, Error> {
    let day = law::today(now);
    let step = || {
        let update = transaction.update::<Counter>().adjust(Counter::LAST, 1, Bounds::NON_NEGATIVE);
        update.filter(Counter::DAY.eq(day)).returning()
    };
    let row = match step().await?.pop() {
        Some(row) => row,
        None => {
            // Đơn đầu tiên trong ngày. Hai đơn cùng là đơn đầu: bên sau chờ bên trước ghi xong rồi mới biết dòng đã có.
            let first = Counter { tenant_id: TenantKey::new(tenant.id()), day, last: 1 };
            let target = [Counter::TENANT_ID.key(), Counter::DAY.key()];
            let insert = transaction.insert(first.clone()).on_conflict_do_nothing(target);
            if insert.exec().await? == 1 {
                first
            } else {
                step()
                    .await?
                    .pop()
                    .ok_or_else(|| Error::internal("the counter of orders vanished"))?
            }
        }
    };
    Ok(format!("{PREFIX}{}-{:04}", day.format("%y%m%d"), row.last))
}
