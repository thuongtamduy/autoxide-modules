//! Nhập và xuất file CSV qua khung của core (`/api/v1/kernel/imports`, `/api/v1/kernel/exports`): core lo file, job nền, chạy thử, lỗi theo dòng, chạy
//! lại không ghi trùng. Ở đây chỉ kiểm và ghi một dòng, bằng cùng service với REST.
//!
//! - `inventory.opening_stock`: tồn đầu kỳ. Lô đã có sổ thì dòng bị từ chối, nên nhập lại cùng file không cộng hai lần.
//! - `inventory.stock_count`: kiểm kê. File xuất `inventory.stock` có sẵn các cột của nó: điền cột `counted` rồi nhập lại. Nhập
//!   hai lần không trừ hai lần: lô đã được sửa số sau dòng sổ `sequence` thì dòng bị từ chối.
//! - `inventory.ledger`: chỉ xuất. Khung xuất chưa có bộ lọc (`docs/CORE-REQUESTS.md`), nên file là mọi dòng người đó được xem.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::access::ScopedPermission;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Col, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::exports::{ExportColumn, ExportContext, ExportHandler, ExportRow, Exporter};
use autoxide_kernel::imports::{
    ColumnKind, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use catalog::api::VariantInfo;
use modules_money::Money;
use uuid::Uuid;

use crate::book::{Book, Missing, Slot, Who};
use crate::counts::{CountLineInput, check_counted};
use crate::entity::{Lot, Stock, Warehouse};
use crate::errors::{refuse, text};
use crate::goods::Goods;
use crate::movements::{LotInput, MovementLine, REFERENCE_MAX, check_lot, check_quantity};
use crate::permissions::{INVENTORY_ADJUST, INVENTORY_READ};
use crate::service::{InventoryService, UNIT, house_for, share_houses};
use crate::stock::EntryFilter;

const OPENING_COLUMNS: [ImportColumn; 9] = [
    ImportColumn::text("warehouse", "Code of the warehouse.").required().max_length(32),
    ImportColumn::text("sku", "SKU of the variant.").required().max_length(100),
    ImportColumn::text("lot", "Number of the lot, when the variant is tracked by lot.")
        .max_length(64),
    ImportColumn::new("manufactured_on", ColumnKind::Date, "Date of manufacture of the lot."),
    ImportColumn::new("expires_on", ColumnKind::Date, "Last day the lot may be sold."),
    ImportColumn::new("quantity", ColumnKind::Integer, "How many are there: 1 or more.").required(),
    ImportColumn::new(
        "unit_cost",
        ColumnKind::Integer,
        "What one unit cost, in the smallest unit of the currency. Recorded, nothing is worked out from it.",
    ),
    ImportColumn::text("currency", "ISO 4217 code of `unit_cost`, such as `VND`.").max_length(3),
    ImportColumn::text("reference", "Number of a document elsewhere.").max_length(100),
];

const COUNT_COLUMNS: [ImportColumn; 10] = [
    ImportColumn::text("warehouse", "Code of the warehouse.").required().max_length(32),
    ImportColumn::text("sku", "SKU of the variant.").required().max_length(100),
    ImportColumn::text("lot", "Number of the lot, when the variant is tracked by lot.")
        .max_length(64),
    ImportColumn::new(
        "manufactured_on",
        ColumnKind::Date,
        "Date of manufacture, for a lot that is not recorded yet.",
    ),
    ImportColumn::new(
        "expires_on",
        ColumnKind::Date,
        "Last day of sale, for a lot that is not recorded yet.",
    ),
    ImportColumn::new(
        "expected",
        ColumnKind::Integer,
        "What the ledger said when you counted, as in the exported file: goods sold since then are then not taken for lost. Empty: the stock when the row is written.",
    ),
    ImportColumn::new(
        "sequence",
        ColumnKind::Integer,
        "As in the exported file; required with `expected`. A row whose stock was corrected since then is refused, so importing a file twice corrects nothing twice.",
    ),
    ImportColumn::new(
        "counted",
        ColumnKind::Integer,
        "How many are really there. Empty: not counted, the row changes nothing.",
    ),
    ImportColumn::new(
        "take_held",
        ColumnKind::Boolean,
        "`true`: write the row also when goods held for orders turn out to be missing; those orders will lack them. For a row refused with `inventory.held_for_orders`. It counts for all counted rows of the same variant in the same warehouse that are written with it.",
    ),
    ImportColumn::text("reference", "Number of a document elsewhere.").max_length(100),
];

pub(crate) const OPENING_STOCK: Importer = Importer::new(
    "inventory.opening_stock",
    "Stock you start with, one row for each variant (and lot) in a warehouse. Refused where there already is a stock ledger.",
    INVENTORY_ADJUST.permission(),
    &OPENING_COLUMNS,
);

pub(crate) const STOCK_COUNT: Importer = Importer::new(
    "inventory.stock_count",
    "A stock count, one row for each variant (and lot) in a warehouse: the difference goes into the ledger. Start from the export `inventory.stock` and fill in `counted`.",
    INVENTORY_ADJUST.permission(),
    &COUNT_COLUMNS,
);

const STOCK_EXPORT_COLUMNS: [ExportColumn; 10] = [
    ExportColumn::text("warehouse", "Code of the warehouse."),
    ExportColumn::text("sku", "SKU of the variant; empty when it is no longer in the catalog."),
    ExportColumn::text("name", "Name of the product and the options of the variant."),
    ExportColumn::text("lot", "Number of the lot; empty: not tracked by lot."),
    ExportColumn::new("manufactured_on", ColumnKind::Date, "Date of manufacture."),
    ExportColumn::new("expires_on", ColumnKind::Date, "Last day it may be sold."),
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
];

const LEDGER_COLUMNS: [ExportColumn; 14] = [
    ExportColumn::new("created_at", ColumnKind::Timestamp, "When."),
    ExportColumn::text("warehouse", "Code of the warehouse."),
    ExportColumn::text("sku", "SKU of the variant; empty when it is no longer in the catalog."),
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
    ExportColumn::text("currency", "Currency of `unit_cost`."),
    ExportColumn::new("created_by", ColumnKind::Uuid, "The account that did it."),
];

pub(crate) const STOCK: Exporter = Exporter::new(
    "inventory.stock",
    "The stock you may see, one row for each lot of each variant in each warehouse.",
    INVENTORY_READ.permission(),
    &STOCK_EXPORT_COLUMNS,
);

pub(crate) const LEDGER: Exporter = Exporter::new(
    "inventory.ledger",
    "The stock ledger you may see, oldest line first.",
    INVENTORY_READ.permission(),
    &LEDGER_COLUMNS,
);

pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.importers([OPENING_STOCK, STOCK_COUNT]).exporters([STOCK, LEDGER])
}

