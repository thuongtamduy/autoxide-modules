//! Trait `api::Orders` cho module khác, dựng trên cùng service với REST.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use crate::api::{
    BuyerMessage, BuyerProof, CollectedCash, Discounts, MAX_IDS, OrderInfo, Orders, Parcel,
    PartInfo, PaymentResult, Payments, RefundOutcome, ShipTo, ShippingRates,
};
use crate::balance;
use crate::entity::{Order, Part, method, payment_status, status};
use crate::errors::order_not_found;
use crate::lifecycle::Carrier;
use crate::notice::Teller;
use crate::payments::{self, Received};
use crate::read::{Mine, parts_by_order, placed};
use crate::service::{OrderService, Right, Who};

pub(crate) struct Provided(pub(crate) Arc<OrderService>, pub(crate) Arc<Teller>);

fn part(row: Part) -> PartInfo {
    PartInfo {
        id: row.id,
        variant_id: row.variant_id,
        kind: row.kind,
        sku: row.sku,
        name: row.name,
        label: row.label,
        unit: row.unit,
        quantity: row.quantity,
        returned_quantity: row.returned_quantity,
        tax_category: row.tax_category,
        tax_rate: row.tax_rate,
        amount_minor: row.amount_minor,
        discount_minor: row.discount_minor,
        net_minor: row.net_minor,
        tax_minor: row.tax_minor,
        total_minor: row.total_minor,
    }
}

/// Địa chỉ của đơn nhận tại cửa hàng (hàng `age_declaration`) là nơi ở người mua khai, không phải nơi giao.
fn ship_to(order: &Order) -> Option<ShipTo> {
    if order.pickup {
        return None;
    }
    Some(ShipTo {
        line: order.address_line.clone()?,
        name: order.recipient_name.clone()?,
        phone: order.recipient_phone.clone(),
        country: order.country.clone().unwrap_or_default(),
        province_code: order.province_code.clone().unwrap_or_default(),
        province_name: order.province_name.clone().unwrap_or_default(),
        commune_code: order.commune_code.clone().unwrap_or_default(),
        commune_name: order.commune_name.clone().unwrap_or_default(),
    })
}

fn info(order: Order, parts: Vec<Part>) -> Result<OrderInfo, Error> {
    let currency = balance::currency(&order)?;
    let ship_to = ship_to(&order);
    let due_minor = balance::of(&order)?.due;
    Ok(OrderInfo {
        id: order.id,
        number: order.number.unwrap_or_default(),
        org_id: order.org_id,
        customer_id: order.customer_id,
        user_id: order.user_id,
        status: order.status,
        payment_status: order.payment_status,
        delivery_status: order.delivery_status,
        currency,
        goods_minor: order.goods_minor,
        discount_minor: order.discount_minor,
        shipping_minor: order.shipping_minor,
        net_minor: order.net_minor,
        tax_minor: order.tax_minor,
        total_minor: order.total_minor,
        paid_minor: order.paid_minor,
        refunded_minor: order.refunded_minor,
        returned_minor: order.returned_minor,
        taxed_on: order.taxed_on,
        tax_final: order.tax_final,
        payment_method: order.payment_method,
        cash_allowed: !order.no_cash,
        due_minor,
        shipping_method: order.shipping_method,
        shipping_code: order.shipping_code,
        pickup: order.pickup,
        placed_at: order.placed_at.unwrap_or(order.created_at),
        promised: order.promised_from.zip(order.promised_by),
        late_told: order.late_told_at.is_some(),
        shipped_at: order.shipped_at,
        delivered_at: order.delivered_at,
        ship_to,
        address_changed_at: order.address_changed_at,
        parts: parts.into_iter().map(part).collect(),
    })
}

