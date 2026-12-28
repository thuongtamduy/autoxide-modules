//! Xuất file của chương trình (nhập số dư ở `balances.rs`), qua khung của core, có bộ lọc: `customers.members` (số dư, hạng), `customers.points` (sổ điểm). Chỉ ID khách, không tên hay liên hệ: file nằm ở kho file vài ngày, và lệnh xoá dữ
//! liệu của một người không chạm tới nó.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::time::{Date, TimeZone, Timestamp};
use uuid::Uuid;

use super::entity::{Entry, Member, kind};
use super::program::rules_on;
use crate::entity::Customer;
use crate::law::today;
use crate::permissions::CUSTOMERS_EXPORT;
use crate::scope;

const MEMBER_COLUMNS: [ExportColumn; 9] = [
    ExportColumn::new("customer_id", ColumnKind::Uuid, "Id of the customer."),
    ExportColumn::new("org_id", ColumnKind::Uuid, "Unit in charge of the customer."),
    ExportColumn::new("joined_at", ColumnKind::Timestamp, "When they joined."),
    ExportColumn::text("joined_via", "`self`, `staff` or `import`."),
    ExportColumn::new(
        "points",
        ColumnKind::Integer,
        "Their balance; below 0 when they owe points.",
    ),
    ExportColumn::new("tier_id", ColumnKind::Uuid, "Id of their tier; empty: none."),
    ExportColumn::text("tier", "Name of the tier in the rules of today."),
    ExportColumn::new("tier_since", ColumnKind::Timestamp, "Since when they have it."),
    ExportColumn::new("tier_until", ColumnKind::Date, "Kept at least until this day."),
];

const MEMBER_FILTERS: [ExportFilter; 2] = [
    ExportFilter::uuid("tier_id", "Only members of this tier."),
    ExportFilter::uuid("org_id", "Only customers of exactly this unit."),
];

pub(crate) const MEMBERS: Exporter = Exporter::new(
    "customers.members",
    "The members of the loyalty programme you may see, with their points and tier. Ids only: no names, no contacts.",
    CUSTOMERS_EXPORT.permission(),
    &MEMBER_COLUMNS,
)
.filters(&MEMBER_FILTERS);

const POINTS_COLUMNS: [ExportColumn; 9] = [
    ExportColumn::new("id", ColumnKind::Uuid, "Id of the line."),
    ExportColumn::new("created_at", ColumnKind::Timestamp, "When."),
    ExportColumn::new("customer_id", ColumnKind::Uuid, "Id of the customer."),
    ExportColumn::text(
        "kind",
        "`earn`, `reverse`, `spend`, `refund`, `expire`, `adjust`, `import`, `convert` or `forfeit`.",
    ),
    ExportColumn::new("points", ColumnKind::Integer, "Added; negative: taken."),
    ExportColumn::new("order_id", ColumnKind::Uuid, "The order it is about."),
    ExportColumn::new("expires_on", ColumnKind::Date, "Last day added points can be used."),
    ExportColumn::text("reason", "Why it was changed by hand."),
    ExportColumn::new(
        "created_by",
        ColumnKind::Uuid,
        "The account that did it; empty: the server.",
    ),
];

const POINTS_FILTERS: [ExportFilter; 4] = [
    ExportFilter::uuid("customer_id", "Only lines of this customer."),
    ExportFilter::choice("kind", &kind::ALL, "Only lines of this kind."),
    ExportFilter::date("from", "Only lines of this day (Vietnam time) or later."),
    ExportFilter::date("to", "Only lines of this day (Vietnam time) or earlier.")
        .not_before("from"),
];

pub(crate) const POINTS: Exporter = Exporter::new(
    "customers.points",
    "The ledger of points of the customers you may see. Ids only: no names, no contacts, no notes of staff.",
    CUSTOMERS_EXPORT.permission(),
    &POINTS_COLUMNS,
)
.filters(&POINTS_FILTERS);

pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.exporters([MEMBERS, POINTS])
}

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.export_handler(&MEMBERS, Arc::new(MembersExport))?;
    context.export_handler(&POINTS, Arc::new(PointsExport))
}

struct MembersExport;

#[autoxide_kernel::async_trait]
impl ExportHandler for MembersExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, given) = (context.tenant(), context.filters());
        let read = tenant.db().read_latest();
        let seen = scope::within(context.principal(), &CUSTOMERS_EXPORT, Customer::ORG_ID)?;
        let mut seen = read.sub(Customer::ID).filter(seen);
        if let Some(org) = given.uuid("org_id")? {
            seen = seen.filter(Customer::ORG_ID.eq(org));
        }
        let find = read.find::<Member>().filter(Member::LEFT_AT.is_null());
        let mut find = find.filter(Member::CUSTOMER_ID.exists_in(seen, Customer::ID));
        if let Some(tier) = given.uuid("tier_id")? {
            find = find.filter(Member::TIER_ID.eq(Some(tier)));
        }
        let found = find.page_keyed(Member::CUSTOMER_ID, |member| member.customer_id, page).await?;
        let ids = found.data.iter().map(|member| member.customer_id);
        let units = read.find::<Customer>().filter(Customer::ID.is_in(ids));
        let units = units.select((Customer::ID, Customer::ORG_ID)).all().await?;
        let units: HashMap<Uuid, Uuid> = units.into_iter().collect();
        let rules = rules_on(&read, today()).await?;
        Ok(found.map(|member| {
            let tier = rules.as_ref().and_then(|rules| rules.tier(member.tier_id));
            ExportRow::new()
                .with("customer_id", member.customer_id)
                .with("org_id", units.get(&member.customer_id).copied())
                .with("joined_at", member.joined_at)
                .with("joined_via", member.joined_via)
                .with("points", member.points)
                .with("tier_id", member.tier_id)
                .with("tier", tier.map(|tier| tier.name.clone()))
                .with("tier_since", member.tier_since)
                .with("tier_until", member.tier_until)
        }))
    }
}

/// 0 giờ ngày `day` ở Việt Nam.
fn midnight(day: Date) -> Result<Timestamp, Error> {
    let zone = TimeZone::fixed(7 * 3600);
    let zone = zone.ok_or_else(|| Error::internal("the time zone of Vietnam is not known"))?;
    day.start_of_day_in(&zone).ok_or_else(|| Error::internal("a day is out of range"))
}

struct PointsExport;

#[autoxide_kernel::async_trait]
impl ExportHandler for PointsExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        let (tenant, given) = (context.tenant(), context.filters());
        let read = tenant.db().read_latest();
        let seen = scope::within(context.principal(), &CUSTOMERS_EXPORT, Customer::ORG_ID)?;
        let seen = read.sub(Customer::ID).filter(seen);
        let find = read.find::<Entry>();
        let mut find = find.filter(Entry::CUSTOMER_ID.exists_in(seen, Customer::ID));
        if let Some(id) = given.uuid("customer_id")? {
            find = find.filter(Entry::CUSTOMER_ID.eq(id));
        }
        if let Some(kind) = given.text("kind")? {
            find = find.filter(Entry::KIND.eq(kind.to_owned()));
        }
        if let Some(from) = given.date("from")? {
            find = find.filter(Entry::CREATED_AT.gte(midnight(from)?));
        }
        if let Some(to) = given.date("to")? {
            find = find.filter(Entry::CREATED_AT.lt(midnight(to.succ().unwrap_or(to))?));
        }
        Ok(find.page(Entry::ID, page).await?.map(|line| {
            ExportRow::new()
                .with("id", line.id)
                .with("created_at", line.created_at)
                .with("customer_id", line.customer_id)
                .with("kind", line.kind)
                .with("points", line.points)
                .with("order_id", line.order_id)
                .with("expires_on", line.expires_on)
                .with("reason", line.reason)
                .with("created_by", line.created_by)
        }))
    }
}