pub(crate) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<InventoryService>,
) -> Result<(), Error> {
    context.import_handler(&OPENING_STOCK, Arc::new(OpeningImport(service.clone())))?;
    context.import_handler(&STOCK_COUNT, Arc::new(CountImport(service.clone())))?;
    context.export_handler(&STOCK, Arc::new(StockExport(service.clone())))?;
    context.export_handler(&LEDGER, Arc::new(LedgerExport(service.clone())))
}

/// Kho và biến thể mà một dòng nêu tên.
#[derive(Clone)]
pub(crate) struct Place {
    warehouse_id: Uuid,
    info: VariantInfo,
}

impl Place {
    fn slot(&self) -> Slot {
        Slot { variant_id: self.info.id, warehouse_id: self.warehouse_id }
    }
}

impl InventoryService {
    async fn place(&self, context: &ImportContext, row: &ImportRow) -> Result<Place, Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let code = row.text("warehouse").unwrap_or_default().trim().to_uppercase();
        let unknown = || {
            Error::validation(vec![FieldError::new(
                "warehouse",
                "not_found",
                "must be the code of a warehouse you may use",
            )])
        };
        let read = tenant.db().read_latest();
        let find = read.find::<Warehouse>().filter(Warehouse::CODE.eq(code));
        let house = find.one().await?.ok_or_else(unknown)?;
        UNIT.require_at(principal, &read, &INVENTORY_ADJUST, house.org_id, unknown).await?;
        let sku = row.text("sku").unwrap_or_default().trim().to_owned();
        let found = self.catalog.variants_by_code(tenant, &sku, None).await?;
        // Mã vạch của hàng này có thể trùng SKU của hàng kia: cột này là SKU.
        let folded = sku.to_lowercase();
        let info = found.into_iter().find(|info| info.sku.to_lowercase() == folded);
        let missing = || {
            Error::validation(vec![FieldError::new(
                "sku",
                "not_found",
                "must be the SKU of a variant this warehouse can have",
            )])
        };
        let info = info.ok_or_else(missing)?;
        let goods = Goods::one(info.clone());
        goods.stocked(info.id)?;
        let seen = goods.ensure_seen_at(self.catalog.as_ref(), tenant, principal, house.org_id);
        seen.await.map_err(|error| {
            if error.code() == "inventory.variant_not_found" { missing() } else { error }
        })?;
        Ok(Place { warehouse_id: house.id, info })
    }
}