#[autoxide_kernel::async_trait]
impl Orders for Provided {
    async fn orders(&self, tenant: &TenantContext, ids: &[Uuid]) -> Result<Vec<OrderInfo>, Error> {
        if ids.len() > MAX_IDS {
            return Err(Error::internal("too many orders were asked for at once"));
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Order>().filter(Order::ID.is_in(ids.iter().copied()));
        let rows = find.filter(placed()).order_asc(Order::ID).all().await?;
        let mut parts = parts_by_order(&read, ids).await?;
        rows.into_iter()
            .map(|order| {
                let own = parts.remove(&order.id).unwrap_or_default();
                info(order, own)
            })
            .collect()
    }

    async fn payment_result(
        &self,
        tenant: &TenantContext,
        gateway: &str,
        result: PaymentResult<'_>,
    ) -> Result<(), Error> {
        self.0.payment_result(tenant, gateway, result).await
    }

    async fn refund_result(
        &self,
        tenant: &TenantContext,
        gateway: &str,
        refund_id: Uuid,
        outcome: RefundOutcome,
    ) -> Result<(), Error> {
        self.0.refund_result(tenant, gateway, refund_id, outcome).await
    }

    async fn shipped(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        order_id: Uuid,
        parcel: Parcel<'_>,
    ) -> Result<(), Error> {
        let left_at = parcel.left_at;
        let parcel = Carrier::checked(parcel.carrier, parcel.tracking_code)?.left_at(left_at);
        let who = Who::module(actor);
        self.0.ship(tenant, &who, Right::System, order_id, &parcel).await.map(drop)
    }

    async fn delivered(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        order_id: Uuid,
        at: Option<Timestamp>,
    ) -> Result<(), Error> {
        self.0.deliver(tenant, &Who::module(actor), Right::System, order_id, at).await.map(drop)
    }

    async fn overdue(
        &self,
        tenant: &TenantContext,
        today: Date,
        after: Option<Uuid>,
    ) -> Result<Vec<OrderInfo>, Error> {
        let read = tenant.db().read_latest();
        let open = [status::CONFIRMED, status::PREPARING, status::SHIPPED].map(str::to_owned);
        let find = read.find::<Order>().filter(Order::STATUS.is_in(open));
        // Đơn trả trước còn nợ thì cửa hàng đang chờ người mua, không phải ngược lại.
        let paid = [payment_status::PAID, payment_status::PARTLY_REFUNDED].map(str::to_owned);
        let cod = Order::PAYMENT_METHOD.eq(method::COD.to_owned());
        let find = find.filter(Cond::any().with(cod).with(Order::PAYMENT_STATUS.is_in(paid)));
        let find = find.filter(Order::PROMISED_BY.lt(Some(today)));
        let find = find.filter(Order::LATE_TOLD_AT.is_null());
        let find = find.filter(Order::ID.gt(after.unwrap_or_else(Uuid::nil)));
        let limit = u64::try_from(MAX_IDS).unwrap_or(1);
        let rows = find.order_asc(Order::ID).limit(limit).all().await?;
        let ids: Vec<Uuid> = rows.iter().map(|order| order.id).collect();
        let mut parts = parts_by_order(&read, &ids).await?;
        rows.into_iter()
            .map(|order| {
                let own = parts.remove(&order.id).unwrap_or_default();
                info(order, own)
            })
            .collect()
    }

    // Không đổi `updated_at`: người đang sửa đơn không phải đọc lại vì một dấu nội bộ.
    async fn told_late(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Order>();
            let update = update.set(Order::LATE_TOLD_AT, Some(Timestamp::now()));
            let update = update.filter(Order::ID.eq(order_id));
            update.filter(Order::LATE_TOLD_AT.is_null()).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    async fn undelivered(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        order_id: Uuid,
        restock: bool,
    ) -> Result<(), Error> {
        let who = Who::module(actor);
        self.0.undeliver(tenant, &who, Right::System, order_id, restock, None).await.map(drop)
    }

    async fn order_of_buyer(
        &self,
        tenant: &TenantContext,
        proof: BuyerProof<'_>,
    ) -> Result<OrderInfo, Error> {
        let order = match proof {
            BuyerProof::Account { user_id, order_id } => {
                self.0.my_order(tenant, &Mine::Account(user_id), order_id).await?
            }
            BuyerProof::Key { number, access_key } => {
                self.0.guest_order(tenant, number, access_key).await?.0
            }
        };
        let mut parts = parts_by_order(&tenant.db().read_latest(), &[order.id]).await?;
        let own = parts.remove(&order.id).unwrap_or_default();
        info(order, own)
    }

    async fn collected(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        order_id: Uuid,
        cash: CollectedCash<'_>,
    ) -> Result<Uuid, Error> {
        let order = self.0.placed_order(tenant, order_id).await?;
        if cash.currency.code() != order.currency {
            return Err(payments::conflict());
        }
        let input = Received {
            key: cash.key.to_owned(),
            method: method::COD.to_owned(),
            amount_minor: cash.amount_minor,
            reference: None,
            note: cash.note.map(str::to_owned),
        };
        let who = Who::module(actor);
        let row = self.0.receive_money(tenant, &who, Right::System, order_id, &input).await?;
        Ok(row.id)
    }

    async fn tell_buyer(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        message: BuyerMessage<'_>,
    ) -> Result<(), Error> {
        let order = self.0.read_order(tenant, order_id).await?.ok_or_else(order_not_found)?;
        self.1.tell_buyer(tenant, &order, message.kind, message.mail, message.key).await
    }

    fn plug_payments(&self, gateway: Arc<dyn Payments>) -> Result<(), Error> {
        self.0.plugs.add_payments(gateway)
    }

    fn plug_shipping(&self, rates: Arc<dyn ShippingRates>) -> Result<(), Error> {
        self.0.plugs.set_shipping(rates)
    }

    fn plug_discounts(&self, discounts: Arc<dyn Discounts>) -> Result<(), Error> {
        self.0.plugs.set_discounts(discounts)
    }
}
