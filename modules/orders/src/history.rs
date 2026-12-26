//! Sổ lịch sử của đơn: chỉ thêm. Một chỗ ghi ([`OrderService::moved`]): đơn đổi thì dòng sổ và event ghi cùng transaction, không cái nào thiếu cái kia.

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Change, Event};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{History, Order};
use crate::events::{self, OrderSnapshot, order_subject};
use crate::service::{OrderService, Who};

/// Việc đã làm với đơn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Placed,
    Confirmed,
    Preparing,
    Shipped,
    Delivered,
    Completed,
    Cancelled,
    Edited,
    StockShort,
    PaymentRecorded,
    RefundRecorded,
    PaymentReversed,
    ReturnRequested,
    ReturnAnswered,
    ReturnReceived,
}

impl Action {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Action::Placed => "placed",
            Action::Confirmed => "confirmed",
            Action::Preparing => "preparing",
            Action::Shipped => "shipped",
            Action::Delivered => "delivered",
            Action::Completed => "completed",
            Action::Cancelled => "cancelled",
            Action::Edited => "edited",
            Action::StockShort => "stock_short",
            Action::PaymentRecorded => "payment",
            Action::RefundRecorded => "refund",
            Action::PaymentReversed => "payment_reversed",
            Action::ReturnRequested => "return_requested",
            Action::ReturnAnswered => "return_answered",
            Action::ReturnReceived => "return_received",
        }
    }
}

impl OrderService {
    /// Ghi dòng sổ "`before` thành `after`".
    pub(crate) async fn note(
        &self,
        transaction: &TenantTx,
        who: &Who,
        action: Action,
        before: &str,
        after: &Order,
        note: Option<String>,
    ) -> Result<(), Error> {
        let row = History {
            id: Uuid::now_v7(),
            tenant_id: after.tenant_id,
            order_id: after.id,
            action: action.as_str().to_owned(),
            status_before: before.to_owned(),
            status_after: after.status.clone(),
            note,
            created_by: who.user_id,
            created_by_kind: who.kind.clone(),
            created_at: Timestamp::now(),
        };
        transaction.insert(row).exec().await.map(drop)
    }

    /// Đơn đi từ `before` tới `after`: dòng sổ và event của việc `action`. Tiền và trả hàng có event riêng (`payments.rs`, `returns.rs`).
    #[expect(clippy::too_many_arguments)]
    pub(crate) async fn moved(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        action: Action,
        before: Option<&Order>,
        after: &Order,
        note: Option<String>,
    ) -> Result<(), Error> {
        let was = before.map_or("", |before| before.status.as_str());
        self.note(transaction, who, action, was, after, note).await?;
        let (old, new) = (before.map(OrderSnapshot::of), OrderSnapshot::of(after));
        let change = match old {
            Some(old) => Change::updated(old, new),
            None => Change::created(new),
        };
        match action {
            Action::Placed => {
                self.tell(transaction, tenant, who, after, &events::OrderPlaced(change)).await
            }
            Action::Confirmed => {
                self.tell(transaction, tenant, who, after, &events::OrderConfirmed(change)).await
            }
            Action::Preparing => {
                self.tell(transaction, tenant, who, after, &events::OrderPreparing(change)).await
            }
            Action::Shipped => {
                self.tell(transaction, tenant, who, after, &events::OrderShipped(change)).await
            }
            Action::Delivered => {
                self.tell(transaction, tenant, who, after, &events::OrderDelivered(change)).await
            }
            Action::Completed => {
                self.tell(transaction, tenant, who, after, &events::OrderCompleted(change)).await
            }
            Action::Cancelled => {
                self.tell(transaction, tenant, who, after, &events::OrderCancelled(change)).await
            }
            Action::Edited => {
                self.tell(transaction, tenant, who, after, &events::OrderEdited(change)).await
            }
            Action::StockShort => {
                self.tell(transaction, tenant, who, after, &events::StockShort(change)).await
            }
            Action::PaymentRecorded
            | Action::RefundRecorded
            | Action::PaymentReversed
            | Action::ReturnRequested
            | Action::ReturnAnswered
            | Action::ReturnReceived => Ok(()),
        }
    }

    async fn tell<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        who: &Who,
        order: &Order,
        event: &E,
    ) -> Result<(), Error> {
        self.outbox.record(transaction, tenant, who.actor, order_subject(order.id), event).await
    }
}