/// Các ô về lô và tham chiếu, chung cho hai file.
fn lot_cells(
    row: &ImportRow,
    problems: &mut Vec<FieldError>,
) -> (Option<LotInput>, Option<String>) {
    let days = (row.date("manufactured_on"), row.date("expires_on"));
    let code = row.text("lot").map(str::trim).filter(|code| !code.is_empty());
    if code.is_none() && (days.0.is_some() || days.1.is_some()) {
        problems.push(FieldError::new(
            "lot",
            "required",
            "must name the lot these dates belong to",
        ));
    }
    let lot = code.map(|code| LotInput {
        code: code.to_owned(),
        manufactured_on: days.0,
        expires_on: days.1,
    });
    let mut found = Vec::new();
    let lot = check_lot("lot", lot, &mut found);
    // `check_lot` nêu trường của thân JSON (`lot.code`); file thì mỗi thứ một cột.
    problems.extend(found.into_iter().map(|mut problem| {
        let column = if problem.field == "lot.expires_on" { "expires_on" } else { "lot" };
        problem.field = column.to_owned();
        problem
    }));
    let reference = row.text("reference").map(str::to_owned);
    (lot, text("reference", reference, REFERENCE_MAX, problems))
}

/// Các kho của `slots`, đã khoá theo thứ tự ID và đã kiểm quyền.
async fn lock_houses(
    context: &ImportContext,
    transaction: &TenantTx,
    slots: &BTreeSet<Slot>,
) -> Result<Vec<Warehouse>, Error> {
    let mut houses = Vec::new();
    let ids: BTreeSet<Uuid> = slots.iter().map(|slot| slot.warehouse_id).collect();
    share_houses(transaction, ids.iter().copied()).await?;
    for id in ids {
        houses.push(house_for(transaction, context.principal(), &INVENTORY_ADJUST, id).await?);
    }
    Ok(houses)
}

/// Khoá mọi dòng tồn của một lượt ghi cùng lúc, theo thứ tự của các lệnh khác: khoá dần theo thứ tự dòng trong file thì có thể chờ vòng tròn với một
/// đơn đang giữ hàng.
async fn open<'a>(
    service: &'a InventoryService,
    tenant: &'a TenantContext,
    transaction: &'a TenantTx,
    who: &'a Who,
    houses: &[Warehouse],
    slots: &BTreeSet<Slot>,
) -> Result<Book<'a>, Error> {
    let variants = slots.iter().map(|slot| slot.variant_id).collect();
    let missing = Missing::CreateOnly(slots);
    Book::open(transaction, tenant, &service.outbox, who, houses, &variants, missing).await
}

struct OpeningImport(Arc<InventoryService>);

#[derive(Clone)]
pub(crate) struct OpeningRow {
    place: Place,
    line: MovementLine,
    reference: Option<String>,
}

