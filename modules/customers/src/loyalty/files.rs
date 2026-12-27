//! File của chương trình.
//!
//! - **Xuất** qua khung của core, có bộ lọc: `customers.members` (số dư, hạng), `customers.points` (sổ điểm). Chỉ ID khách, không tên hay liên hệ: file nằm ở kho file vài ngày, và lệnh xoá dữ
//!   liệu của một người không chạm tới nó.
//! - **Nhập số dư mang sang từ hệ thống khác** thì nằm ngay trong request, như nhập khách (`crate::files`): file có email, số điện thoại nên máy chủ không giữ bản nào.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, TimeZone, Timestamp};
use modules_common::caller;
use modules_common::csv::{Problem, Table};
use uuid::Uuid;

use super::book::Note;
use super::entity::{Entry, Member, kind};
use super::members::{checked_key, entry_of_key, no_program, not_a_member};
use super::program::rules_on;
use crate::contacts::{EMAIL, PHONE};
use crate::entity::{Contact, Customer, source};
use crate::law::today;
use crate::permissions::{CUSTOMERS_EXPORT, CUSTOMERS_WRITE, LOYALTY_ADJUST};
use crate::scope;
use crate::service::{CustomerService, lock_for_write};
use crate::text::{self, Exact, finish};

/// Số dòng tối đa của một file nhập.
pub(crate) const ROWS_MAX: usize = 2_000;
const ERRORS_MAX: usize = 100;
// Test chạy với lô nhỏ, để phần nhiều lô được chạy thật.
const CHUNK: usize = if cfg!(test) { 2 } else { 50 };
/// Số điểm tối đa của một dòng.
const POINTS_MAX: i64 = 100_000_000;
const COLUMNS: [&str; 2] = ["customer", "points"];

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

/// Một file số dư, chưa kiểm.
#[derive(Clone)]
pub(crate) struct BalancesInput {
    pub csv: String,
    /// Tên của file, để gửi lại không cộng hai lần.
    pub key: String,
    pub note: String,
    /// Khách chưa tham gia thì cho tham gia luôn.
    pub enrol: bool,
    pub dry_run: bool,
}

text::hides_personal_data!(BalancesInput, key, enrol, dry_run);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BalancesOutcome {
    /// Khách vừa được cộng điểm.
    pub added: usize,
    /// Khách đã nhận điểm của chính file này từ trước.
    pub known: usize,
    pub points: i64,
}

/// Khách được nêu trong file: ID, email, hay số điện thoại gõ trọn.
enum Named {
    Id(Uuid),
    Contact(&'static str, String),
}

fn named(raw: &str) -> Option<Named> {
    if let Ok(id) = Uuid::parse_str(raw) {
        return Some(Named::Id(id));
    }
    Some(match text::exact(raw)? {
        Exact::Email(email) => Named::Contact(EMAIL, email),
        Exact::Phone(phone) => Named::Contact(PHONE, phone),
    })
}

impl CustomerService {
    /// Cộng số dư mang sang từ hệ thống khác. Có dòng sai thì chưa cộng cho ai; mỗi khách một dòng mỗi file.
    pub(crate) async fn import_balances(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: &BalancesInput,
    ) -> Result<BalancesOutcome, Error> {
        // Lệnh điều chỉnh từng người của agent phải chờ người duyệt; cả một file thì không ai duyệt nổi từng dòng.
        if caller::kind(principal) == ActorKind::Agent {
            return Err(Error::forbidden(
                "customers.import_needs_person",
                "An AI agent may not import balances of points: a person has to send the file.",
            ));
        }
        let table = Table::read(&input.csv, &COLUMNS, &COLUMNS, ROWS_MAX).map_err(unreadable)?;
        let mut problems = Vec::new();
        let key = checked_key("key", &input.key, &mut problems);
        let note = text::paragraphs("note", &input.note, 1, 500, &mut problems);
        if table.is_empty() {
            problems.push(FieldError::new("csv", "empty", "has no line below the column names"));
        }
        let read = tenant.db().read_latest();
        if rules_on(&read, today()).await?.is_none() {
            return Err(no_program());
        }
        let mut wanted: BTreeMap<Uuid, i64> = BTreeMap::new();
        let mut lines: BTreeMap<Uuid, usize> = BTreeMap::new();
        for row in table.rows() {
            if problems.len() >= ERRORS_MAX {
                break;
            }
            let field = |name: &str| format!("lines.{}.{name}", row.number());
            let points = row.cell("points").and_then(|raw| raw.trim().parse::<i64>().ok());
            let points = points.filter(|points| (1..=POINTS_MAX).contains(points));
            if points.is_none() {
                let problem = FieldError::new(field("points"), "range", "must be 1 to {max}");
                problems.push(problem.with_param("max", POINTS_MAX));
            }
            let mut typed = false;
            let found = match row.cell("customer").as_deref().and_then(named) {
                Some(Named::Id(id)) => Some(id),
                Some(Named::Contact(kind, value)) => {
                    let find = read.find::<Contact>().filter(Contact::KIND.eq(kind.to_owned()));
                    let holder = find.filter(Contact::VALUE.eq(value)).one().await?;
                    typed = holder.as_ref().is_some_and(|holder| holder.self_typed);
                    holder.map(|holder| holder.customer_id)
                }
                None => None,
            };
            let seen = match found {
                Some(id) => self.adjustable(tenant, principal, id).await?,
                None => None,
            };
            let Some(id) = seen else {
                problems.push(FieldError::new(
                    field("customer"),
                    "not_found",
                    "is not the id, email address or phone number of a customer you can see",
                ));
                continue;
            };
            // Ai cũng gõ được số của người khác vào hồ sơ của mình: không đưa điểm cho người chỉ vì họ đã gõ nó.
            if typed {
                problems.push(FieldError::new(
                    field("customer"),
                    "not_checked",
                    "was typed by the owner of an account and nobody checked it: make sure who it is, then name the customer by id",
                ));
                continue;
            }
            if wanted.insert(id, points.unwrap_or_default()).is_some() {
                problems.push(FieldError::new(
                    field("customer"),
                    "repeated",
                    "is also on an earlier line",
                ));
            }
            lines.insert(id, row.number());
        }
        if !input.enrol {
            let ids = wanted.keys().copied();
            let find = read.find::<Member>().filter(Member::CUSTOMER_ID.is_in(ids));
            let find = find.filter(Member::LEFT_AT.is_null()).select((Member::CUSTOMER_ID,));
            let members: BTreeSet<Uuid> = find.all().await?.into_iter().map(|(id,)| id).collect();
            for id in wanted.keys().filter(|id| !members.contains(id)) {
                problems.push(FieldError::new(
                    format!("lines.{}.customer", lines.get(id).copied().unwrap_or_default()),
                    "not_a_member",
                    "does not take part in the programme: send `enrol` when they agreed to",
                ));
            }
        }
        let import_key = format!("import:{key}");
        let ids = wanted.keys().copied();
        let find = read.find::<Entry>().filter(Entry::CUSTOMER_ID.is_in(ids));
        let find = find.filter(Entry::REQUEST_KEY.eq(Some(import_key.clone())));
        for (id, points) in find.select((Entry::CUSTOMER_ID, Entry::POINTS)).all().await? {
            if wanted.get(&id).is_some_and(|wanted| *wanted != points) {
                let line = lines.get(&id).copied().unwrap_or_default();
                let problem = FieldError::new(
                    format!("lines.{line}.points"),
                    "changed",
                    "is not the {points} this customer already got from the file of this name: send a changed file under a new `key`",
                );
                problems.push(problem.with_param("points", points));
            }
        }
        problems.truncate(ERRORS_MAX);
        finish(problems)?;
        let about =
            &Note { order_id: None, reason: None, note: Some(note), request_key: Some(import_key) };
        let wanted: Vec<(Uuid, i64)> = wanted.into_iter().collect();
        let mut outcome = BalancesOutcome::default();
        for chunk in wanted.chunks(CHUNK) {
            let attempt = || self.import_balances_chunk(tenant, principal, chunk, about, input);
            let done = tenant.db().write_with_retry(attempt).await?;
            outcome.added += done.added;
            outcome.known += done.known;
            outcome.points += done.points;
        }
        Ok(outcome)
    }

