//! Nhập và xuất file CSV qua khung của core (`/api/v1/kernel/imports`, `/api/v1/kernel/exports`): core lo file, job nền, chạy thử, lỗi theo dòng. Ở đây chỉ kiểm và ghi một dòng, bằng cùng
//! service với REST.
//!
//! - `promotions.codes`: nhập và xuất mã. Mã đã có thì dòng bị từ chối, nên nhập lại cùng file không ghi hai lần.
//! - `promotions.uses`: lượt dùng, để đối chiếu với đơn.
//! - `promotions.programs`: chương trình, căn cứ đã khai, thương nhân và số liệu: đủ để điền mẫu thông báo, báo cáo của cơ quan nhà nước khi cần. Module không nộp hồ sơ thay ai.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::{
    ColumnKind, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use crate::codes::{CodeFilter, CodeTerms, check_code, check_terms, code_row, takes_codes};
use crate::entity::{Code, Program, status, use_status};
use crate::permissions::{CODES_MANAGE, CODES_READ, PROMOTIONS_READ};
use crate::programs::phase;
use crate::programs::service::ProgramFilter;
use crate::reading::UseFilter;
use crate::service::{Maker, PromotionService, lock_program, zone};
use crate::settings::{Seller, sellers};
use crate::text::{self, percent_text};

const IMPORT_COLUMNS: [ImportColumn; 6] = [
    ImportColumn::new("program_id", ColumnKind::Uuid, "Id of the promotion the code opens.")
        .required(),
    ImportColumn::text(
        "code",
        "The code: 3 to 40 letters A to Z and digits; spaces, dashes and case do not matter.",
    )
    .required()
    .max_length(100),
    ImportColumn::new(
        "max_uses",
        ColumnKind::Integer,
        "How many orders may use it; `1` for a code that works once. Empty: no limit of its own.",
    ),
    ImportColumn::new(
        "max_uses_per_buyer",
        ColumnKind::Integer,
        "How many orders of one buyer may use it. Empty: no limit of its own.",
    ),
    ImportColumn::new(
        "expires_at",
        ColumnKind::Timestamp,
        "From this moment it no longer works. Empty: as the promotion.",
    ),
    ImportColumn::text("note", "For staff only.").max_length(200),
];

pub(crate) const CODES_IMPORT: Importer = Importer::new(
    "promotions.codes",
    "Discount codes made elsewhere, one per row. A code that already exists is refused.",
    CODES_MANAGE.permission(),
    &IMPORT_COLUMNS,
);

const CODE_COLUMNS: [ExportColumn; 9] = [
    ExportColumn::new("program_id", ColumnKind::Uuid, "Id of the promotion the code opens."),
    ExportColumn::text("code", "The code."),
    ExportColumn::new("max_uses", ColumnKind::Integer, "How many orders may use it."),
    ExportColumn::new(
        "max_uses_per_buyer",
        ColumnKind::Integer,
        "How many orders of one buyer may use it.",
    ),
    ExportColumn::new("expires_at", ColumnKind::Timestamp, "From then on it no longer works."),
    ExportColumn::text("note", "For staff only."),
    ExportColumn::new("used", ColumnKind::Integer, "How many orders use it."),
    ExportColumn::new("active", ColumnKind::Boolean, "`false`: turned off."),
    ExportColumn::new("batch_id", ColumnKind::Uuid, "The batch it was made in."),
];

const CODE_FILTERS: [ExportFilter; 4] = [
    ExportFilter::uuid("program_id", "Only codes of this promotion."),
    ExportFilter::uuid("batch_id", "Only codes made in this batch."),
    ExportFilter::boolean("active", "Only codes that are on, or only those turned off."),
    ExportFilter::boolean("used", "Only codes some order uses, or only those no order uses."),
];

pub(crate) const CODES: Exporter = Exporter::new(
    "promotions.codes",
    "The discount codes you may see, oldest first. The file is as good as money: keep it safe.",
    CODES_READ.permission(),
    &CODE_COLUMNS,
)
.filters(&CODE_FILTERS);

