//! Trait `api::Inventory` cho module khác, dựng trên cùng service với REST.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantLatest};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::{
    Availability, Held, Hold, HoldKey, HoldLine, HoldRequest, HoldStatus, Inventory, LineCost,
    Quantity, ReturnRequest, StockQuery, UnitCost,
};
use crate::book::Who;
use crate::entity::{Lot, Reservation, ReservationLine, hold_status};
use crate::keys::Key;
use crate::service::InventoryService;
use crate::standing::standing;
use crate::worth::Worth;

pub(crate) struct Provided(pub(crate) Arc<InventoryService>);

fn status_of(status: &str) -> HoldStatus {
    match status {
        hold_status::COMMITTED => HoldStatus::Committed,
        hold_status::RELEASED => HoldStatus::Released,
        hold_status::EXPIRED => HoldStatus::Expired,
        _ => HoldStatus::Held,
    }
}

/// Các lần giữ `rows` kèm dòng của chúng, đúng thứ tự đưa vào. Hai câu truy vấn, dù bao nhiêu lần giữ.
pub(crate) async fn with_lines(
    read: &TenantLatest<'_>,
    rows: Vec<Reservation>,
) -> Result<Vec<Hold>, Error> {
    let find = read.find::<ReservationLine>();
    let find = find.filter(ReservationLine::RESERVATION_ID.is_in(rows.iter().map(|row| row.id)));
    let lines = find.order_asc(ReservationLine::ID).all().await?;
    let find = read.find::<Lot>().filter(Lot::ID.is_in(lines.iter().map(|line| line.lot_id)));
    let codes = find.select((Lot::ID, Lot::CODE)).all().await?;
    let codes: HashMap<Uuid, String> = codes.into_iter().collect();
    let mut by_hold: HashMap<Uuid, Vec<ReservationLine>> = HashMap::new();
    for line in lines {
        by_hold.entry(line.reservation_id).or_default().push(line);
    }
    let holds = rows.into_iter().map(|row| {
        let own = by_hold.remove(&row.id).unwrap_or_default();
        let row = standing(row, &own);
        let lines = own.into_iter().map(|line| HoldLine {
            variant_id: line.variant_id,
            warehouse_id: line.warehouse_id,
            lot: codes.get(&line.lot_id).filter(|code| !code.is_empty()).cloned(),
            quantity: line.quantity,
            returned: line.returned,
            status: status_of(&line.status),
            cost: line_cost(&line),
        });
        Hold {
            lines: lines.collect(),
            status: status_of(&row.status),
            quantity: row.quantity,
            id: row.id,
            module: row.owner,
            key: row.key,
            org_id: row.org_id,
            until: row.expires_at,
        }
    });
    Ok(holds.collect())
}

fn line_cost(line: &ReservationLine) -> Option<LineCost> {
    let worth = Worth::read(line.costed, line.cost_minor, line.cost_currency.as_deref()).ok()?;
    let cost = worth.cost()?;
    Some(LineCost { goods: worth.costed(), amount_minor: cost.minor(), currency: cost.currency() })
}

/// Một lần giữ kèm dòng của nó.
pub(crate) async fn one(tenant: &TenantContext, row: Reservation) -> Result<Hold, Error> {
    let read = tenant.db().read_latest();
    let mut holds = with_lines(&read, vec![row]).await?;
    holds.pop().ok_or_else(|| Error::internal("a hold lost its answer"))
}

#[autoxide_kernel::async_trait]
impl Inventory for Provided {
    async fn availability(
        &self,
        tenant: &TenantContext,
        query: StockQuery<'_>,
    ) -> Result<Vec<Availability>, Error> {
        self.0.available_at(tenant, query).await
    }

    async fn hold(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: HoldRequest<'_>,
    ) -> Result<Held, Error> {
        let key = Key::of_module(request.key)?;
        let outcome = self.0.hold_goods(tenant, &Who::new(actor), &key, request).await?;
        Ok(match outcome {
            Ok(row) => Held::Held(one(tenant, row).await?),
            Err(short) => Held::Short(short),
        })
    }

    async fn keep(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
        until: Option<Timestamp>,
    ) -> Result<Hold, Error> {
        one(tenant, self.0.keep_hold(tenant, &Who::new(actor), &Key::of_module(key)?, until).await?)
            .await
    }

    async fn release(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
    ) -> Result<Hold, Error> {
        one(tenant, self.0.release_hold(tenant, &Who::new(actor), &Key::of_module(key)?).await?)
            .await
    }

    async fn commit(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
    ) -> Result<Hold, Error> {
        one(tenant, self.0.commit_hold(tenant, &Who::new(actor), &Key::of_module(key)?).await?)
            .await
    }

    async fn take_back(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: ReturnRequest<'_>,
    ) -> Result<Hold, Error> {
        let hold = Key::of_module(request.hold)?;
        one(tenant, self.0.take_back_goods(tenant, &Who::new(actor), &hold, request).await?).await
    }

    async fn commit_part(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
        part_key: &str,
        lines: &[Quantity],
    ) -> Result<Hold, Error> {
        let (who, key) = (Who::new(actor), Key::of_module(key)?);
        one(tenant, self.0.commit_part(tenant, &who, &key, part_key, lines).await?).await
    }

    async fn change(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: HoldRequest<'_>,
    ) -> Result<Held, Error> {
        let key = Key::of_module(request.key)?;
        Ok(match self.0.change_hold(tenant, &Who::new(actor), &key, request).await? {
            Ok(row) => Held::Held(one(tenant, row).await?),
            Err(short) => Held::Short(short),
        })
    }

    async fn unit_costs(
        &self,
        tenant: &TenantContext,
        query: StockQuery<'_>,
    ) -> Result<Vec<UnitCost>, Error> {
        self.0.unit_costs_at(tenant, query, None).await
    }

    async fn find_hold(
        &self,
        tenant: &TenantContext,
        key: HoldKey<'_>,
    ) -> Result<Option<Hold>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Reservation>().filter(Key::of_module(key)?.filter());
        match find.one().await? {
            Some(row) => one(tenant, row).await.map(Some),
            None => Ok(None),
        }
    }
}
