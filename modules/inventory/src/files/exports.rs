//! File xuất: tồn, sổ, đơn mua, phiếu chuyển, số sê-ri. Bộ lọc chỉ thu hẹp thứ người xuất được xem; giá vốn chỉ có khi họ có `inventory.costs.read` ở nút của dòng đó.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::db::{Col, Cond, Queries as _, TenantLatest};
use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportFilters, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::module::StartContext;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{
    Lot, Purchase, PurchaseLine, Serial, Stock, Transfer, TransferLine, Warehouse, kind, level,
    purchase_status, serial_state, transfer_status,
};
use crate::goods::Goods;
use crate::permissions::INVENTORY_READ;
use crate::purchases::suppliers_of;
use crate::service::InventoryService;
use crate::stock::EntryFilter;

const WAREHOUSE: ExportColumn = ExportColumn::text("warehouse", "Code of the warehouse.");
const SKU: ExportColumn =
    ExportColumn::text("sku", "SKU of the variant; empty when it is no longer in the catalog.");

const HOUSE: ExportFilter = ExportFilter::uuid("warehouse_id", "Only this warehouse.");
const UNIT: ExportFilter =
    ExportFilter::uuid("org_id", "Only warehouses of exactly this unit, not of the ones below it.");
const FROM: ExportFilter =
    ExportFilter::date("created_from", "Only from this day (UTC) on, the day itself included.");
const TO: ExportFilter =
    ExportFilter::date("created_to", "Only up to this day (UTC), the day itself included.")
        .not_before("created_from");

const STOCK_COLUMNS: [ExportColumn; 14] = [
    WAREHOUSE,
    SKU,
    ExportColumn::text("name", "Name of the product and the options of the variant."),
    ExportColumn::text("location", "Where it lies in the warehouse."),
    ExportColumn::text("lot", "Number of the lot; empty: not tracked by lot."),
    ExportColumn::new("manufactured_on", ColumnKind::Date, "Date of manufacture."),
    ExportColumn::new("expires_on", ColumnKind::Date, "Last day it may be used."),
    ExportColumn::new(
        "expected",
        ColumnKind::Integer,
        "How many are in the warehouse, by the ledger.",
    ),
    ExportColumn::new(
        "sequence",
        ColumnKind::Integer,
        "Last line of the ledger these numbers include. Leave it as it is when you import the file.",
    ),
    ExportColumn::new("reserved", ColumnKind::Integer, "How many of them are held for orders."),
    ExportColumn::new(
        "counted",
        ColumnKind::Integer,
        "Empty: fill it in and import the file as a stock count.",
    ),
    ExportColumn::new(
        "cost_known",
        ColumnKind::Integer,
        "Of how many of the goods the cost is known; empty without `inventory.costs.read`.",
    ),
    ExportColumn::new(
        "cost",
        ColumnKind::Integer,
        "What those goods cost together, in the smallest unit of the currency.",
    ),
    ExportColumn::text("currency", "Currency of `cost`."),
];

const LEVELS: [&str; 3] = level::ALL;
const STOCK_FILTERS: [ExportFilter; 5] = [
    HOUSE,
    UNIT,
    ExportFilter::choice(
        "level",
        &LEVELS,
        "Only variants that are at this level in their warehouse.",
    ),
    ExportFilter::text("location", "Only what lies at a place that starts with this.")
        .max_length(64),
    ExportFilter::boolean("in_stock", "`true`: only lots with goods left."),
];

const LEDGER_COLUMNS: [ExportColumn; 17] = [
    ExportColumn::new("created_at", ColumnKind::Timestamp, "When."),
    WAREHOUSE,
    SKU,
    ExportColumn::text("lot", "Number of the lot."),
    ExportColumn::new(
        "sequence",
        ColumnKind::Integer,
        "1, 2, 3… for each variant in each warehouse.",
    ),
    ExportColumn::text("kind", "Kind of the line, such as `receipt` or `sale`."),
    ExportColumn::new(
        "on_hand_change",
        ColumnKind::Integer,
        "Change of the goods in the warehouse.",
    ),
    ExportColumn::new(
        "reserved_change",
        ColumnKind::Integer,
        "Change of the goods held for orders.",
    ),
    ExportColumn::new(
        "on_hand_after",
        ColumnKind::Integer,
        "Goods in the warehouse after this line.",
    ),
    ExportColumn::text("reason", "Code of the reason."),
    ExportColumn::text("reference", "Number of a document elsewhere, or the key of an order."),
    ExportColumn::new(
        "unit_cost",
        ColumnKind::Integer,
        "What one unit cost, in the smallest unit of the currency; empty without `inventory.costs.read`.",
    ),
    ExportColumn::text("currency", "Currency of `unit_cost` and `cost_change`."),
    ExportColumn::new("created_by", ColumnKind::Uuid, "The account that did it."),
    ExportColumn::new("source_id", ColumnKind::Uuid, "The document or hold that wrote the line."),
    ExportColumn::new(
        "cost_known_change",
        ColumnKind::Integer,
        "Change of the number of goods whose cost is known; empty without `inventory.costs.read`.",
    ),
    ExportColumn::new(
        "cost_change",
        ColumnKind::Integer,
        "Change of what the goods in stock cost, in the smallest unit of the currency.",
    ),
];

