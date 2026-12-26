//! Dữ liệu về người mà module giữ: ai đã dùng khuyến mại ở đơn nào (chỉ ID khách, ID tài khoản), và ai soạn chương trình, tạo mã. Chỉ dùng database của khách thuê nên chạy cả khi module bị tắt.
//!
//! Xoá là gỡ ID khỏi dòng: lượt dùng và số tiền ở lại cho các con số của cửa hàng, không còn nói về ai. Người đó dùng tài khoản mới thì được tính như người mới.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PersonalData, Subject, SubjectData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{Batch, Code, Program, Use, UsedOrder};
use crate::service::PromotionService;

pub(crate) const CUSTOMER_MERGED: &str = "customers.customer_merged";
pub(crate) const CUSTOMER_DELETED: &str = "customers.customer_deleted";

pub(crate) struct People;

async fn uses_json(tenant: &TenantContext, which: Cond<Use>) -> Result<Vec<Value>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Use>().filter(which).order_asc(Use::ID).all().await?;
    let found = rows.into_iter().map(|row| {
        json!({
            "promotion_id": row.program_id,
            "order_id": row.order_id,
            "currency": row.currency,
            "discount_minor": row.amount_minor,
            "status": row.status,
            "at": row.created_at,
        })
    });
    Ok(found.collect())
}

/// Gỡ hồ sơ khách `gone` khỏi sổ, hay đổi sang hồ sơ `stays`.
async fn move_customer(
    tenant: &TenantContext,
    gone: Uuid,
    stays: Option<Uuid>,
) -> Result<(), Error> {
    let work = move || async move {
        let transaction = tenant.db().begin_write().await?;
        // Cùng thứ tự khoá với `uses.rs`: dòng đơn trước, lượt dùng sau.
        let update = transaction.update::<UsedOrder>().set(UsedOrder::CUSTOMER_ID, stays);
        update.filter(UsedOrder::CUSTOMER_ID.eq(Some(gone))).exec().await?;
        let update = transaction.update::<Use>().set(Use::CUSTOMER_ID, stays);
        update.filter(Use::CUSTOMER_ID.eq(Some(gone))).exec().await?;
        transaction.commit().await
    };
    tenant.db().write_with_retry(work).await
}

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read_latest();
        let programs = read.find::<Program>().filter(Program::CREATED_BY.eq(Some(user_id)));
        let codes = read.find::<Code>().filter(Code::CREATED_BY.eq(Some(user_id)));
        let batches = read.find::<Batch>().filter(Batch::CREATED_BY.eq(Some(user_id)));
        Ok(json!({
            "promotions_used": uses_json(tenant, Use::USER_ID.eq(Some(user_id))).await?,
            // Việc người này làm cho cửa hàng: chỉ con số.
            "promotions_drafted": programs.count().await?,
            "codes_added": codes.count().await?,
            "code_batches": batches.count().await?,
        }))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for People {
    /// Tài khoản bị xoá.
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = deleted_user(event) else { return Ok(()) };
        let tenant = &event.tenant;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<UsedOrder>().set(UsedOrder::USER_ID, None);
            update.filter(UsedOrder::USER_ID.eq(Some(user))).exec().await?;
            // Từng chương trình theo ID như mọi lệnh khoá nhiều chương trình.
            let find = transaction.find::<Program>().filter(Program::CREATED_BY.eq(Some(user)));
            for row in find.for_update().order_asc(Program::ID).all().await? {
                let update = transaction.update::<Program>().set(Program::CREATED_BY, None);
                update.filter(Program::ID.eq(row.id)).exec().await?;
            }
            let update = transaction.update::<Batch>().set(Batch::CREATED_BY, None);
            update.filter(Batch::CREATED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Code>().set(Code::CREATED_BY, None);
            update.filter(Code::CREATED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Use>().set(Use::USER_ID, None);
            update.filter(Use::USER_ID.eq(Some(user))).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}

// Email, số điện thoại không có ở đây: `customers` và `orders` giữ chúng, và nêu ID khách cho các module khác.
#[autoxide_kernel::async_trait]
impl SubjectData for People {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        let Subject::Contact(id) = subject else { return Ok(Value::Null) };
        let uses = uses_json(tenant, Use::CUSTOMER_ID.eq(Some(*id))).await?;
        Ok(if uses.is_empty() { Value::Null } else { json!({"promotions_used": uses}) })
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Subject::Contact(id) = subject else { return Ok(()) };
        move_customer(tenant, *id, None).await
    }
}

/// `customers` gộp hai hồ sơ (lượt dùng cộng lại, nên gộp hồ sơ không cho thêm lượt nào), hay xoá hẳn một hồ sơ.
pub(crate) struct Customers(pub(crate) Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Customers {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let id =
            |name: &str| event.payload[name].as_str().and_then(|raw| Uuid::parse_str(raw).ok());
        let tenant = &event.tenant;
        if event.name == CUSTOMER_DELETED {
            let gone = id("customer_id").or_else(|| id("id"));
            let gone = gone.ok_or_else(|| Error::internal("a deleted customer has no id"))?;
            return move_customer(tenant, gone, None).await;
        }
        let (Some(gone), Some(stays)) = (id("merged_id"), id("customer_id")) else {
            return Err(Error::internal("the event of merged customers has no ids"));
        };
        // Hồ sơ ở lại có thể đã gộp tiếp vào hồ sơ khác mà event này tới muộn: hỏi hồ sơ cuối cùng.
        let last = self.0.customers.customers(tenant, &[gone]).await?;
        let stays = last.get(&gone).map_or(stays, |customer| customer.id);
        move_customer(tenant, gone, Some(stays)).await
    }
}
