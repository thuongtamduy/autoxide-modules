//! Job dọn hằng ngày: bản thôi công khai quá hạn thì bỏ phần nội dung, rồi (hạn dài hơn) xoá hẳn cùng dữ liệu nhãn (`law.rs`); tên người đứng tên
//! giấy tờ mà không bản nào còn có thể nhắc tới thì xoá. Bản đang công khai không bao giờ bị dọn. Chạy lại vô hại.

use std::collections::BTreeSet;
use std::time::Duration;

use autoxide_kernel::db::{AcceptedBy, Access, Queries as _, Tenant, Tx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::CrossTenant;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::{DocumentHolder, Version};
use super::law::kept_since;
use super::snapshot::ProductVersionLabel;
use crate::restrictions::entity::RestrictionContent;

pub(crate) const CLEAN: &str = "catalog.clean_versions";

/// Lý do job rời bộ lọc khách: kernel chỉ nhận lý do khai trong manifest.
pub(crate) const SWEEP: CrossTenant = CrossTenant::new(
    "catalog.clean_versions",
    "Delete the old published versions of products and categories past their retention period, of every tenant.",
);

/// Số dòng mỗi transaction: mỗi dòng có thể mang mô tả của nhiều ngôn ngữ.
const BATCH: u64 = 200;

pub(crate) fn schedule() -> Schedule {
    Schedule::new(CLEAN, CLEAN, Duration::from_secs(24 * 3_600))
}

pub(crate) struct Clean;

#[autoxide_kernel::async_trait]
impl JobHandler for Clean {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (content, label) = kept_since(Timestamp::now())?;
        let everyone = job.sweep_all_tenants(&SWEEP)?;
        loop {
            let transaction = everyone.begin_write().await?;
            let ended = Version::SHOWN_TO.lt(Some(label));
            let old = transaction.find::<Version>().filter(ended).order_asc(Version::SHOWN_TO);
            let old = old.limit(BATCH).all().await?;
            if old.is_empty() {
                break;
            }
            let ids: Vec<Uuid> = old.iter().map(|row| row.id).collect();
            transaction.delete::<Version>().filter(Version::ID.is_in(ids)).exec().await?;
            let named: BTreeSet<Uuid> = old.iter().flat_map(holders_in).collect();
            forget_holders(&transaction, named).await?;
            transaction.commit().await?;
        }
        loop {
            let transaction = everyone.begin_write().await?;
            let find = transaction.find::<Version>().filter(Version::SHOWN_TO.lt(Some(content)));
            let find = find.filter(Version::CONTENT.is_not_null()).order_asc(Version::SHOWN_TO);
            let old = find.limit(BATCH).select((Version::ID,)).all().await?;
            if old.is_empty() {
                transaction.rollback().await?;
                break;
            }
            let old: Vec<Uuid> = old.into_iter().map(|(id,)| id).collect();
            let update = transaction.update::<Version>().set(Version::CONTENT, None);
            update.filter(Version::ID.is_in(old)).exec().await?;
            transaction.commit().await?;
        }
        // Tên còn sót: bản trỏ tới nó đã theo một nhánh sang khách khác, nên không lượt xoá bản nào ở trên gặp nó. Chỉ xét tên cũ hơn hạn giữ (ID mang
        // giờ tạo), tên còn ai trỏ tới thì ở lại.
        let mut after = Uuid::nil();
        loop {
            let transaction = everyone.begin_write().await?;
            let find = transaction.find::<DocumentHolder>().filter(DocumentHolder::ID.gt(after));
            let find = find.order_asc(DocumentHolder::ID).limit(BATCH);
            let ids = find.select((DocumentHolder::ID,)).all().await?.into_iter().map(|(id,)| id);
            let ids: BTreeSet<Uuid> = ids.take_while(|id| made_before(*id, label)).collect();
            let Some(last) = ids.last().copied() else { return transaction.rollback().await };
            forget_holders(&transaction, ids).await?;
            transaction.commit().await?;
            after = last;
        }
    }
}

/// UUIDv7 `id` được sinh trước `at`.
fn made_before(id: Uuid, at: Timestamp) -> bool {
    let made = id.get_timestamp().map(|made| made.to_unix().0);
    made.and_then(|made| i64::try_from(made).ok()).is_some_and(|made| made < at.as_unix_seconds())
}

/// Các dòng tên người đứng tên giấy tờ mà bản `row` trỏ tới. JSON hỏng thì coi như không có: tên ở lại, không mất nhầm.
fn holders_in(row: &Version) -> Vec<Uuid> {
    let label = serde_json::from_str::<ProductVersionLabel>(&row.label).unwrap_or_default();
    label.holders().collect()
}

/// Bỏ các tên `holders` không bản đã đăng hay chứng cứ của lệnh ẩn nào còn trỏ tới.
pub(crate) async fn forget_holders<A: Access>(
    transaction: &Tx<A>,
    holders: BTreeSet<Uuid>,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    for holder in holders {
        let id = holder.to_string();
        let versions = transaction.find::<Version>().filter(Version::LABEL.contains_verbatim(&id));
        let evidence = transaction
            .find::<RestrictionContent>()
            .filter(RestrictionContent::CONTENT.contains_verbatim(&id));
        if !versions.exists().await? && !evidence.exists().await? {
            let delete = transaction.delete::<DocumentHolder>();
            delete.filter(DocumentHolder::ID.eq(holder)).exec().await?;
        }
    }
    Ok(())
}
