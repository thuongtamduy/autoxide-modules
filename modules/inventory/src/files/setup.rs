//! File nhập khi mới dùng: giá vốn của hàng đang có, nhà cung cấp, số sê-ri của hàng đang có.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::imports::{
    ColumnKind, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_kernel::module::StartContext;
use modules_money::Money;
use uuid::Uuid;

use super::{Coming, Place, by_a_person, lock_houses, lot_cells, open};
use crate::book::{Slot, Who};
use crate::costs::{CostInput, CostLine, NewCost};
use crate::errors::refuse;
use crate::movements::LotInput;
use crate::permissions::{INVENTORY_COSTS_MANAGE, INVENTORY_PURCHASE, INVENTORY_WRITE};
use crate::serials::{check_codes, lock_codes};
use crate::service::InventoryService;
use crate::suppliers::{self, SupplierInput};

const WAREHOUSE: ImportColumn =
    ImportColumn::text("warehouse", "Code of the warehouse.").required().max_length(32);
const SKU: ImportColumn =
    ImportColumn::text("sku", "SKU of the variant.").required().max_length(100);
const LOT: ImportColumn =
    ImportColumn::text("lot", "Number of the lot, when the variant is tracked by lot.")
        .max_length(64);

const COST_COLUMNS: [ImportColumn; 6] = [
    WAREHOUSE,
    SKU,
    LOT,
    ImportColumn::new(
        "unit_cost",
        ColumnKind::Integer,
        "What one costs, without the tax you get back, in the smallest unit of the currency.",
    )
    .required(),
    ImportColumn::text("currency", "ISO 4217 code: the currency of the shop, such as `VND`.")
        .required()
        .max_length(3),
    ImportColumn::text("reference", "Number of a document elsewhere.").max_length(100),
];

const SUPPLIER_COLUMNS: [ImportColumn; 6] = [
    ImportColumn::text("code", "Short code: letters without accents, digits, `-` or `_`.")
        .required()
        .max_length(32),
    ImportColumn::text("name", "Name of the company.").required().max_length(200),
    ImportColumn::text("tax_code", "Tax code of the company.").max_length(20),
    ImportColumn::new("lead_days", ColumnKind::Integer, "How many days its goods usually take."),
    ImportColumn::text("note", "Do not write names, phone numbers or addresses of people here.")
        .max_length(500),
    ImportColumn::new("active", ColumnKind::Boolean, "`false`: nothing new is ordered from it."),
];

const SERIAL_COLUMNS: [ImportColumn; 4] = [
    WAREHOUSE,
    SKU,
    LOT,
    ImportColumn::text("serial", "One serial number.").required().max_length(64),
];

pub(super) const COSTS: Importer = Importer::new(
    "inventory.costs",
    "What the goods now in stock cost, one row for each variant (and lot) in a warehouse. Goods that left already do not change.",
    INVENTORY_COSTS_MANAGE.permission(),
    &COST_COLUMNS,
);

pub(super) const SUPPLIERS: Importer = Importer::new(
    "inventory.suppliers",
    "New suppliers, one per row, for your own unit. A code that is there already is refused.",
    INVENTORY_PURCHASE.permission(),
    &SUPPLIER_COLUMNS,
);

pub(super) const SERIALS: Importer = Importer::new(
    "inventory.serials",
    "Serial numbers of goods that are in stock already, one per row. The stock does not change.",
    INVENTORY_WRITE.permission(),
    &SERIAL_COLUMNS,
);

pub(super) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<InventoryService>,
) -> Result<(), Error> {
    context.import_handler(&COSTS, Arc::new(CostImport(service.clone())))?;
    context.import_handler(&SUPPLIERS, Arc::new(SupplierImport(service.clone())))?;
    context.import_handler(&SERIALS, Arc::new(SerialImport(service.clone())))
}

struct CostImport(Arc<InventoryService>);

#[derive(Clone)]
pub(crate) struct CostRow {
    place: Place,
    lot: Option<LotInput>,
    cost: Money,
    reference: Option<String>,
    /// Tiền tệ của cửa hàng.
    currency: Currency,
}

