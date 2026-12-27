//! Nhập và xuất CSV qua khung của core.
//!
//! - `shipping.parcel_updates` (nhập): trạng thái hàng loạt, từ bảng kê của hãng không cắm vào hay của người giao của cửa hàng. Khung nhập ghi trong transaction của core, mà một bước của
//!   kiện phải gọi `orders` ở ngoài: nên dòng nào hợp lệ thì vào hộp cập nhật (`updates.rs`), và job làm theo ngay sau đó. Nhập lại cùng file không làm hai lần.
//! - `shipping.parcels` (xuất): danh sách kiện, có lọc. Không có tên, địa chỉ người nhận: module này không giữ chúng, và cả danh sách người mua là file của `orders`.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::{
    ColumnKind, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::time::{Date, DateTime, TimeOfDay, TimeZone, Timestamp};
use uuid::Uuid;

use crate::api::ParcelStatus as Status;
use crate::carriers::IMPORT;
use crate::entity::{Parcel, Update, update_state};
use crate::errors::parcel_not_found;
use crate::jobs::WorkUpdates;
use crate::moves::{Step, lock_parcel};
use crate::parcels::{ParcelFilter, coded};
use crate::permissions::{SHIPPING_READ, SHIPPING_WRITE};
use crate::said::{Said, check_said};
use crate::service::{ShippingService, UNIT, Who, micros};
use crate::steps::{Verdict, is_over, judge};

const COLUMNS: [ImportColumn; 8] = [
    ImportColumn::text("parcel", "Tracking code, number or id of the parcel, or number of its order.")
        .required()
        .max_length(100),
    ImportColumn::text(
        "status",
        "`ready`, `picked_up`, `in_transit`, `delivered`, `failed`, `returning`, `returned` or `lost`.",
    )
    .required()
    .max_length(16),
    ImportColumn::new(
        "at",
        ColumnKind::Timestamp,
        "When it happened; empty: when the file was read. The day of a delivery decides its tax rates.",
    ),
    ImportColumn::text("reason", "For `failed`: a reason of the status endpoint.").max_length(32),
    ImportColumn::new(
        "collected",
        ColumnKind::Integer,
        "For `delivered`: the cash collected, in the smallest unit of the currency. Needs `shipping.cash.write`.",
    ),
    ImportColumn::new(
        "restock",
        ColumnKind::Boolean,
        "For `returned` and `lost`: whether the goods can be sold again.",
    ),
    ImportColumn::text("place", "Name of a depot or area; buyers see it.").max_length(200),
    ImportColumn::text("note", "For staff only.").max_length(1000),
];

pub(crate) const PARCEL_UPDATES: Importer = Importer::new(
    "shipping.parcel_updates",
    "Where parcels are, one row for each step. Rows are recorded first and worked on right after; those the order refuses show in the list of updates.",
    SHIPPING_WRITE.permission(),
    &COLUMNS,
);

const EXPORT_COLUMNS: [ExportColumn; 22] = [
    ExportColumn::text("number", "Number of the parcel."),
    ExportColumn::text("order_number", "Number of the order."),
    ExportColumn::new("org_id", ColumnKind::Uuid, "The unit that sells."),
    ExportColumn::text("kind", "`own`, `pickup` or `carrier`."),
    ExportColumn::text("service", "Name of the way to deliver."),
    ExportColumn::text("carrier", "Name of the carrier."),
    ExportColumn::text("tracking_code", "The code of the carrier."),
    ExportColumn::text("status", "Where it is."),
    ExportColumn::new("status_at", ColumnKind::Timestamp, "Since when."),
    ExportColumn::text("reason", "Why the last delivery failed."),
    ExportColumn::new("attempts", ColumnKind::Integer, "How many deliveries failed."),
    ExportColumn::new("weight_grams", ColumnKind::Integer, "What it weighs."),
    ExportColumn::text("province_code", "Province it goes to."),
    ExportColumn::new("cash", ColumnKind::Integer, "Cash to collect, in the smallest unit."),
    ExportColumn::text("currency", "Currency of `cash`."),
    ExportColumn::new("expected_to", ColumnKind::Date, "The buyer was told: at the latest."),
    ExportColumn::new("created_at", ColumnKind::Timestamp, "When it was made."),
    ExportColumn::new("picked_up_at", ColumnKind::Timestamp, "When the goods left."),
    ExportColumn::new("delivered_at", ColumnKind::Timestamp, "When the buyer got them."),
    ExportColumn::text("problem", "Code of what somebody has to look at."),
    ExportColumn::new("settled", ColumnKind::Boolean, "It came back and its order was closed."),
    ExportColumn::new("id", ColumnKind::Uuid, "Id of the parcel."),
];

