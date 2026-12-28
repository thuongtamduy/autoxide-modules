//! Ghi sổ các giá đã tới giờ, cho job ở `job.rs`.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::changes::PriceService;
use super::entity::PricePlan;
use super::ledger::Ledger;
use crate::entity::Product;
impl PriceService {
    /// Ghi sổ giá đã tới giờ của tối đa `limit` sản phẩm trong khách, mỗi sản phẩm một transaction. Trả số sản phẩm đã xem. Sản phẩm nào lỗi thì vào
    /// `failed` và lượt sau bỏ qua nó: một sản phẩm hỏng không giữ giá của mọi sản phẩm đứng sau.
    pub(super) async fn settle_due(
        &self,
        tenant: &TenantContext,
        limit: u64,
        failed: &mut BTreeMap<Uuid, Error>,
    ) -> Result<usize, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<PricePlan>().filter(PricePlan::DUE_AT.lte(Some(Timestamp::now())));
        let find = find.filter(!PricePlan::PRODUCT_ID.is_in(failed.keys().copied()));
        let due = find.order_asc(PricePlan::DUE_AT).limit(limit).all().await?;
        let due: BTreeSet<Uuid> = due.into_iter().map(|plan| plan.product_id).collect();
        for id in &due {
            let settled = tenant.db().write_with_retry(|| self.settle_one(tenant, *id)).await;
            if let Err(error) = settled {
                tracing::error!(product_id = %id, %error, "the price changes of a product could not be booked");
                failed.insert(*id, error);
            }
        }
        Ok(due.len())
    }

    /// Lúc phải ghi sổ lần tới, không kể các sản phẩm `failed`.
    pub(super) async fn next_due(
        &self,
        tenant: &TenantContext,
        failed: &BTreeMap<Uuid, Error>,
    ) -> Result<Option<Timestamp>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<PricePlan>().filter(PricePlan::DUE_AT.is_not_null());
        let find = find.filter(!PricePlan::PRODUCT_ID.is_in(failed.keys().copied()));
        Ok(find.order_asc(PricePlan::DUE_AT).limit(1).one().await?.and_then(|plan| plan.due_at))
    }

    async fn settle_one(&self, tenant: &TenantContext, product_id: Uuid) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Product>().with_deleted().filter(Product::ID.eq(product_id));
        let products = find.for_update().all().await?;
        if products.is_empty() {
            // Không còn sản phẩm: không còn gì để ghi, đừng để job tìm thấy nó mãi.
            let update = transaction.update::<PricePlan>().set(PricePlan::DUE_AT, None);
            update.filter(PricePlan::PRODUCT_ID.eq(product_id)).exec().await?;
        }
        let (outbox, actor, now) = (&self.outbox, Actor::system(), Timestamp::now());
        let ledger = Ledger { transaction: &transaction, tenant, outbox, actor, now };
        ledger.settle(products).await?;
        transaction.commit().await
    }
}
