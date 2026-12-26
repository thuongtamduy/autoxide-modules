//! Trait `api::Shipping` cho module khác, dựng trên cùng service với REST.

use std::sync::Arc;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use std::collections::HashMap;
use uuid::Uuid;

use crate::api::{Carrier, MAX_IDS, ParcelInfo, Shipping};
use crate::entity::{Cash, Parcel};
use crate::service::ShippingService;
use crate::steps::status_of;

pub(crate) struct Provided(pub(crate) Arc<ShippingService>);

#[autoxide_kernel::async_trait]
impl Shipping for Provided {
    fn plug_carrier(&self, carrier: Arc<dyn Carrier>) -> Result<(), Error> {
        self.0.carriers.add(carrier)
    }

    async fn parcels(
        &self,
        tenant: &TenantContext,
        order_ids: &[Uuid],
    ) -> Result<Vec<ParcelInfo>, Error> {
        if order_ids.len() > MAX_IDS {
            return Err(Error::internal("the parcels of too many orders were asked for at once"));
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>();
        let find = find.filter(Parcel::ORDER_ID.is_in(order_ids.iter().copied()));
        let rows = find.order_asc(Parcel::ID).all().await?;
        let ids = rows.iter().map(|row| row.id);
        let cash = read.find::<Cash>().filter(Cash::PARCEL_ID.is_in(ids)).all().await?;
        let cash: HashMap<Uuid, Option<i64>> =
            cash.into_iter().map(|row| (row.parcel_id, row.collected_minor)).collect();
        rows.into_iter()
            .map(|row| {
                Ok(ParcelInfo {
                    status: status_of(&row),
                    currency: Currency::parse(&row.currency).map_err(Error::internal)?,
                    collected_minor: cash.get(&row.id).copied().flatten(),
                    id: row.id,
                    number: row.number,
                    org_id: row.org_id,
                    order_id: row.order_id,
                    carrier: row.carrier_name,
                    tracking_code: row.tracking_code,
                    cash_minor: row.cash_minor,
                    picked_up_at: row.picked_up_at,
                    delivered_at: row.delivered_at,
                })
            })
            .collect()
    }
}
