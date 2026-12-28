//! File CSV của khách.
//!
//! - **Xuất:** dựng ngay trong request và KHÔNG giữ bản nào trên máy chủ: file nằm chờ là thêm một chỗ phải xoá khi khách đòi xoá dữ liệu. Vì vậy không dùng
//!   khung xuất của core. Quá [`ROWS_MAX`] dòng hay [`BYTES_MAX`] thì từ chối và nhắc chia nhỏ, thay vì lặng lẽ cắt bớt.
//! - **Nhập:** chỉ THÊM khách mới; ai đã có (email hay số đã có người giữ) thì bỏ qua và đếm, không sửa hồ sơ đang có. Có dòng sai thì chưa ghi ai. Ghi
//!   từng [`CHUNK`] người một transaction; đứt giữa chừng thì gửi lại cả file: ai có rồi thì bỏ qua. Người nhập phải nói dữ liệu lấy từ đâu, lưu
//!   cùng từng hồ sơ để trả lời khi khách hỏi.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::csv::{self, Problem, Table};
use uuid::Uuid;

use crate::contacts::{self, EMAIL, PHONE};
use crate::entity::{Contact, Customer, CustomerLabel, Group, Label, source};
use crate::events::CustomersImported;
use crate::permissions::{CUSTOMERS_EXPORT, CUSTOMERS_WRITE};
use crate::scope;
use crate::service::{CustomerService, by_person, checked_status, new_customer};
use crate::text::{self, Profile, ProfileInput, finish};

const ROWS_MAX: i64 = 20_000;
const BYTES_MAX: usize = 8 * 1024 * 1024;
const BATCH: u64 = 500;
/// Số khách tối đa trong một file nhập.
pub(crate) const FILE_ROWS_MAX: usize = 5_000;
// Test chạy với lô nhỏ, để phần nhiều lô được chạy thật.
const CHUNK: usize = if cfg!(test) { 2 } else { 500 };
/// Báo tối đa chừng này lỗi một lần nhập.
const ERRORS_MAX: usize = 100;
const SOURCE_MAX: usize = 200;

const EXPORT_COLUMNS: [&str; 13] = [
    "id",
    "name",
    "email",
    "phone",
    "birth_date",
    "gender",
    "locale",
    "status",
    "group",
    "labels",
    "source",
    "source_note",
    "created_at",
];
/// Cột file nhập nhận. Cột khác của file xuất bị từ chối chứ không lờ đi: người nhập tưởng nhóm, trạng thái trong file được giữ thì sai.
const IMPORT_COLUMNS: [&str; 6] = ["name", "email", "phone", "birth_date", "gender", "locale"];

/// Khách nào vào file.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExportFilter {
    pub org_id: Option<Uuid>,
    pub status: Option<String>,
    pub group_id: Option<Uuid>,
    /// Thêm vào từ lúc này (kể cả).
    pub from: Option<Timestamp>,
    /// Thêm vào trước lúc này (không kể).
    pub to: Option<Timestamp>,
}

/// Một file nhập, chưa kiểm.
#[derive(Clone)]
pub(crate) struct ImportInput {
    pub csv: String,
    /// Dữ liệu này lấy từ đâu.
    pub source: String,
    pub org_id: Option<Uuid>,
    pub dry_run: bool,
}

text::hides_personal_data!(ImportInput, org_id, dry_run);

/// Kết quả nhập.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImportOutcome {
    pub added: usize,
    /// Đã có khách giữ email hay số đó.
    pub existing: usize,
}