const KINDS: [&str; 11] = kind::ALL;
const LEDGER_FILTERS: [ExportFilter; 5] =
    [HOUSE, UNIT, ExportFilter::choice("kind", &KINDS, "Only lines of this kind."), FROM, TO];

const PURCHASE_COLUMNS: [ExportColumn; 13] = [
    ExportColumn::new("created_at", ColumnKind::Timestamp, "When it was ordered."),
    ExportColumn::new("purchase_id", ColumnKind::Uuid, "Id of the purchase."),
    WAREHOUSE,
    ExportColumn::text("supplier", "Code of the supplier."),
    ExportColumn::text("supplier_name", "Name of the supplier."),
    ExportColumn::text("reference", "Number of a document elsewhere."),
    ExportColumn::text("status", "`open`, `received`, `closed` or `cancelled`."),
    ExportColumn::new("expected_on", ColumnKind::Date, "The day the goods should arrive."),
    SKU,
    ExportColumn::new("quantity", ColumnKind::Integer, "How many were ordered."),
    ExportColumn::new("received", ColumnKind::Integer, "How many arrived."),
    ExportColumn::new(
        "unit_cost",
        ColumnKind::Integer,
        "What one costs, in the smallest unit of the currency; empty without `inventory.costs.read`.",
    ),
    ExportColumn::text("currency", "Currency of `unit_cost`."),
];

const PURCHASE_STATUSES: [&str; 4] = purchase_status::ALL;
const PURCHASE_FILTERS: [ExportFilter; 6] = [
    HOUSE,
    UNIT,
    ExportFilter::uuid("supplier_id", "Only from this supplier."),
    ExportFilter::choice("status", &PURCHASE_STATUSES, "Only purchases in this status."),
    FROM,
    TO,
];

const TRANSFER_COLUMNS: [ExportColumn; 16] = [
    ExportColumn::new("sent_at", ColumnKind::Timestamp, "When the goods left."),
    ExportColumn::new("transfer_id", ColumnKind::Uuid, "Id of the transfer."),
    ExportColumn::text("from", "Code of the warehouse the goods left."),
    ExportColumn::text(
        "to",
        "Code of the warehouse they go to; empty when it is in another tenant now.",
    ),
    ExportColumn::text("reference", "Number of a document elsewhere."),
    ExportColumn::text("status", "`in_transit`, `received`, `cancelled` or `handed_over`."),
    SKU,
    ExportColumn::text("lot", "Number of the lot."),
    ExportColumn::new("sent", ColumnKind::Integer, "How many were sent."),
    ExportColumn::new("received", ColumnKind::Integer, "How many of them arrived."),
    ExportColumn::new("extra", ColumnKind::Integer, "How many more arrived than were sent."),
    ExportColumn::new("returned", ColumnKind::Integer, "How many went back."),
    ExportColumn::new("lost", ColumnKind::Integer, "How many were given up, or handed over."),
    ExportColumn::new("missing", ColumnKind::Integer, "How many are on their way or missing."),
    ExportColumn::new(
        "cost",
        ColumnKind::Integer,
        "What the goods that did not arrive or go back cost together, in the smallest unit of the currency; empty without `inventory.costs.read` at the warehouse they left.",
    ),
    ExportColumn::text("currency", "Currency of `cost`."),
];

const TRANSFER_STATUSES: [&str; 4] = transfer_status::ALL;
const TRANSFER_FILTERS: [ExportFilter; 5] = [
    ExportFilter::uuid("warehouse_id", "Only from or to this warehouse."),
    ExportFilter::choice("status", &TRANSFER_STATUSES, "Only transfers in this status."),
    ExportFilter::boolean("discrepancy", "`true`: only those with a difference to settle."),
    FROM,
    TO,
];