const USE_COLUMNS: [ExportColumn; 11] = [
    ExportColumn::new("used_at", ColumnKind::Timestamp, "When the order took it."),
    ExportColumn::new("program_id", ColumnKind::Uuid, "Id of the promotion."),
    ExportColumn::text("program", "Name of the promotion."),
    ExportColumn::new("order_id", ColumnKind::Uuid, "Id of the order."),
    ExportColumn::new("org_id", ColumnKind::Uuid, "The unit that sold."),
    ExportColumn::new("code_id", ColumnKind::Uuid, "Id of the code, when one was typed."),
    ExportColumn::new(
        "base_minor",
        ColumnKind::Integer,
        "What it was worked out on, in the smallest unit of `currency`.",
    ),
    ExportColumn::new("discount_minor", ColumnKind::Integer, "What it took off, tax included."),
    ExportColumn::text("currency", "ISO 4217 code."),
    ExportColumn::new("on_shipping", ColumnKind::Boolean, "`true`: off the delivery fee."),
    ExportColumn::text(
        "status",
        "`held` (not delivered yet), `used`, or `released` (the order was cancelled and does not count).",
    ),
];

const USE_FILTERS: [ExportFilter; 5] = [
    ExportFilter::uuid("program_id", "Only uses of this promotion."),
    ExportFilter::uuid("org_id", "Only sales of exactly this unit."),
    ExportFilter::choice("status", use_status::ALL, "Only uses in this status."),
    ExportFilter::date("from", "Only uses of this day (Vietnam time) or later."),
    ExportFilter::date("to", "Only uses of this day (Vietnam time) or earlier.").not_before("from"),
];

pub(crate) const USES: Exporter = Exporter::new(
    "promotions.uses",
    "Which orders used which promotion, and what it took off; oldest first. Nothing about the buyers.",
    PROMOTIONS_READ.permission(),
    &USE_COLUMNS,
)
.filters(&USE_FILTERS);

const PROGRAM_COLUMNS: [ExportColumn; 28] = [
    ExportColumn::new("id", ColumnKind::Uuid, "Id of the promotion."),
    ExportColumn::text("name", "Its name for staff."),
    ExportColumn::text("title", "What buyers read."),
    ExportColumn::text("terms", "Its published terms."),
    ExportColumn::text("kind", "What it gives, such as `percent` or `buy_get`."),
    ExportColumn::text("percent", "Percent off."),
    ExportColumn::new("amount_minor", ColumnKind::Integer, "Amount off."),
    ExportColumn::new("buy_quantity", ColumnKind::Integer, "How many to buy."),
    ExportColumn::new("get_quantity", ColumnKind::Integer, "How many of them are reduced."),
    ExportColumn::text("currency", "ISO 4217 code of the amounts."),
    ExportColumn::new("starts_at", ColumnKind::Timestamp, "Start."),
    ExportColumn::new("ends_at", ColumnKind::Timestamp, "End."),
    ExportColumn::text("phase", "`draft`, `scheduled`, `running`, `paused` or `finished`."),
    ExportColumn::new("closed_at", ColumnKind::Timestamp, "When it was ended by hand."),
    ExportColumn::text("stop_reason", "Why it was stopped before its end."),
    ExportColumn::new("max_uses", ColumnKind::Integer, "Most orders that may have it."),
    ExportColumn::new("budget_minor", ColumnKind::Integer, "Most it may take off in all."),
    ExportColumn::text("exemption", "Why it may exceed the usual legal limit; `none`: it may not."),
    ExportColumn::text("exemption_reference", "The document for that."),
    ExportColumn::new("notified_on", ColumnKind::Date, "When the authorities were notified."),
    ExportColumn::text("notice_reference", "Number of that notice."),
    ExportColumn::text("seller_name", "Who runs the promotion."),
    ExportColumn::text("seller_address", "Address of the seller."),
    ExportColumn::text("seller_phone", "Phone number of the seller."),
    ExportColumn::text("area", "Where the promotion holds."),
    ExportColumn::new("uses", ColumnKind::Integer, "Orders that have it and were not cancelled."),
    ExportColumn::new("discount_minor", ColumnKind::Integer, "What it took off them."),
    ExportColumn::new("orders_total_minor", ColumnKind::Integer, "What those orders cost in all."),
];

const PROGRAM_FILTERS: [ExportFilter; 4] = [
    ExportFilter::uuid("org_id", "Only promotions of exactly this unit."),
    ExportFilter::choice("status", status::ALL, "Only promotions in this status."),
    ExportFilter::date("from", "Only promotions that end after this day (Vietnam time) begins."),
    ExportFilter::date("to", "Only promotions that start on this day (Vietnam time) or earlier.")
        .not_before("from"),
];