impl CustomerService {
    pub(crate) async fn export(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ExportFilter,
    ) -> Result<Vec<u8>, Error> {
        let mut wanted =
            Cond::all().with(scope::within(principal, &CUSTOMERS_EXPORT, Customer::ORG_ID)?);
        if let Some(org) = filter.org_id {
            wanted = wanted.with(Customer::ORG_ID.eq(org));
        }
        if let Some(status) = &filter.status {
            wanted = wanted.with(Customer::STATUS.eq(checked_status(status)?));
        }
        if let Some(group) = filter.group_id {
            wanted = wanted.with(Customer::GROUP_ID.eq(Some(group)));
        }
        if let Some(from) = filter.from {
            wanted = wanted.with(Customer::CREATED_AT.gte(from));
        }
        if let Some(to) = filter.to {
            wanted = wanted.with(Customer::CREATED_AT.lt(to));
        }
        let read = tenant.db().read_latest();
        if read.find::<Customer>().filter(wanted.clone()).count().await? > ROWS_MAX {
            return Err(too_large());
        }
        // Ghi nhật ký TRƯỚC khi đọc: xuất hỏng giữa chừng thì thừa một dòng nhật ký, không bao giờ thiếu. Cả file là một lần đọc.
        let file_id = Uuid::now_v7();
        self.note_read(tenant, principal, "customers.export", &[file_id], &IMPORT_COLUMNS).await?;
        let mut file = csv::start(&EXPORT_COLUMNS);
        let mut after = Uuid::nil();
        loop {
            let rows = read
                .find::<Customer>()
                .filter(wanted.clone())
                .filter(Customer::ID.gt(after))
                .order_asc(Customer::ID)
                .limit(BATCH)
                .all()
                .await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            let groups = rows.iter().filter_map(|row| row.group_id);
            // Nhóm, nhãn của nút ngoài phạm vi người xuất thì chỉ ghi ID, như các endpoint: tên của nó họ không xem được.
            let seen = scope::within(principal, &CUSTOMERS_EXPORT, Group::ORG_ID)?;
            let groups = read.find::<Group>().filter(Group::ID.is_in(groups)).filter(seen);
            let groups = groups.all().await?;
            let groups: HashMap<Uuid, String> =
                groups.into_iter().map(|group| (group.id, group.name)).collect();
            let ids = rows.iter().map(|row| row.id);
            let links = read
                .find::<CustomerLabel>()
                .filter(CustomerLabel::CUSTOMER_ID.is_in(ids))
                .order_asc(CustomerLabel::LABEL_ID)
                .all()
                .await?;
            let labels = links.iter().map(|link| link.label_id);
            let seen = scope::within(principal, &CUSTOMERS_EXPORT, Label::ORG_ID)?;
            let labels = read.find::<Label>().filter(Label::ID.is_in(labels)).filter(seen);
            let labels = labels.all().await?;
            let labels: HashMap<Uuid, String> =
                labels.into_iter().map(|label| (label.id, label.name)).collect();
            for row in &rows {
                let group = row.group_id.map(|id| named(&groups, id));
                let theirs = links.iter().filter(|link| link.customer_id == row.id);
                let theirs: Vec<String> =
                    theirs.map(|link| named(&labels, link.label_id)).collect();
                csv::line(&mut file, &cells(row, group.unwrap_or_default(), &theirs.join("; ")));
                if file.len() > BYTES_MAX {
                    return Err(too_large());
                }
            }
        }
        Ok(file.into_bytes())
    }