const SERIAL_COLUMNS: [ExportColumn; 6] = [
    WAREHOUSE,
    SKU,
    ExportColumn::text("lot", "Number of the lot."),
    ExportColumn::text("serial", "The serial number."),
    ExportColumn::text("state", "`in_stock`, `in_transit`, `moved`, `sold` or `gone`."),
    ExportColumn::new("updated_at", ColumnKind::Timestamp, "Since when."),
];

const SERIAL_STATES: [&str; 5] = serial_state::ALL;
const SERIAL_FILTERS: [ExportFilter; 4] = [
    HOUSE,
    UNIT,
    ExportFilter::uuid("variant_id", "Only this variant."),
    ExportFilter::choice("state", &SERIAL_STATES, "Only pieces in this state."),
];

const STOCK: Exporter = Exporter::new(
    "inventory.stock",
    "The stock you may see, one row for each lot of each variant in each warehouse.",
    INVENTORY_READ.permission(),
    &STOCK_COLUMNS,
)
.filters(&STOCK_FILTERS);

const LEDGER: Exporter = Exporter::new(
    "inventory.ledger",
    "The stock ledger you may see, oldest line first.",
    INVENTORY_READ.permission(),
    &LEDGER_COLUMNS,
)
.filters(&LEDGER_FILTERS);

const PURCHASES: Exporter = Exporter::new(
    "inventory.purchases",
    "The purchases you may see, one row for each variant ordered.",
    INVENTORY_READ.permission(),
    &PURCHASE_COLUMNS,
)
.filters(&PURCHASE_FILTERS);

const TRANSFERS: Exporter = Exporter::new(
    "inventory.transfers",
    "The transfers you may see, one row for each lot of each variant sent.",
    INVENTORY_READ.permission(),
    &TRANSFER_COLUMNS,
)
.filters(&TRANSFER_FILTERS);

const SERIALS: Exporter = Exporter::new(
    "inventory.serials",
    "The serial numbers you may see, one row for each piece in each warehouse it was in.",
    INVENTORY_READ.permission(),
    &SERIAL_COLUMNS,
)
.filters(&SERIAL_FILTERS);

pub(super) const ALL: [Exporter; 5] = [STOCK, LEDGER, PURCHASES, TRANSFERS, SERIALS];

pub(super) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<InventoryService>,
) -> Result<(), Error> {
    context.export_handler(&STOCK, Arc::new(StockExport(service.clone())))?;
    context.export_handler(&LEDGER, Arc::new(LedgerExport(service.clone())))?;
    context.export_handler(&PURCHASES, Arc::new(PurchaseExport(service.clone())))?;
    context.export_handler(&TRANSFERS, Arc::new(TransferExport(service.clone())))?;
    context.export_handler(&SERIALS, Arc::new(SerialExport(service.clone())))
}

/// Khoảng thời gian của hai bộ lọc ngày: từ đầu ngày đầu tới hết ngày cuối. Không có ngày sau nó (năm 9999) thì không có điểm cuối.
fn days(filters: &ExportFilters) -> Result<(Option<Timestamp>, Option<Timestamp>), Error> {
    let from = filters.date("created_from")?.map(|day| day.start_of_day_utc());
    let after = filters.date("created_to")?.and_then(|day| day.succ());
    Ok((from, after.map(|day| day.start_of_day_utc())))
}

/// Mã của các kho `ids`.
async fn codes(
    tenant: &TenantContext,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, String>, Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<Warehouse>().filter(Warehouse::ID.is_in(ids));
    Ok(find.select((Warehouse::ID, Warehouse::CODE)).all().await?.into_iter().collect())
}