impl OpeningImport {
    async fn apply(
        &self,
        tenant: &TenantContext,
        context: &ImportContext,
        transaction: &TenantTx,
        row: &OpeningRow,
    ) -> Result<(), Error> {
        let permission: &ScopedPermission = &INVENTORY_ADJUST;
        let principal = context.principal();
        let house = house_for(transaction, principal, permission, row.place.warehouse_id).await?;
        let (info, line, reference) = (&row.place.info, row.line.clone(), row.reference.clone());
        self.0.post_opening(transaction, tenant, principal, &house, info, line, reference).await
    }
}

#[autoxide_kernel::async_trait]
impl ImportHandler for OpeningImport {
    type Row = OpeningRow;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<OpeningRow, Error> {
        let mut problems = Vec::new();
        let (lot, reference) = lot_cells(row, &mut problems);
        let quantity = row.integer("quantity").unwrap_or_default();
        check_quantity("quantity".to_owned(), quantity, &mut problems);
        let unit_cost = match (row.integer("unit_cost"), row.text("currency")) {
            (None, _) => None,
            (Some(minor), currency) => {
                if minor < 0 {
                    problems.push(FieldError::new("unit_cost", "range", "must not be negative"));
                }
                let currency = Currency::parse(currency.unwrap_or_default()).ok();
                if currency.is_none() {
                    problems.push(FieldError::new(
                        "currency",
                        "invalid",
                        "must be an ISO 4217 currency code such as `VND`",
                    ));
                }
                currency.map(|currency| Money::new(minor, currency))
            }
        };
        refuse(problems)?;
        let place = self.0.place(context, row).await?;
        let line = MovementLine { variant_id: place.info.id, quantity, lot, unit_cost };
        let row = OpeningRow { place, line, reference };
        if context.dry_run() {
            // Ghi thật rồi bỏ: bắt đúng mọi điều kiện của lần ghi, trên dữ liệu đang có.
            let transaction = context.tenant().db().begin_write().await?;
            let tried = self.apply(context.tenant(), context, &transaction, &row).await;
            transaction.rollback().await?;
            tried?;
        }
        Ok(row)
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<OpeningRow>,
    ) -> Result<(), Error> {
        let slots: BTreeSet<Slot> = rows.iter().map(|row| row.place.slot()).collect();
        let who = Who::of(context.principal());
        let houses = lock_houses(context, transaction, &slots).await?;
        // Chỉ cần khoá: nó còn tới hết transaction dù `Book` này bỏ đi, và mỗi dòng mở lại `Book` của riêng nó.
        open(&self.0, context.tenant(), transaction, &who, &houses, &slots).await.map(drop)?;
        for row in &rows {
            self.apply(context.tenant(), context, transaction, row).await?;
        }
        Ok(())
    }
}

struct CountImport(Arc<InventoryService>);

#[derive(Clone)]
pub(crate) struct CountRow {
    place: Place,
    /// `None`: ô `counted` trống, dòng này chưa đếm.
    line: Option<CountLineInput>,
    /// Số sổ lúc đếm, và số thứ tự sổ lúc đó.
    seen: Option<(i64, i64)>,
    take_held: bool,
    reference: Option<String>,
}

impl CountImport {
    /// Ghi `rows` như MỘT phiếu: hàng của đơn xét sau dòng cuối, nên hàng nằm nhầm lô sửa được dù hai lô ở hai dòng.
    async fn apply(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: &[CountRow],
    ) -> Result<(), Error> {
        let tenant = context.tenant();
        let who = Who::of(context.principal());
        let places = rows.iter().filter(|row| row.line.is_some()).map(|row| &row.place);
        let slots: BTreeSet<Slot> = places.map(Place::slot).collect();
        let houses = lock_houses(context, transaction, &slots).await?;
        let mut book = open(&self.0, tenant, transaction, &who, &houses, &slots).await?;
        for row in rows {
            let Some(line) = row.line.clone() else { continue };
            let house = houses.iter().find(|house| house.id == row.place.warehouse_id);
            let house = house.ok_or_else(|| Error::internal("a warehouse was not locked"))?;
            let (info, reference) = (&row.place.info, row.reference.clone());
            self.0
                .count_one(
                    transaction,
                    tenant,
                    &who,
                    &mut book,
                    house,
                    info,
                    line,
                    row.seen,
                    reference,
                )
                .await?;
        }
        let taken = rows
            .iter()
            .filter(|row| row.take_held && row.line.is_some())
            .map(|row| row.place.slot())
            .collect();
        book.spares_orders_but(&taken)?;
        book.close().await
    }
}

