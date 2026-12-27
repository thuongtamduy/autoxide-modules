//! Trait `api::Orders` cho module khác, dựng trên cùng service với REST.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::{
    Discounts, MAX_IDS, OrderInfo, Orders, Parcel, PartInfo, PaymentResult, Payments,
    RefundOutcome, ShipTo, ShippingRates,
};
use crate::balance;
use crate::entity::{Order, Part};
use crate::lifecycle::Carrier;
use crate::read::{parts_by_order, placed};
use crate::service::{OrderService, Right, Who};

pub(crate) struct Provided(pub(crate) Arc<OrderService>);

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
        placed_at: order.placed_at.unwrap_or(order.created_at),
        delivered_at: order.delivered_at,
        ship_to,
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
        let parcel = Carrier::checked(parcel.carrier, parcel.tracking_code)?;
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
