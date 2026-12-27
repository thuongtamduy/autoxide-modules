//! Đơn đi trước, kiện theo sau: cửa hàng bấm giao, bấm đã giao, huỷ ngay ở `orders`, hay người mua trả tiền trước khi hàng đi. Event chỉ là lời nhắc: mỗi lần đều hỏi lại đơn đang ở đâu,
//! nên event tới hai lần, tới sai thứ tự hay bị lỡ (lượt đầu ngày hỏi lại mọi kiện đang mở) đều ra cùng kết quả.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use orders::api::OrderInfo;
use uuid::Uuid;

use crate::api::ParcelStatus as Status;
use crate::cash::lock_of;
use crate::entity::{Parcel, cash_state, kind};
use crate::errors::is_refusal;
use crate::moves::{Right, Step, delivered_at, lock_parcel, next, save};
use crate::parcels::cash_of;
use crate::problems::{self, ORDER_CANCELLED};
use crate::service::{ShippingService, Who};
use crate::steps::{has_left, is_over, status_of};

/// Event của `orders` làm kiện phải xem lại đơn.
pub(crate) const EVENTS: [&str; 5] = [
    "orders.order_shipped",
    "orders.order_delivered",
    "orders.order_cancelled",
    "orders.order_edited",
    "orders.payment_changed",
];

pub(crate) struct Follower(pub(crate) Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Follower {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let field = if event.name == "orders.payment_changed" { "order_id" } else { "id" };
        let id = event.payload["after"][field].as_str().and_then(|id| Uuid::parse_str(id).ok());
        let Some(id) = id else { return Ok(()) };
        self.0.follow_order(&event.tenant, id).await
    }
}

