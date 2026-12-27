//! Dữ liệu về người. Module KHÔNG giữ tên, địa chỉ, số điện thoại người nhận: chúng ở đơn (`orders`), xuất và xoá ở đó. Còn lại hai thứ:
//!
//! - ai lập, ai ghi (ID tài khoản nhân viên): xuất cho họ, và bỏ khi tài khoản bị xoá;
//! - chữ tự do nhân viên gõ (ghi chú), có thể nhắc tới người mua: tự bỏ [`WORDS_DAYS`] ngày sau khi kiện đóng. Tin của hãng và của file nhập: xoá sau [`UPDATE_DAYS`] ngày.

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{Cash, History, Parcel, Tariff, Update, update_state};

pub(crate) const WORDS_DAYS: u32 = 90;
pub(crate) const UPDATE_DAYS: i64 = 60;
const BATCH: u64 = 200;

pub(crate) struct People;

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read();
        let find = read.find::<Parcel>().filter(Parcel::CREATED_BY.eq(Some(user_id)));
        let parcels = find.order_asc(Parcel::ID).select((Parcel::NUMBER, Parcel::CREATED_AT));
        let find = read.find::<History>().filter(History::CREATED_BY.eq(Some(user_id)));
        let steps = find.order_asc(History::ID);
        let steps = steps.select((History::PARCEL_ID, History::STATUS, History::CREATED_AT));
        let find = read.find::<Tariff>().filter(Tariff::CREATED_BY.eq(Some(user_id)));
        let tariffs = find.order_asc(Tariff::ID).select((Tariff::ID, Tariff::CREATED_AT));
        let find = read.find::<Cash>().filter(Cash::CHECKED_BY.eq(Some(user_id)));
        let checks = find.order_asc(Cash::ID).select((Cash::PARCEL_NUMBER, Cash::CHECKED_AT));
        let find = read.find::<Cash>().filter(Cash::REPORTED_BY.eq(Some(user_id)));
        let reports = find.order_asc(Cash::ID).select((Cash::PARCEL_NUMBER, Cash::COLLECTED_AT));
        let find = read.find::<Update>().filter(Update::CREATED_BY.eq(Some(user_id)));
        let imports = find.order_asc(Update::ID);
        let imports = imports.select((Update::PARCEL_ID, Update::STATUS, Update::CREATED_AT));
        Ok(json!({
            "parcels_created": parcels.all().await?.into_iter()
                .map(|(number, at)| json!({"number": number, "created_at": at}))
                .collect::<Vec<_>>(),
            "steps_recorded": steps.all().await?.into_iter()
                .map(|(parcel, status, at)| json!({"parcel_id": parcel, "status": status, "recorded_at": at}))
                .collect::<Vec<_>>(),
            "fee_tables_created": tariffs.all().await?.into_iter()
                .map(|(id, at)| json!({"id": id, "created_at": at}))
                .collect::<Vec<_>>(),
            "cash_recorded": reports.all().await?.into_iter()
                .map(|(number, at)| json!({"parcel": number, "collected_at": at}))
                .collect::<Vec<_>>(),
            "rows_imported": imports.all().await?.into_iter()
                .map(|(parcel, status, at)| json!({"parcel_id": parcel, "status": status, "imported_at": at}))
                .collect::<Vec<_>>(),
            "cash_checked": checks.all().await?.into_iter()
                .map(|(number, at)| json!({"parcel": number, "checked_at": at}))
                .collect::<Vec<_>>(),
        }))
    }

    /// Những tài khoản mà phần nhận `USER_DELETED` ở dưới còn dấu để bỏ. Mọi ID đều là người đã gọi một lệnh; người mua thì module không giữ ID.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let parcels = || read.find::<Parcel>();
        let cash = || read.find::<Cash>();
        Ok(page.merge([
            page.read(parcels(), Parcel::CREATED_BY).await?,
            page.read(parcels(), Parcel::DOING_BY).await?,
            page.read(read.find::<History>(), History::CREATED_BY).await?,
            page.read(cash(), Cash::CHECKED_BY).await?,
            page.read(cash(), Cash::REPORTED_BY).await?,
            page.read(read.find::<Update>(), Update::CREATED_BY).await?,
            page.read(read.find::<Tariff>(), Tariff::CREATED_BY).await?,
        ]))
    }
}

/// Tài khoản bị xoá: bỏ dấu của người đó, con số và trạng thái không đổi. Chạy cả khi module đang tắt.
#[autoxide_kernel::async_trait]
impl EventHandler for People {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = deleted_user(event) else { return Ok(()) };
        let tenant = &event.tenant;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Parcel>().set(Parcel::CREATED_BY, None);
            update.filter(Parcel::CREATED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Parcel>().set(Parcel::DOING_BY, None);
            update.filter(Parcel::DOING_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<History>().set(History::CREATED_BY, None);
            update.filter(History::CREATED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Cash>().set(Cash::CHECKED_BY, None);
            update.filter(Cash::CHECKED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Cash>().set(Cash::REPORTED_BY, None);
            update.filter(Cash::REPORTED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Update>().set(Update::CREATED_BY, None);
            update.filter(Update::CREATED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Tariff>().set(Tariff::CREATED_BY, None);
            update.filter(Tariff::CREATED_BY.eq(Some(user))).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}

/// Bỏ chữ tự do của các kiện đã đóng lâu, và xoá tin cũ. Mỗi mẻ một transaction.
pub(crate) async fn forget_due(tenant: &TenantContext) -> Result<(), Error> {
    let now = Timestamp::now();
    let old = now - Duration::from_days(i64::from(WORDS_DAYS));
    loop {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::CLOSED_AT.lte(Some(old)));
        let find = find.filter(Parcel::CLEANED_AT.is_null());
        let find = find.order_asc(Parcel::CLOSED_AT).select((Parcel::ID,));
        let ids: Vec<Uuid> = find.limit(BATCH).all().await?.into_iter().map(|(id,)| id).collect();
        if ids.is_empty() {
            break;
        }
        let ids = &ids;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction
                .update::<Parcel>()
                .set(Parcel::NOTE, None)
                .set(Parcel::CANCEL_NOTE, None);
            let update = update.set(Parcel::CLEANED_AT, Some(now));
            update.filter(Parcel::ID.is_in(ids.iter().copied())).exec().await?;
            let update = transaction.update::<History>().set(History::NOTE, None);
            update.filter(History::PARCEL_ID.is_in(ids.iter().copied())).exec().await?;
            let update = transaction.update::<Cash>().set(Cash::CHECK_NOTE, None);
            update.filter(Cash::PARCEL_ID.is_in(ids.iter().copied())).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
    }
    let work = move || async move {
        let transaction = tenant.db().begin_write().await?;
        let gone = Cond::all()
            .with(Update::DONE_AT.lt(Some(now - Duration::from_days(UPDATE_DAYS))))
            .with(Update::STATE.ne(update_state::WAITING.to_owned()));
        transaction.delete::<Update>().filter(gone).exec().await?;
        transaction.commit().await
    };
    tenant.db().write_with_retry(work).await
}