impl CostImport {
    async fn apply(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: &[CostRow],
    ) -> Result<(), Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let slots: BTreeSet<Slot> = rows.iter().map(|row| row.place.slot()).collect();
        let who = Who::of(principal);
        let houses = lock_houses(context, transaction, &slots, &INVENTORY_COSTS_MANAGE).await?;
        open(&self.0, tenant, transaction, &who, &houses, &slots).await.map(drop)?;
        for row in rows {
            let house = houses.iter().find(|house| house.id == row.place.warehouse_id);
            let house = house.ok_or_else(|| Error::internal("a warehouse was not locked"))?;
            let input = CostInput {
                warehouse_id: house.id,
                reference: row.reference.clone(),
                note: None,
                lines: vec![CostLine {
                    variant_id: row.place.variant_id,
                    lot: row.lot.clone(),
                    cost: NewCost::Each(row.cost),
                }],
            };
            let id = Uuid::now_v7();
            self.0.value(transaction, tenant, principal, house, &input, row.currency, id).await?;
        }
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl ImportHandler for CostImport {
    type Row = CostRow;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<CostRow, Error> {
        by_a_person(context.principal())?;
        let mut problems = Vec::new();
        let (lot, reference) = lot_cells(row, &mut problems);
        let minor = row.integer("unit_cost").unwrap_or_default();
        if minor < 0 {
            problems.push(FieldError::new("unit_cost", "range", "must not be negative"));
        }
        let own = self.0.catalog.currency(context.tenant()).await?;
        let currency = Currency::parse(row.text("currency").unwrap_or_default()).ok();
        if currency.is_none() {
            problems.push(FieldError::new(
                "currency",
                "invalid",
                "must be an ISO 4217 currency code such as `VND`",
            ));
        }
        refuse(problems)?;
        let place = self.0.place(context, row, &INVENTORY_COSTS_MANAGE, Coming::Nothing).await?;
        let cost = Money::new(minor, currency.unwrap_or(own));
        let row = CostRow { place, lot, cost, reference, currency: own };
        if context.dry_run() {
            let transaction = context.tenant().db().begin_write().await?;
            let tried = self.apply(context, &transaction, std::slice::from_ref(&row)).await;
            transaction.rollback().await?;
            tried?;
        }
        Ok(row)
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<CostRow>,
    ) -> Result<(), Error> {
        self.apply(context, transaction, &rows).await
    }
}

struct SupplierImport(Arc<InventoryService>);

#[derive(Clone)]
pub(crate) struct SupplierRow {
    org_id: Uuid,
    input: SupplierInput,
}

#[autoxide_kernel::async_trait]
impl ImportHandler for SupplierImport {
    type Row = SupplierRow;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<SupplierRow, Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let days = row.integer("lead_days").map(|days| i32::try_from(days).unwrap_or(i32::MAX));
        let input = suppliers::check(SupplierInput {
            code: row.text("code").unwrap_or_default().to_owned(),
            name: row.text("name").unwrap_or_default().to_owned(),
            tax_code: row.text("tax_code").map(str::to_owned),
            lead_days: days,
            note: row.text("note").map(str::to_owned),
            active: row.boolean("active").unwrap_or(true),
        })?;
        let read = tenant.db().read_latest();
        let org_id = principal.default_unit(&read, &INVENTORY_PURCHASE).await?.as_uuid();
        let row = SupplierRow { org_id, input };
        if context.dry_run() {
            let transaction = tenant.db().begin_write().await?;
            let tried =
                self.0.add_supplier(&transaction, tenant, principal, org_id, &row.input).await;
            transaction.rollback().await?;
            tried?;
        }
        Ok(row)
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<SupplierRow>,
    ) -> Result<(), Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        for row in &rows {
            let SupplierRow { org_id, input } = row;
            self.0.add_supplier(transaction, tenant, principal, *org_id, input).await?;
        }
        Ok(())
    }
}

struct SerialImport(Arc<InventoryService>);

#[derive(Clone)]
pub(crate) struct SerialRow {
    place: Place,
    lot: Option<LotInput>,
    code: String,
}

impl SerialImport {
    async fn apply(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: &[SerialRow],
    ) -> Result<(), Error> {
        let tenant = context.tenant();
        let who = Who::of(context.principal());
        let slots: BTreeSet<Slot> = rows.iter().map(|row| row.place.slot()).collect();
        let houses = lock_houses(context, transaction, &slots, &INVENTORY_WRITE).await?;
        open(&self.0, tenant, transaction, &who, &houses, &slots).await.map(drop)?;
        lock_codes(transaction, slots.iter().map(|slot| slot.variant_id)).await?;
        let mut lots: BTreeMap<(Slot, String), Vec<&SerialRow>> = BTreeMap::new();
        for row in rows {
            let code = row.lot.as_ref().map(|lot| lot.code.clone()).unwrap_or_default();
            lots.entry((row.place.slot(), code)).or_default().push(row);
        }
        for ((slot, _), rows) in lots {
            let house = houses.iter().find(|house| house.id == slot.warehouse_id);
            let house = house.ok_or_else(|| Error::internal("a warehouse was not locked"))?;
            let codes: Vec<String> = rows.iter().map(|row| row.code.clone()).collect();
            let lot = rows.first().and_then(|row| row.lot.as_ref());
            self.0.register(transaction, tenant, &who, house, slot, lot, &codes).await?;
        }
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl ImportHandler for SerialImport {
    type Row = SerialRow;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<SerialRow, Error> {
        let mut problems = Vec::new();
        let (lot, _) = lot_cells(row, &mut problems);
        let raw = [row.text("serial").unwrap_or_default().to_owned()];
        let codes = check_codes("serial", &raw, 1, &mut problems);
        for problem in &mut problems {
            if problem.field.starts_with("serial") {
                problem.field = "serial".to_owned();
            }
        }
        refuse(problems)?;
        let code = codes.into_iter().next().unwrap_or_default();
        let place = self.0.place(context, row, &INVENTORY_WRITE, Coming::Nothing).await?;
        let row = SerialRow { place, lot, code };
        if context.dry_run() {
            let transaction = context.tenant().db().begin_write().await?;
            let tried = self.apply(context, &transaction, std::slice::from_ref(&row)).await;
            transaction.rollback().await?;
            tried?;
        }
        Ok(row)
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<SerialRow>,
    ) -> Result<(), Error> {
        self.apply(context, transaction, &rows).await
    }
}