#[autoxide_kernel::async_trait]
impl ImportHandler for CountImport {
    type Row = CountRow;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<CountRow, Error> {
        let mut problems = Vec::new();
        let (lot, reference) = lot_cells(row, &mut problems);
        let (expected, counted) = (row.integer("expected"), row.integer("counted"));
        let sequence = row.integer("sequence");
        if sequence.is_some_and(|sequence| sequence < 0) {
            problems.push(FieldError::new("sequence", "range", "must be as in the exported file"));
        }
        if expected.is_some() && sequence.is_none() && counted.is_some() {
            problems.push(FieldError::new(
                "sequence",
                "required",
                "must be given with `expected`, as in the exported file",
            ));
        }
        for (column, number) in [("expected", expected), ("counted", counted)] {
            if let Some(number) = number {
                check_counted(column, number, &mut problems);
            }
        }
        refuse(problems)?;
        let place = self.0.place(context, row).await?;
        let variant_id = place.info.id;
        let line = counted.map(|counted| CountLineInput { variant_id, lot, counted });
        let row = CountRow {
            place,
            line,
            seen: expected.zip(sequence),
            take_held: row.boolean("take_held").unwrap_or(false),
            reference,
        };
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
        rows: Vec<CountRow>,
    ) -> Result<(), Error> {
        self.apply(context, transaction, &rows).await
    }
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
        let no_owner: Option<Col<Lot, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Lot::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let find = read.find::<Lot>().filter(allowed).filter(Lot::PROMISE.eq(false));
        let mut lots = find.page(Lot::ID, page).await?;
        let find = read.find::<Stock>();
        let find = find.filter(Stock::ID.is_in(lots.data.iter().map(|lot| lot.stock_id)));
        let sequences = find.select((Stock::ID, Stock::SEQUENCE)).all().await?;
        let sequences: HashMap<Uuid, i64> = sequences.into_iter().collect();
        // Đọc lại số SAU số thứ tự: lần sửa số chen vào giữa thì có số thứ tự lớn hơn, và lúc nhập lại dòng đó bị từ chối thay vì trừ hai lần.
        let find = read.find::<Lot>().filter(Lot::ID.is_in(lots.data.iter().map(|lot| lot.id)));
        let mut latest: HashMap<Uuid, Lot> =
            find.all().await?.into_iter().map(|lot| (lot.id, lot)).collect();
        lots.data = lots.data.into_iter().filter_map(|lot| latest.remove(&lot.id)).collect();
        let goods = lots.data.iter().map(|lot| lot.variant_id);
        let goods = Goods::load(self.0.catalog.as_ref(), tenant, goods).await?;
        let codes = codes(tenant, lots.data.iter().map(|lot| lot.warehouse_id)).await?;
        Ok(lots.map(|lot| {
            let name = goods.name(lot.variant_id);
            let full = name.as_ref().map(|name| format!("{} {}", name.name, name.label));
            ExportRow::new()
                .with("warehouse", codes.get(&lot.warehouse_id).cloned())
                .with("sku", name.map(|name| name.sku))
                .with("name", full.map(|full| full.trim().to_owned()))
                .with("lot", Some(lot.code).filter(|code| !code.is_empty()))
                .with("manufactured_on", lot.manufactured_on)
                .with("expires_on", lot.expires_on)
                .with("expected", lot.on_hand)
                .with("sequence", sequences.get(&lot.stock_id).copied())
                .with("reserved", lot.reserved)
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
        let filter = EntryFilter::default();
        let entries = self.0.list_entries(tenant, principal, &filter, page).await?;
        let codes = codes(tenant, entries.data.iter().map(|view| view.entry.warehouse_id)).await?;
        Ok(entries.map(|view| {
            let entry = view.entry;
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
                .with("currency", entry.unit_cost_currency)
                .with("created_by", entry.created_by)
        }))
    }
}