struct StockExport(Arc<InventoryService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for StockExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let filters = context.filters();
        let no_owner: Option<Col<Lot, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Lot::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let mut find = read.find::<Lot>().filter(allowed).filter(Lot::PROMISE.eq(false));
        if let Some(id) = filters.uuid("warehouse_id")? {
            find = find.filter(Lot::WAREHOUSE_ID.eq(id));
        }
        if let Some(id) = filters.uuid("org_id")? {
            find = find.filter(Lot::ORG_ID.eq(id));
        }
        if filters.boolean("in_stock")? == Some(true) {
            find = find.filter(Lot::ON_HAND.gt(0));
        }
        if let Some(level) = filters.text("level")? {
            let own = read.sub(Stock::ID).filter(Stock::LEVEL.eq(level.to_owned()));
            find = find.filter(Lot::STOCK_ID.in_sub(own));
        }
        if let Some(location) = filters.text("location")? {
            let own = read.sub(Stock::ID).filter(crate::stock::at_location(location));
            find = find.filter(Lot::STOCK_ID.in_sub(own));
        }
        let mut lots = find.page(Lot::ID, page).await?;
        let find = read.find::<Stock>();
        let find = find.filter(Stock::ID.is_in(lots.data.iter().map(|lot| lot.stock_id)));
        let stocks = find.select((Stock::ID, Stock::SEQUENCE, Stock::LOCATION)).all().await?;
        let stocks: HashMap<Uuid, (i64, Option<String>)> =
            stocks.into_iter().map(|(id, sequence, place)| (id, (sequence, place))).collect();
        // Đọc lại số SAU số thứ tự: lần sửa số chen vào giữa thì có số thứ tự lớn hơn, và lúc nhập lại dòng đó bị từ chối thay vì trừ hai lần.
        let find = read.find::<Lot>().filter(Lot::ID.is_in(lots.data.iter().map(|lot| lot.id)));
        let mut latest: HashMap<Uuid, Lot> =
            find.all().await?.into_iter().map(|lot| (lot.id, lot)).collect();
        lots.data = lots.data.into_iter().filter_map(|lot| latest.remove(&lot.id)).collect();
        let goods = lots.data.iter().map(|lot| lot.variant_id);
        let goods = Goods::load(self.0.catalog.as_ref(), tenant, goods).await?;
        let codes = codes(tenant, lots.data.iter().map(|lot| lot.warehouse_id)).await?;
        let units = lots.data.iter().map(|lot| lot.org_id);
        let costs = self.0.units_with_costs(tenant, principal, units).await?;
        Ok(lots.map(|lot| {
            let name = goods.name(lot.variant_id);
            let full = name.as_ref().map(|name| format!("{} {}", name.name, name.label));
            let sees = costs.contains(&lot.org_id);
            let stock = stocks.get(&lot.stock_id);
            ExportRow::new()
                .with("warehouse", codes.get(&lot.warehouse_id).cloned())
                .with("sku", name.map(|name| name.sku))
                .with("name", full.map(|full| full.trim().to_owned()))
                .with("location", stock.and_then(|(_, place)| place.clone()))
                .with("lot", Some(lot.code).filter(|code| !code.is_empty()))
                .with("manufactured_on", lot.manufactured_on)
                .with("expires_on", lot.expires_on)
                .with("expected", lot.on_hand)
                .with("sequence", stock.map(|(sequence, _)| *sequence))
                .with("reserved", lot.reserved)
                .with("cost_known", sees.then_some(lot.costed))
                .with("cost", (sees && lot.costed > 0).then_some(lot.cost_minor))
                .with("currency", lot.cost_currency.filter(|_| sees))
        }))
    }
}

struct LedgerExport(Arc<InventoryService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for LedgerExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let filters = context.filters();
        let (from, to) = days(filters)?;
        let filter = EntryFilter {
            org_id: filters.uuid("org_id")?,
            warehouse_id: filters.uuid("warehouse_id")?,
            kind: filters.text("kind")?.map(str::to_owned),
            from,
            to,
            ..EntryFilter::default()
        };
        let entries = self.0.list_entries(tenant, principal, &filter, page).await?;
        let codes = codes(tenant, entries.data.iter().map(|view| view.entry.warehouse_id)).await?;
        Ok(entries.map(|view| {
            let entry = view.entry;
            // Dòng mà người này không được xem giá thì `list_entries` đã bỏ thứ tiền.
            let valued = entry.cost_currency.is_some();
            ExportRow::new()
                .with("created_at", entry.created_at)
                .with("warehouse", codes.get(&entry.warehouse_id).cloned())
                .with("sku", view.goods.map(|goods| goods.sku))
                .with("lot", view.lot_code)
                .with("sequence", entry.sequence)
                .with("kind", entry.kind)
                .with("on_hand_change", entry.on_hand_delta)
                .with("reserved_change", entry.reserved_delta)
                .with("on_hand_after", entry.on_hand_after)
                .with("reason", entry.reason)
                .with("reference", entry.reference)
                .with("unit_cost", entry.unit_cost_minor)
                .with("currency", entry.unit_cost_currency.or(entry.cost_currency))
                .with("created_by", entry.created_by)
                .with("source_id", entry.source_id)
                .with("cost_known_change", valued.then_some(entry.costed_delta))
                .with("cost_change", valued.then_some(entry.cost_delta_minor))
        }))
    }
}