    pub(crate) async fn import(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ImportInput,
    ) -> Result<ImportOutcome, Error> {
        let org = match input.org_id {
            Some(org) => org,
            None => {
                let read = tenant.db().read_latest();
                principal.default_unit(&read, &CUSTOMERS_WRITE).await?.as_uuid()
            }
        };
        let allowed = self.settings.optional(tenant).await?;
        let table = Table::read(&input.csv, &IMPORT_COLUMNS, &IMPORT_COLUMNS[..1], FILE_ROWS_MAX)
            .map_err(unreadable)?;
        let mut problems = Vec::new();
        let source_note = text::line("source", &input.source, 1, SOURCE_MAX, &mut problems);
        if table.is_empty() {
            problems.push(FieldError::new("csv", "empty", "has no line below the column names"));
        }
        let mut seen: HashSet<(&'static str, String)> = HashSet::new();
        let mut people = Vec::with_capacity(table.len());
        for row in table.rows() {
            if problems.len() >= ERRORS_MAX {
                break;
            }
            let at = format!("lines.{}.", row.number());
            let cells = ProfileInput {
                name: row.cell("name"),
                email: row.cell("email"),
                phone: row.cell("phone"),
                birth_date: row.cell("birth_date"),
                gender: row.cell("gender"),
                locale: row.cell("locale"),
            };
            let before = problems.len();
            let person = Profile::default().changed(&cells, allowed, &at, &mut problems);
            // Không có gì để nhận ra người này thì nhập lại file là thêm họ lần nữa.
            if problems.len() == before && person.email.is_none() && person.phone.is_none() {
                problems.push(FieldError::new(
                    format!("{at}email"),
                    "required",
                    "is required when there is no phone number",
                ));
            }
            for (kind, value) in contacts::pairs(person.email.as_ref(), person.phone.as_ref()) {
                if !seen.insert((kind, value.clone())) {
                    problems.push(FieldError::new(
                        format!("{at}{kind}"),
                        "repeated",
                        "is also on an earlier line",
                    ));
                }
            }
            people.push(person);
        }
        problems.truncate(ERRORS_MAX);
        finish(problems)?;
        let mut total = ImportOutcome::default();
        for chunk in people.chunks(CHUNK) {
            let attempt =
                || self.import_chunk(tenant, principal, org, &source_note, chunk, input.dry_run);
            let mut done = tenant.db().write_with_retry(attempt).await;
            // Người khác vừa thêm đúng một email trong lô: đọc lại, lần này thấy họ đã có.
            for _ in 0..5 {
                match &done {
                    Err(error) if is_unique_violation(error) => {
                        done = tenant.db().write_with_retry(attempt).await;
                    }
                    _ => break,
                }
            }
            let done = done.map_err(busy)?;
            total.added += done.added;
            total.existing += done.existing;
        }
        Ok(total)
    }

    async fn import_chunk(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        source_note: &str,
        people: &[Profile],
        dry_run: bool,
    ) -> Result<ImportOutcome, Error> {
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &CUSTOMERS_WRITE, scope::target(org)).await?;
        // Email, số mà chủ tài khoản nào đó tự gõ thì không chặn được người trong file (`contacts.rs`).
        let (claimed, held): (Vec<Contact>, Vec<Contact>) =
            held(&transaction, people).await?.into_iter().partition(|row| row.self_typed);
        let held: HashSet<(String, String)> =
            held.into_iter().map(|row| (row.kind, row.value)).collect();
        let known = |person: &Profile| {
            contacts::pairs(person.email.as_ref(), person.phone.as_ref())
                .any(|(kind, value)| held.contains(&(kind.to_owned(), value.clone())))
        };
        let new: Vec<Customer> = people
            .iter()
            .filter(|person| !known(person))
            .map(|person| Customer {
                source_note: Some(source_note.to_owned()),
                ..new_customer(tenant, org, person, source::IMPORT, by_person(principal))
            })
            .collect();
        let outcome = ImportOutcome { added: new.len(), existing: people.len() - new.len() };
        let mut claims: Vec<Contact> = new
            .iter()
            .flat_map(|customer| {
                let pairs = contacts::pairs(customer.email.as_ref(), customer.phone.as_ref());
                pairs.map(|(kind, value)| Contact {
                    tenant_id: TenantKey::new(tenant.id()),
                    kind: kind.to_owned(),
                    value: value.clone(),
                    customer_id: customer.id,
                    self_typed: false,
                })
            })
            .collect();
        let wanted: HashSet<(&str, &str)> =
            claims.iter().map(|row| (row.kind.as_str(), row.value.as_str())).collect();
        let mut losing = Vec::new();
        for row in claimed {
            if !wanted.contains(&(row.kind.as_str(), row.value.as_str())) {
                continue;
            }
            transaction
                .delete::<Contact>()
                .filter(Contact::KIND.eq(row.kind))
                .filter(Contact::VALUE.eq(row.value))
                .filter(Contact::CUSTOMER_ID.eq(row.customer_id))
                .filter(Contact::SELF_TYPED.eq(true))
                .exec()
                .await?;
            losing.push(row.customer_id);
        }
        contacts::suspect(&transaction, &losing).await?;
        // Cùng thứ tự ở mọi lần nhập: hai file có chung người thì chờ nhau chứ không kẹt.
        claims.sort_by(|one, other| (&one.kind, &one.value).cmp(&(&other.kind, &other.value)));
        transaction.insert_many(claims).exec().await?;
        transaction.insert_many(new).exec().await?;
        if dry_run {
            transaction.rollback().await?;
            return Ok(outcome);
        }
        if outcome.added > 0 {
            let added = u64::try_from(outcome.added).unwrap_or(u64::MAX);
            let event = CustomersImported { org_id: org, added };
            self.outbox.record(&transaction, tenant, Actor::from(principal), None, &event).await?;
        }
        transaction.commit().await?;
        Ok(outcome)
    }
}