const STATUSES: [&str; 10] = [
    "waiting",
    "ready",
    "picked_up",
    "in_transit",
    "delivered",
    "failed",
    "returning",
    "returned",
    "lost",
    "cancelled",
];

const FILTERS: [ExportFilter; 6] = [
    ExportFilter::uuid("org_id", "Only parcels of exactly this unit."),
    ExportFilter::choice("status", &STATUSES, "Only parcels in this status."),
    ExportFilter::text("carrier", "Only parcels of the connected carrier with this name.")
        .max_length(32),
    ExportFilter::boolean("problem", "`true`: only parcels somebody has to look at."),
    ExportFilter::date("created_from", "Only parcels made on this day (in Vietnam) or later."),
    ExportFilter::date("created_to", "Only parcels made on this day (in Vietnam) or earlier.")
        .not_before("created_from"),
];

pub(crate) const PARCELS: Exporter = Exporter::new(
    "shipping.parcels",
    "The parcels you may see, oldest first. No names or addresses of buyers.",
    SHIPPING_READ.permission(),
    &EXPORT_COLUMNS,
)
.filters(&FILTERS);

pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.importers([PARCEL_UPDATES]).exporters([PARCELS])
}

pub(crate) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<ShippingService>,
) -> Result<(), Error> {
    context.import_handler(&PARCEL_UPDATES, Arc::new(UpdatesImport(service.clone())))?;
    context.export_handler(&PARCELS, Arc::new(ParcelsExport(service.clone())))
}

struct UpdatesImport(Arc<ShippingService>);

/// Một dòng đã kiểm: kiện nào, đi bước nào.
#[derive(Clone)]
pub(crate) struct Row {
    parcel: Uuid,
    org: Uuid,
    key: String,
    step: Step,
}

impl UpdatesImport {
    /// Kiện một dòng nêu tên. Số đơn có nhiều kiện (kiện đã huỷ) thì lấy kiện còn đi; mã trùng ở hai kiện thì phải nói rõ hơn.
    async fn parcel(&self, context: &ImportContext, code: &str) -> Result<Parcel, Error> {
        let unknown = || {
            Error::validation(vec![FieldError::new(
                "parcel",
                "not_found",
                "must be the tracking code or number of a parcel you may change",
            )])
        };
        let read = context.tenant().db().read_latest();
        let number = Parcel::NUMBER.eq(code.trim().to_uppercase());
        let named = match Uuid::parse_str(code.trim()) {
            Ok(id) => Cond::all().with(Parcel::ID.eq(id)),
            Err(_) => Cond::any().with(coded(code)).with(number),
        };
        let find = read.find::<Parcel>().filter(named).order_desc(Parcel::ID).limit(20);
        let mut rows = Vec::new();
        for row in find.all().await? {
            let principal = context.principal();
            let seen =
                UNIT.require_at(principal, &read, &SHIPPING_WRITE, row.org_id, parcel_not_found);
            match seen.await {
                Ok(()) => rows.push(row),
                Err(error) if error.code() == "shipping.parcel_not_found" => {}
                Err(error) => return Err(error),
            }
        }
        // Hai khách đã gộp có thể có hai đơn cùng số: chỉ đoán giữa các kiện của MỘT đơn.
        let one_order =
            rows.iter().all(|row| Some(row.order_id) == rows.first().map(|one| one.order_id));
        if rows.len() > 1 && one_order {
            rows.retain(|row| row.status != Status::Cancelled.as_str());
        }
        let open = rows.iter().filter(|row| !is_over(row)).count();
        if rows.len() > 1 && one_order && open == 1 {
            rows.retain(|row| !is_over(row));
        }
        match rows.len() {
            0 => Err(unknown()),
            1 => rows.pop().ok_or_else(unknown),
            _ => Err(Error::validation(vec![FieldError::new(
                "parcel",
                "ambiguous",
                "names several parcels; use the id of the one you mean",
            )])),
        }
    }
}