pub(crate) const PROGRAMS: Exporter = Exporter::new(
    "promotions.programs",
    "The promotions you may see with what was declared about them, who runs them and what they gave: the data a notice or a report to the authorities asks for.",
    PROMOTIONS_READ.permission(),
    &PROGRAM_COLUMNS,
)
.filters(&PROGRAM_FILTERS);

pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.importers([CODES_IMPORT]).exporters([CODES, USES, PROGRAMS])
}

pub(crate) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<PromotionService>,
) -> Result<(), Error> {
    context.import_handler(&CODES_IMPORT, Arc::new(CodesImport(service.clone())))?;
    context.export_handler(&CODES, Arc::new(CodesExport(service.clone())))?;
    context.export_handler(&USES, Arc::new(UsesExport(service.clone())))?;
    context.export_handler(&PROGRAMS, Arc::new(ProgramsExport(service.clone())))
}

/// 0 giờ ngày `day` ở Việt Nam.
fn midnight(day: Date) -> Result<Timestamp, Error> {
    let zone = zone().ok_or_else(|| Error::internal("the time zone of Vietnam is not known"))?;
    day.start_of_day_in(&zone).ok_or_else(|| Error::internal("a day is out of range"))
}

/// Khoảng thời gian của hai ngày, tính cả ngày cuối.
fn span(
    from: Option<Date>,
    to: Option<Date>,
) -> Result<(Option<Timestamp>, Option<Timestamp>), Error> {
    let next = to.map(|day| day.succ().unwrap_or(day));
    Ok((from.map(midnight).transpose()?, next.map(midnight).transpose()?))
}

struct CodesImport(Arc<PromotionService>);

/// Thêm mã là cho đi tiền: AI agent gọi `create_code` thì phải chờ người duyệt, nên cũng không được đi đường tool nhập file của core.
fn no_agents(principal: &Principal) -> Result<(), Error> {
    if principal.actor_kind() != ActorKind::Agent {
        return Ok(());
    }
    Err(Error::forbidden(
        "promotions.import_needs_person",
        "An AI agent may not import discount codes: add them one by one, or as a batch, where a person approves it.",
    ))
}

#[autoxide_kernel::async_trait]
impl ImportHandler for CodesImport {
    type Row = Code;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<Code, Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        no_agents(principal)?;
        let mut problems = Vec::new();
        let code = check_code("code", row.text("code").unwrap_or_default(), &mut problems);
        let terms = CodeTerms {
            max_uses: row.integer("max_uses"),
            max_uses_per_buyer: row.integer("max_uses_per_buyer"),
            expires_at: row.timestamp("expires_at"),
            active: true,
            note: row.text("note").map(str::to_owned),
        };
        let terms = check_terms(terms, &mut problems);
        text::finish(problems)?;
        let program = row.uuid("program_id").unwrap_or_default();
        let program = self.0.program_for(tenant, principal, &CODES_MANAGE, program).await?;
        takes_codes(&program)?;
        // Chạy thử không ghi gì nên làm bao nhiêu lần cũng được: chỉ nói mã đã có khi người nhập đọc được mã đó, không thì đây là chỗ dò mã của chi nhánh khác. Lúc ghi thật thì vẫn bị từ chối.
        let read = tenant.db().read_latest();
        let taken = read.find::<Code>().filter(Code::CODE.eq(code.clone())).one().await?;
        if let Some(taken) = taken
            && self.0.may_read_codes(tenant, principal, taken.program_id).await?
        {
            return Err(crate::codes::code_exists());
        }
        Ok(code_row(tenant, &Maker::of(principal), program.id, code, &terms))
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<Code>,
    ) -> Result<(), Error> {
        no_agents(context.principal())?;
        // Khoá theo ID như mọi lệnh khoá nhiều chương trình, không theo thứ tự dòng trong file.
        let programs: BTreeSet<Uuid> = rows.iter().map(|row| row.program_id).collect();
        for id in programs {
            lock_program(transaction, id).await?;
        }
        for row in &rows {
            self.0.add_code(transaction, context.tenant(), context.principal(), row).await?;
        }
        Ok(())
    }
}