struct PurchaseExport(Arc<InventoryService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for PurchaseExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let filters = context.filters();
        let no_owner: Option<Col<Purchase, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Purchase::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let mut own = read.sub(Purchase::ID).filter(allowed);
        if let Some(id) = filters.uuid("warehouse_id")? {
            own = own.filter(Purchase::WAREHOUSE_ID.eq(id));
        }
        if let Some(id) = filters.uuid("org_id")? {
            own = own.filter(Purchase::ORG_ID.eq(id));
        }
        if let Some(id) = filters.uuid("supplier_id")? {
            own = own.filter(Purchase::SUPPLIER_ID.eq(Some(id)));
        }
        if let Some(status) = filters.text("status")? {
            own = own.filter(Purchase::STATUS.eq(status.to_owned()));
        }
        let (from, to) = days(filters)?;
        if let Some(from) = from {
            own = own.filter(Purchase::CREATED_AT.gte(from));
        }
        if let Some(to) = to {
            own = own.filter(Purchase::CREATED_AT.lt(to));
        }
        let find = read.find::<PurchaseLine>().filter(PurchaseLine::PURCHASE_ID.in_sub(own));
        let lines = find.page(PurchaseLine::ID, page).await?;
        let papers = lines.data.iter().map(|line| line.purchase_id);
        let find = read.find::<Purchase>().filter(Purchase::ID.is_in(papers));
        let rows = find.all().await?;
        let suppliers = suppliers_of(&read, &rows).await?;
        let papers: HashMap<Uuid, Purchase> = rows.into_iter().map(|row| (row.id, row)).collect();
        let variants = lines.data.iter().map(|line| line.variant_id);
        let goods = Goods::load(self.0.catalog.as_ref(), tenant, variants).await?;
        let codes = codes(tenant, lines.data.iter().map(|line| line.warehouse_id)).await?;
        let units = papers.values().map(|row| row.org_id);
        let costs = self.0.units_with_costs(tenant, principal, units).await?;
        Ok(lines.map(|line| {
            let paper = papers.get(&line.purchase_id);
            let supplier = paper.and_then(|paper| suppliers.get(&paper.supplier_id?));
            let sees = paper.is_some_and(|paper| costs.contains(&paper.org_id));
            let cost = line.unit_cost_minor.filter(|_| sees);
            let currency = paper.map(|paper| paper.currency.clone()).filter(|_| cost.is_some());
            ExportRow::new()
                .with("created_at", paper.map(|paper| paper.created_at))
                .with("purchase_id", line.purchase_id)
                .with("warehouse", codes.get(&line.warehouse_id).cloned())
                .with("supplier", supplier.map(|one| one.code.clone()))
                .with("supplier_name", supplier.map(|one| one.name.clone()))
                .with("reference", paper.and_then(|paper| paper.reference.clone()))
                .with("status", paper.map(|paper| paper.status.clone()))
                .with("expected_on", paper.and_then(|paper| paper.expected_on))
                .with("sku", goods.name(line.variant_id).map(|name| name.sku))
                .with("quantity", line.quantity)
                .with("received", line.received)
                .with("unit_cost", cost)
                .with("currency", currency)
        }))
    }
}

struct TransferExport(Arc<InventoryService>);

/// Các phiếu chuyển người này xem được: đọc được một trong hai kho.
fn seen_transfers(context: &ExportContext) -> Result<Cond<Transfer>, Error> {
    let no_owner: Option<Col<Transfer, Uuid>> = None;
    let principal = context.principal();
    let from = principal.scope(&INVENTORY_READ, Transfer::ORG_ID, no_owner)?;
    let to = principal.scope(&INVENTORY_READ, Transfer::TO_ORG_ID, no_owner)?;
    Ok(Cond::any().with(from).with(to))
}

async fn transfers_of(
    read: &TenantLatest<'_>,
    lines: &[TransferLine],
) -> Result<HashMap<Uuid, Transfer>, Error> {
    let papers: HashSet<Uuid> = lines.iter().map(|line| line.transfer_id).collect();
    let find = read.find::<Transfer>().filter(Transfer::ID.is_in(papers));
    Ok(find.all().await?.into_iter().map(|row| (row.id, row)).collect())
}