#[autoxide_kernel::async_trait]
impl ImportHandler for UpdatesImport {
    type Row = Row;

    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<Row, Error> {
        let parcel = self.parcel(context, row.text("parcel").unwrap_or_default()).await?;
        let now = Timestamp::now();
        let owned = |column: &str| row.text(column).map(str::to_owned);
        let said = Said {
            status: owned("status").unwrap_or_default(),
            at: row.timestamp("at"),
            reason: owned("reason"),
            note: owned("note"),
            collected_minor: row.integer("collected"),
            restock: row.boolean("restock"),
        };
        // Mỗi lần giao hụt là một lần: không nêu lúc nào thì không phân biệt được lần mới với file cũ nhập lại.
        if said.status == Status::Failed.as_str() && said.at.is_none() {
            let wrong = FieldError::new("at", "required", "is required for a delivery that failed");
            return Err(Error::validation(vec![wrong]));
        }
        let mut step = check_said(&said, now).map_err(|error| column_names(&error))?;
        step.place = crate::text::foreign(row.text("place"), 200);
        let (tenant, principal) = (context.tenant(), context.principal());
        self.0.may_say(tenant, principal, parcel.id, &step, now).await?;
        // Nói trước điều chắc chắn hỏng. Kiện còn có thể đổi trước khi dòng này được làm theo, và một file có thể có nhiều chặng của một kiện.
        if is_over(&parcel) && judge(&parcel, step.status(), step.at, step.settles()) == Verdict::No
        {
            return Err(crate::errors::wrong_status(&parcel));
        }
        // Cùng kiện, cùng chặng, cùng lúc, cùng lời kể là cùng một dòng, dù nằm ở file nào. File sau nêu thêm số tiền thì là một dòng khác. Không nêu lúc nào thì lấy ngày: nhập lại trong ngày vẫn là một.
        let moment = said.at.map_or_else(
            || crate::service::day_of(now).to_string(),
            |at| micros(at).as_unix_micros().to_string(),
        );
        let told = (&step.reason, step.collected_minor, step.restock);
        let key = sha256(&format!("{}:{}:{moment}:{told:?}", parcel.id, step.to));
        Ok(Row { parcel: parcel.id, org: parcel.org_id, key, step })
    }

