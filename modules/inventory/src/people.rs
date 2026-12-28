//! Dữ liệu về người mà module giữ: ai lập dòng sổ và chứng từ. Tài khoản bị xoá thì bỏ dấu tên đó, con số của sổ không đổi; chạy cả khi
//! module đang tắt. Nhật ký của core vẫn giữ ai đã làm gì, theo hạn của nó.

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{Count, Entry, Movement, Purchase, Reservation, Transfer};

pub(crate) struct People;

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    /// Chỉ ID, loại và ngày: chữ trong phiếu là của cửa hàng, không phải dữ liệu về người này.
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read();
        let find = read.find::<Movement>().filter(Movement::CREATED_BY.eq(Some(user_id)));
        let movements = find.order_asc(Movement::ID);
        let movements = movements.select((Movement::ID, Movement::KIND, Movement::CREATED_AT));
        let movements = movements.all().await?;
        let find = read.find::<Entry>().filter(Entry::CREATED_BY.eq(Some(user_id)));
        let find = find.order_asc(Entry::ID);
        let entries = find.select((Entry::ID, Entry::KIND, Entry::CREATED_AT)).all().await?;
        let find = read.find::<Transfer>();
        let find = find.filter(
            Cond::any()
                .with(Transfer::CREATED_BY.eq(Some(user_id)))
                .with(Transfer::CLOSED_BY.eq(Some(user_id)))
                .with(Transfer::SETTLED_BY.eq(Some(user_id))),
        );
        let transfers = find.order_asc(Transfer::ID).all().await?;
        let find = read.find::<Count>();
        let find = find.filter(
            Cond::any()
                .with(Count::CREATED_BY.eq(Some(user_id)))
                .with(Count::CLOSED_BY.eq(Some(user_id))),
        );
        let counts = find.order_asc(Count::ID).all().await?;
        let find = read.find::<Reservation>().filter(Reservation::CREATED_BY.eq(Some(user_id)));
        let holds = find.order_asc(Reservation::ID);
        let holds = holds.select((Reservation::ID, Reservation::CREATED_AT)).all().await?;
        let find = read.find::<Purchase>();
        let find = find.filter(
            Cond::any()
                .with(Purchase::CREATED_BY.eq(Some(user_id)))
                .with(Purchase::CLOSED_BY.eq(Some(user_id))),
        );
        let purchases = find.order_asc(Purchase::ID).all().await?;
        let mine = |by: Option<Uuid>| by == Some(user_id);
        Ok(json!({
            "movements": movements.iter()
                .map(|(id, kind, at)| json!({"id": id, "kind": kind, "created_at": at}))
                .collect::<Vec<_>>(),
            "stock_ledger": entries.iter()
                .map(|(id, kind, at)| json!({"id": id, "kind": kind, "created_at": at}))
                .collect::<Vec<_>>(),
            "transfers": transfers.iter()
                .map(|row| json!({
                    "id": row.id,
                    "sent_at": mine(row.created_by).then_some(row.sent_at),
                    "closed_at": row.closed_at.filter(|_| mine(row.closed_by)),
                    "settled_at": row.settled_at.filter(|_| mine(row.settled_by)),
                }))
                .collect::<Vec<_>>(),
            "purchases": purchases.iter()
                .map(|row| json!({
                    "id": row.id,
                    "created_at": mine(row.created_by).then_some(row.created_at),
                    "closed_at": row.closed_at.filter(|_| mine(row.closed_by)),
                }))
                .collect::<Vec<_>>(),
            "stock_counts": counts.iter()
                .map(|row| json!({
                    "id": row.id,
                    "started_at": mine(row.created_by).then_some(row.created_at),
                    "closed_at": row.closed_at.filter(|_| mine(row.closed_by)),
                }))
                .collect::<Vec<_>>(),
            "holds": holds.iter()
                .map(|(id, at)| json!({"id": id, "created_at": at}))
                .collect::<Vec<_>>(),
        }))
    }

    /// Những tài khoản mà phần nhận `USER_DELETED` ở dưới còn dấu để bỏ. Mọi ID đều là người đã gọi một lệnh, ở đây hay ở module gọi sang (`orders`).
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let transfers = || read.find::<Transfer>();
        let purchases = || read.find::<Purchase>();
        let counts = || read.find::<Count>();
        Ok(page.merge([
            page.read(read.find::<Reservation>(), Reservation::CREATED_BY).await?,
            page.read(transfers(), Transfer::CREATED_BY).await?,
            page.read(transfers(), Transfer::CLOSED_BY).await?,
            page.read(transfers(), Transfer::SETTLED_BY).await?,
            page.read(purchases(), Purchase::CREATED_BY).await?,
            page.read(purchases(), Purchase::CLOSED_BY).await?,
            page.read(counts(), Count::CREATED_BY).await?,
            page.read(counts(), Count::CLOSED_BY).await?,
            page.read(read.find::<Movement>(), Movement::CREATED_BY).await?,
            page.read(read.find::<Entry>(), Entry::CREATED_BY).await?,
        ]))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for People {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = deleted_user(event) else { return Ok(()) };
        let transaction = event.tenant.db().begin_write().await?;
        // Cùng thứ tự khoá như mọi lệnh: chứng từ trước, dòng sổ sau.
        let update = transaction.update::<Reservation>().set(Reservation::CREATED_BY, None);
        update.filter(Reservation::CREATED_BY.eq(Some(user))).exec().await?;
        let update = transaction.update::<Transfer>().set(Transfer::CREATED_BY, None);
        update.filter(Transfer::CREATED_BY.eq(Some(user))).exec().await?;
        let update = transaction.update::<Transfer>().set(Transfer::CLOSED_BY, None);
        update.filter(Transfer::CLOSED_BY.eq(Some(user))).exec().await?;
        let update = transaction.update::<Transfer>().set(Transfer::SETTLED_BY, None);
        update.filter(Transfer::SETTLED_BY.eq(Some(user))).exec().await?;
        let update = transaction.update::<Purchase>().set(Purchase::CREATED_BY, None);
        update.filter(Purchase::CREATED_BY.eq(Some(user))).exec().await?;
        let update = transaction.update::<Purchase>().set(Purchase::CLOSED_BY, None);
        update.filter(Purchase::CLOSED_BY.eq(Some(user))).exec().await?;
        let update = transaction.update::<Count>().set(Count::CREATED_BY, None);
        update.filter(Count::CREATED_BY.eq(Some(user))).exec().await?;
        let update = transaction.update::<Count>().set(Count::CLOSED_BY, None);
        update.filter(Count::CLOSED_BY.eq(Some(user))).exec().await?;
        let update = transaction.update::<Movement>().set(Movement::CREATED_BY, None);
        update.filter(Movement::CREATED_BY.eq(Some(user))).exec().await?;
        // Chỗ duy nhất ngoài `book.rs` chạm vào dòng sổ: bỏ dấu tên, không chạm con số nào.
        let update = transaction.update::<Entry>().set(Entry::CREATED_BY, None);
        update.filter(Entry::CREATED_BY.eq(Some(user))).exec().await?;
        transaction.commit().await
    }
}