    /// Khách `id` nếu người gọi điều chỉnh được điểm của họ.
    async fn adjustable(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let seen = scope::within(principal, &LOYALTY_ADJUST, Customer::ORG_ID)?;
        let find = read.find::<Customer>().filter(Customer::ID.eq(id)).filter(seen);
        Ok(find.exists().await?.then_some(id))
    }

    async fn import_balances_chunk(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        chunk: &[(Uuid, i64)],
        about: &Note,
        input: &BalancesInput,
    ) -> Result<BalancesOutcome, Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut outcome = BalancesOutcome::default();
        let actor = Actor::from(principal);
        // Theo ID (danh sách đã xếp): hai file có chung người thì chờ nhau chứ không kẹt.
        for (id, points) in chunk {
            let right = &LOYALTY_ADJUST;
            let customer = lock_for_write(&transaction, principal, right, *id, None).await?;
            let key = about.request_key.as_deref().unwrap_or_default();
            if entry_of_key(&transaction, *id, key).await?.is_some() {
                outcome.known += 1;
                continue;
            }
            if input.enrol {
                // Cho tham gia là việc của quyền sửa khách.
                let write = &CUSTOMERS_WRITE;
                let hidden = || not_a_member(*id);
                scope::write(principal, &transaction, write, customer.org_id, hidden).await?;
                self.join(&transaction, tenant, &actor, &customer, source::IMPORT, None).await?;
            }
            let kind = kind::IMPORT;
            self.move_points(&transaction, tenant, &actor, &customer, kind, *points, about).await?;
            outcome.added += 1;
            outcome.points += points;
        }
        if input.dry_run {
            transaction.rollback().await?;
        } else {
            transaction.commit().await?;
        }
        Ok(outcome)
    }
}

fn unreadable(problem: Problem) -> Error {
    let problem = match problem {
        Problem::OpenQuote(line) => {
            FieldError::new(format!("lines.{line}"), "quote", "opens a quote that is never closed")
        }
        Problem::Columns => FieldError::new(
            "lines.1",
            "columns",
            "must name the columns `customer` and `points`, each once",
        ),
        Problem::TooManyCells(line) => FieldError::new(
            format!("lines.{line}"),
            "columns",
            "has more cells than the first line has columns",
        ),
        Problem::TooManyRows => {
            FieldError::new("csv", "too_long", "must hold at most {max} customers")
                .with_param("max", ROWS_MAX)
        }
    };
    Error::validation(vec![problem])
}