fn named(names: &HashMap<Uuid, String>, id: Uuid) -> String {
    names.get(&id).cloned().unwrap_or_else(|| id.to_string())
}

/// Ai đang giữ các email, số trong `people`.
async fn held(transaction: &TenantTx, people: &[Profile]) -> Result<Vec<Contact>, Error> {
    let values = |kind: &str, values: Vec<String>| {
        Cond::all().with(Contact::KIND.eq(kind.to_owned())).with(Contact::VALUE.is_in(values))
    };
    let emails = people.iter().filter_map(|person| person.email.clone()).collect();
    let phones = people.iter().filter_map(|person| person.phone.clone()).collect();
    let either = Cond::any().with(values(EMAIL, emails)).with(values(PHONE, phones));
    transaction.find::<Contact>().filter(either).all().await
}

fn cells(row: &Customer, group: String, labels: &str) -> [String; 13] {
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    [
        row.id.to_string(),
        row.name.clone(),
        text(&row.email),
        text(&row.phone),
        row.birth_date.map(|date| date.format("%Y-%m-%d")).unwrap_or_default(),
        text(&row.gender),
        text(&row.locale),
        row.status.clone(),
        group,
        labels.to_owned(),
        row.source.clone(),
        text(&row.source_note),
        row.created_at.to_rfc3339(),
    ]
}

fn unreadable(problem: Problem) -> Error {
    let problem = match problem {
        Problem::OpenQuote(line) => {
            FieldError::new(format!("lines.{line}"), "quote", "opens a quote that is never closed")
        }
        Problem::Columns => FieldError::new(
            "lines.1",
            "columns",
            "must name the columns: `name`, and any of `email`, `phone`, `birth_date`, `gender`, `locale`, each once",
        ),
        Problem::TooManyCells(line) => FieldError::new(
            format!("lines.{line}"),
            "columns",
            "has more cells than the first line has columns",
        ),
        Problem::TooManyRows => {
            FieldError::new("csv", "too_long", "must hold at most {max} customers")
                .with_param("max", FILE_ROWS_MAX)
        }
    };
    Error::validation(vec![problem])
}

/// Thử lại mãi vẫn đụng người khác đang ghi đúng những email, số này.
fn busy(error: Error) -> Error {
    if !is_unique_violation(&error) {
        return error;
    }
    Error::conflict(
        "customers.import_conflict",
        "Others are adding or changing the same people right now. Send the file again: people already added are left out.",
    )
}

fn too_large() -> Error {
    Error::conflict(
        "customers.export_too_large",
        "There are too many customers for one file (at most {max}). Export them in parts with `from` and `to`.",
    )
    .with_param("max", ROWS_MAX)
}