struct CodesExport(Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for CodesExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let given = context.filters();
        let filter = CodeFilter {
            program_id: given.uuid("program_id")?,
            batch_id: given.uuid("batch_id")?,
            active: given.boolean("active")?,
            used: given.boolean("used")?,
        };
        let found = self.0.list_codes(context.tenant(), context.principal(), &filter, page).await?;
        Ok(found.map(|row| {
            ExportRow::new()
                .with("program_id", row.program_id)
                .with("code", Some(row.code).filter(|text| !text.starts_with('-')))
                .with("max_uses", row.max_uses)
                .with("max_uses_per_buyer", row.max_uses_per_buyer)
                .with("expires_at", row.expires_at)
                .with("note", row.note)
                .with("used", row.used_count)
                .with("active", row.active)
                .with("batch_id", row.batch_id)
        }))
    }
}

struct UsesExport(Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for UsesExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, given) = (context.tenant(), context.filters());
        let (from, to) = span(given.date("from")?, given.date("to")?)?;
        let filter = UseFilter {
            program_id: given.uuid("program_id")?,
            code_id: None,
            org_id: given.uuid("org_id")?,
            status: given.text("status")?.map(str::to_owned),
            from,
            to,
        };
        let found = self.0.list_uses(tenant, context.principal(), &filter, page).await?;
        let read = tenant.db().read_latest();
        let find = read.find::<Program>();
        let find = find.filter(Program::ID.is_in(found.data.iter().map(|row| row.program_id)));
        let names = find.select((Program::ID, Program::NAME)).all().await?;
        let names: HashMap<Uuid, String> = names.into_iter().collect();
        Ok(found.map(|row| {
            ExportRow::new()
                .with("used_at", row.created_at)
                .with("program_id", row.program_id)
                .with("program", names.get(&row.program_id).cloned())
                .with("order_id", row.order_id)
                .with("org_id", row.unit_id)
                .with("code_id", row.code_id)
                .with("base_minor", row.base_minor)
                .with("discount_minor", row.amount_minor)
                .with("currency", row.currency)
                .with("on_shipping", row.on_shipping)
                .with("status", row.status)
        }))
    }
}

struct ProgramsExport(Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl ExportHandler for ProgramsExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, given) = (context.tenant(), context.filters());
        let (from, to) = span(given.date("from")?, given.date("to")?)?;
        let filter = ProgramFilter {
            org_id: given.uuid("org_id")?,
            status: given.text("status")?.map(str::to_owned),
            from,
            to,
            q: None,
        };
        let found = self.0.list_programs(tenant, context.principal(), &filter, page).await?;
        let read = tenant.db().read_latest();
        let sellers = sellers(&read, tenant, found.data.iter().map(|row| row.org_id)).await?;
        let mut totals = BTreeMap::new();
        for row in &found.data {
            totals.insert(row.id, self.0.revenue_of(tenant, row.id).await?);
        }
        let now = Timestamp::now();
        Ok(found.map(|row| {
            let seller: Seller = sellers.get(&row.org_id).cloned().unwrap_or_default();
            ExportRow::new()
                .with("id", row.id)
                .with("phase", phase(&row, now).to_owned())
                .with("name", row.name)
                .with("title", row.title)
                .with("terms", row.terms)
                .with("kind", row.kind)
                .with("percent", row.percent.map(percent_text))
                .with("amount_minor", row.amount_minor)
                .with("buy_quantity", row.buy_quantity)
                .with("get_quantity", row.get_quantity)
                .with("currency", row.currency)
                .with("starts_at", row.starts_at)
                .with("ends_at", row.ends_at)
                .with("closed_at", row.closed_at)
                .with("stop_reason", row.stop_reason)
                .with("max_uses", row.max_uses)
                .with("budget_minor", row.budget_minor)
                .with("exemption", row.exemption)
                .with("exemption_reference", row.exemption_reference)
                .with("notified_on", row.notified_on)
                .with("notice_reference", row.notice_reference)
                .with("seller_name", seller.name)
                .with("seller_address", seller.address)
                .with("seller_phone", seller.phone)
                .with("area", seller.area)
                .with("uses", row.used_count)
                .with("discount_minor", row.used_minor)
                .with("orders_total_minor", totals.get(&row.id).copied())
        }))
    }
}