impl ShippingService {
    /// Đưa mọi kiện của đơn `id` về đúng chỗ đơn đang ở.
    pub(crate) async fn follow_order(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::ORDER_ID.eq(id));
        let parcels = find.order_asc(Parcel::ID).all().await?;
        if parcels.is_empty() {
            return Ok(());
        }
        let Some(order) = self.orders.orders(tenant, &[id]).await?.pop() else { return Ok(()) };
        for parcel in parcels {
            self.follow(tenant, &order, &parcel).await?;
        }
        Ok(())
    }

    async fn follow(
        &self,
        tenant: &TenantContext,
        order: &OrderInfo,
        parcel: &Parcel,
    ) -> Result<(), Error> {
        let status = status_of(parcel);
        // Một lệnh đang đi giữa hai module: nó (hay job) sẽ ghi nốt phần của mình.
        if status == Status::Cancelled || parcel.doing.is_some() {
            return Ok(());
        }
        let now = Timestamp::now();
        match order.status.as_str() {
            // Giao rồi đơn mới huỷ (hãng báo giao một đơn chưa trả tiền, rồi đơn hết hạn): nay vướng vì đơn đã huỷ. Hết vướng rồi (có người đóng việc) thì thôi.
            "cancelled" if status == Status::Delivered && parcel.problem.is_some() => {
                self.off(tenant, parcel.id).await
            }
            "cancelled" if is_over(parcel) => Ok(()),
            "cancelled"
                if order.delivery_status == "undelivered" && parcel.kind != kind::PICKUP =>
            {
                let to = if status == Status::Lost { Status::Lost } else { Status::Returned };
                // Hàng còn bán được không thì đơn đã ghi rồi; ở đây chỉ cần biết là đã xong.
                let step = Step { restock: Some(false), ..Step::new(to, now) };
                self.put(tenant, parcel, &step).await
            }
            "cancelled" if has_left(status) => self.off(tenant, parcel.id).await,
            "cancelled" => {
                let who = &Who::system();
                let cancelled =
                    self.cancel_parcel(tenant, who, Right::System, parcel.id, None, false).await;
                match cancelled {
                    // Hãng không huỷ được: có người phải lấy hàng về hay tự huỷ ở hãng.
                    Err(error) if is_refusal(&error) => self.off(tenant, parcel.id).await,
                    other => other.map(drop),
                }
            }
            "delivered" | "completed" if status == Status::Delivered => {
                if order.due_minor == 0 {
                    // Tiền đã vào đơn bằng đường khác: không còn gì để hãng báo.
                    self.nothing_due(tenant, parcel.id).await?;
                }
                let same = parcel.delivered_at == order.delivered_at;
                if parcel.problem.is_none() && same {
                    return Ok(());
                }
                // Đơn đã giao xong: hết vướng, và lúc giao là lúc đơn đã ghi (thuế chốt theo nó).
                let at = order.delivered_at;
                self.amend(tenant, parcel.id, |after| {
                    problems::clear(after);
                    if let Some(at) = at {
                        delivered_at(after, at);
                    }
                })
                .await
            }
            "delivered" | "completed" if !is_over(parcel) => {
                let at = order.delivered_at.unwrap_or(now);
                self.put(tenant, parcel, &Step::new(Status::Delivered, at)).await?;
                if order.due_minor == 0 {
                    self.nothing_due(tenant, parcel.id).await?;
                }
                Ok(())
            }
            "shipped" if status == Status::Waiting && parcel.kind != kind::PICKUP => {
                let at = order.shipped_at.unwrap_or(now);
                self.put(tenant, parcel, &Step::new(Status::PickedUp, at)).await
            }
            "confirmed" | "preparing" | "shipped" if !is_over(parcel) => {
                self.follow_open(tenant, order, parcel.id).await
            }
            _ => Ok(()),
        }
    }

    /// Kiện `seen` đi bước mà đơn đã đi: không gọi lại `orders`.
    async fn put(&self, tenant: &TenantContext, seen: &Parcel, step: &Step) -> Result<(), Error> {
        let who = &Who::system();
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, seen.id).await?;
            // Kiện vừa được chính lệnh kia ghi, hay đang có lệnh khác: lượt sau xem lại.
            if before.updated_at != seen.updated_at {
                return Ok(());
            }
            self.apply(&transaction, tenant, who, &before, step, None).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Đơn đã huỷ mà hàng của kiện còn ở ngoài.
    async fn off(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        // Xem lại trên bản đã khoá: trong lúc hỏi hãng, có người đã huỷ kiện, ghi hàng về hay đóng việc.
        self.amend(tenant, id, |after| {
            let status = status_of(after);
            let done = after.settled
                || status == Status::Cancelled
                || (status == Status::Delivered && after.problem.is_none());
            if !done {
                problems::hold(after, ORDER_CANCELLED);
            }
        })
        .await
    }

    /// Sửa kiện `id` theo đơn; không có gì đổi, hay một lệnh đang đi dở, thì thôi.
    async fn amend(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        change: impl Fn(&mut Parcel) + Send + Sync,
    ) -> Result<(), Error> {
        let (who, change) = (&Who::system(), &change);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            if before.doing.is_some() {
                return Ok(());
            }
            let mut after = next(&before);
            change(&mut after);
            if after == (Parcel { updated_at: after.updated_at, ..before.clone() }) {
                return Ok(());
            }
            save(&transaction, &after).await?;
            self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    async fn nothing_due(&self, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
        let who = &Who::system();
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let parcel = lock_parcel(&transaction, id).await?;
            self.void_cash(&transaction, tenant, who, &parcel).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Số đơn còn nợ, hay địa chỉ giao, đổi trước khi giao: kiện theo. Hãng đã nhận số cũ, địa chỉ cũ thì không sửa được từ đây, nên kiện vướng ([`problems`]).
    async fn follow_open(
        &self,
        tenant: &TenantContext,
        order: &OrderInfo,
        id: Uuid,
    ) -> Result<(), Error> {
        let who = &Who::system();
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_parcel(&transaction, id).await?;
            if is_over(&before) || before.doing.is_some() {
                return Ok(());
            }
            let mut after = next(&before);
            if let Some(to) = &order.ship_to
                && order.address_changed_at > before.address_at
            {
                after.address_at = order.address_changed_at;
                after.province_code = Some(to.province_code.clone());
                after.commune_code = Some(to.commune_code.clone());
            }
            // Đã có tiền của kiện này: đơn bớt nợ là vì chính nó.
            let cash = lock_of(&transaction, id).await?;
            let waits = [cash_state::OPEN, cash_state::VOID];
            if cash.is_none_or(|cash| waits.contains(&cash.state.as_str())) {
                after.cash_minor = cash_of(order);
            }
            if after == (Parcel { updated_at: after.updated_at, ..before.clone() }) {
                return Ok(());
            }
            problems::compare(&mut after);
            save(&transaction, &after).await?;
            if after.cash_minor != before.cash_minor {
                self.expect_cash(&transaction, tenant, who, &after).await?;
            }
            self.parcel_events(&transaction, tenant, who, Some(&before), &after).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}