#[autoxide_kernel::async_trait]
impl ExportHandler for TransferExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let filters = context.filters();
        let read = tenant.db().read_latest();
        let mut own = read.sub(Transfer::ID).filter(seen_transfers(context)?);
        if let Some(id) = filters.uuid("warehouse_id")? {
            let either = Cond::any()
                .with(Transfer::FROM_WAREHOUSE_ID.eq(id))
                .with(Transfer::TO_WAREHOUSE_ID.eq(id));
            own = own.filter(either);
        }
        if let Some(status) = filters.text("status")? {
            own = own.filter(Transfer::STATUS.eq(status.to_owned()));
        }
        if let Some(discrepancy) = filters.boolean("discrepancy")? {
            own = own.filter(Transfer::DISCREPANCY.eq(discrepancy));
        }
        let (from, to) = days(filters)?;
        if let Some(from) = from {
            own = own.filter(Transfer::SENT_AT.gte(from));
        }
        if let Some(to) = to {
            own = own.filter(Transfer::SENT_AT.lt(to));
        }
        let find = read.find::<TransferLine>().filter(TransferLine::TRANSFER_ID.in_sub(own));
        let lines = find.page(TransferLine::ID, page).await?;
        let papers = transfers_of(&read, &lines.data).await?;
        let variants = lines.data.iter().map(|line| line.variant_id);
        let goods = Goods::load(self.0.catalog.as_ref(), tenant, variants).await?;
        let houses = papers.values().flat_map(|row| [row.from_warehouse_id, row.to_warehouse_id]);
        let codes = codes(tenant, houses.collect::<HashSet<_>>()).await?;
        let units = papers.values().map(|row| row.org_id);
        let costs = self.0.units_with_costs(tenant, principal, units).await?;
        Ok(lines.map(|line| {
            let paper = papers.get(&line.transfer_id);
            let sees = paper.is_some_and(|paper| costs.contains(&paper.org_id));
            let missing = line.missing();
            let house = |id: Option<Uuid>| id.and_then(|id| codes.get(&id).cloned());
            ExportRow::new()
                .with("sent_at", paper.map(|paper| paper.sent_at))
                .with("transfer_id", line.transfer_id)
                .with("from", house(paper.map(|paper| paper.from_warehouse_id)))
                .with("to", house(paper.map(|paper| paper.to_warehouse_id)))
                .with("reference", paper.and_then(|paper| paper.reference.clone()))
                .with("status", paper.map(|paper| paper.status.clone()))
                .with("sku", goods.name(line.variant_id).map(|name| name.sku))
                .with("lot", Some(line.lot_code).filter(|code| !code.is_empty()))
                .with("sent", line.quantity)
                .with("received", line.received)
                .with("extra", line.extra)
                .with("returned", line.returned)
                .with("lost", line.lost)
                .with("missing", missing)
                .with("cost", (sees && line.costed > 0).then_some(line.cost_minor))
                .with("currency", line.cost_currency.filter(|_| sees))
        }))
    }
}

struct SerialExport(Arc<InventoryService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for SerialExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let filters = context.filters();
        let no_owner: Option<Col<Serial, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Serial::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let mut find = read.find::<Serial>().filter(allowed);
        if let Some(id) = filters.uuid("warehouse_id")? {
            find = find.filter(Serial::WAREHOUSE_ID.eq(id));
        }
        if let Some(id) = filters.uuid("org_id")? {
            find = find.filter(Serial::ORG_ID.eq(id));
        }
        if let Some(id) = filters.uuid("variant_id")? {
            find = find.filter(Serial::VARIANT_ID.eq(id));
        }
        if let Some(state) = filters.text("state")? {
            find = find.filter(Serial::STATE.eq(state.to_owned()));
        }
        let rows = find.page(Serial::ID, page).await?;
        let goods = rows.data.iter().map(|row| row.variant_id);
        let goods = Goods::load(self.0.catalog.as_ref(), tenant, goods).await?;
        let codes = codes(tenant, rows.data.iter().map(|row| row.warehouse_id)).await?;
        let lots = read.find::<Lot>().filter(Lot::ID.is_in(rows.data.iter().map(|row| row.lot_id)));
        let lots = lots.select((Lot::ID, Lot::CODE)).all().await?;
        let lots: HashMap<Uuid, String> = lots.into_iter().collect();
        Ok(rows.map(|row| {
            ExportRow::new()
                .with("warehouse", codes.get(&row.warehouse_id).cloned())
                .with("sku", goods.name(row.variant_id).map(|name| name.sku))
                .with("lot", lots.get(&row.lot_id).filter(|code| !code.is_empty()).cloned())
                .with("serial", row.code)
                .with("state", row.state)
                .with("updated_at", row.updated_at)
        }))
    }
}