    async fn write(
        &self,
        context: &ImportContext,
        transaction: &TenantTx,
        rows: Vec<Row>,
    ) -> Result<(), Error> {
        let (tenant, principal) = (context.tenant(), context.principal());
        let who = Who::staff(principal);
        let mut ids: Vec<Uuid> = rows.iter().map(|row| row.parcel).collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            let parcel = lock_parcel(transaction, id).await?;
            let (permission, org) = (&SHIPPING_WRITE, parcel.org_id);
            UNIT.require_write_at(principal, transaction, permission, org, parcel_not_found)
                .await?;
        }
        for row in rows {
            let find = transaction.find::<Update>().filter(Update::EVENT_KEY.eq(row.key.clone()));
            let known = find.filter(Update::SOURCE.eq(IMPORT.to_owned())).one().await?;
            if let Some(known) = known {
                // Lần trước đơn từ chối: người ta đã sửa nguyên nhân rồi nhập lại, nên làm lại đúng dòng đó. Dòng đã làm xong thì thôi.
                if known.state == update_state::REFUSED {
                    let update = transaction.update::<Update>();
                    let update = update
                        .set(Update::STATE, update_state::WAITING.to_owned())
                        .set(Update::PROBLEM, None)
                        .set(Update::DONE_AT, None)
                        .set(Update::NOTE, row.step.note.clone())
                        .set(Update::PLACE, row.step.place.clone())
                        .set(Update::CREATED_BY, who.user_id)
                        .set(Update::CREATED_BY_KIND, who.kind.clone());
                    update.filter(Update::ID.eq(known.id)).exec().await?;
                }
                continue;
            }
            let step = row.step;
            let update = Update {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: row.org,
                space: tenant.id().as_uuid(),
                issuer: tenant.id().as_uuid(),
                homes: String::new(),
                source: IMPORT.to_owned(),
                event_key: row.key,
                parcel_id: Some(row.parcel),
                tracking_key: String::new(),
                status: Some(step.to),
                happened_at: step.at,
                reason: step.reason,
                place: step.place,
                collected_minor: step.collected_minor,
                restock: step.restock,
                note: step.note,
                state: update_state::WAITING.to_owned(),
                problem: None,
                created_by: who.user_id,
                created_by_kind: who.kind.clone(),
                created_at: Timestamp::now(),
                done_at: None,
            };
            transaction.insert(update).exec().await?;
        }
        let options = EnqueueOptions::default().unique_while_pending("shipping.work_updates");
        self.0.jobs.enqueue(transaction, tenant, &WorkUpdates {}, options).await.map(drop)
    }
}

/// Tên trường của REST thành tên cột của file.
fn column_names(error: &Error) -> Error {
    let fields = error.fields().iter().cloned().map(|mut field| {
        if field.field == "collected_minor" {
            field.field = "collected".to_owned();
        }
        field
    });
    Error::validation(fields.collect())
}

struct ParcelsExport(Arc<ShippingService>);

/// 00:00 của ngày `day` ở Việt Nam.
pub(crate) fn midnight(day: Date) -> Option<Timestamp> {
    let start = TimeOfDay::new(0, 0, 0)?;
    TimeZone::fixed(7 * 3600)?.to_timestamp(DateTime::new(day, start))
}

#[autoxide_kernel::async_trait]
impl ExportHandler for ParcelsExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let given = context.filters();
        let filter = ParcelFilter {
            org_id: given.uuid("org_id")?,
            status: given.text("status")?.map(str::to_owned),
            carrier: given.text("carrier")?.map(str::to_owned),
            problem: given.boolean("problem")?.unwrap_or(false),
            from: given.date("created_from")?.and_then(midnight),
            to: given
                .date("created_to")?
                .and_then(|day| day.checked_add_days(1))
                .and_then(midnight),
            ..ParcelFilter::default()
        };
        let (tenant, principal) = (context.tenant(), context.principal());
        let rows = self.0.list_parcels(tenant, principal, &filter, page).await?;
        Ok(rows.map(|row| {
            ExportRow::new()
                .with("number", row.number)
                .with("order_number", row.order_number)
                .with("org_id", row.org_id)
                .with("kind", row.kind)
                .with("service", row.service_name)
                .with("carrier", row.carrier_name)
                .with("tracking_code", row.tracking_code)
                .with("status", row.status)
                .with("status_at", row.status_at)
                .with("reason", row.reason)
                .with("attempts", row.attempts)
                .with("weight_grams", row.weight_grams)
                .with("province_code", row.province_code)
                .with("cash", row.cash_minor)
                .with("currency", row.currency)
                .with("expected_to", row.expected_to)
                .with("created_at", row.created_at)
                .with("picked_up_at", row.picked_up_at)
                .with("delivered_at", row.delivered_at)
                .with("problem", row.problem)
                .with("settled", row.settled)
                .with("id", row.id)
        }))
    }
}
