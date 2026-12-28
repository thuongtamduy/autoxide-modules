//! Nhập số dư mang sang từ hệ thống khác, ngay trong request như nhập khách (`crate::files`): file có email, số điện thoại nên máy chủ không giữ bản nào.
//!
//! Mọi điều biết trước được thì kiểm xong mới ghi: file có chỗ sai thì chưa ai được cộng điểm. Ghi theo lô, mỗi lô một transaction ngắn, vì khoá hai nghìn khách trong một transaction là chặn
//! họ mua hàng suốt lúc đó. Khách nào vừa đổi giữa lúc kiểm và lúc ghi (bị xoá, vừa rời…) thì chỉ người đó không được cộng, và câu trả lời nêu tên dòng của họ. Khoá của file nằm ở từng dòng sổ,
//! nên gửi lại file không cộng cho ai hai lần.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use modules_common::caller;
use modules_common::csv::{Problem, Table};
use uuid::Uuid;

use super::book::Note;
use super::entity::{Entry, Member, kind};
use super::joining::{Newcomer, adult_on};
use super::law;
use super::members::{checked_key, no_program, not_a_member};
use super::program::rules_on;
use crate::contacts::{EMAIL, PHONE};
use crate::entity::{Contact, Customer, Merged, source};
use crate::law::today;
use crate::permissions::{CUSTOMERS_WRITE, LOYALTY_ADJUST};
use crate::scope;
use crate::service::{CustomerService, lock_for_write};
use crate::text::{self, Exact, finish};

/// Số dòng tối đa của một file nhập.
pub(crate) const ROWS_MAX: usize = 2_000;
const ERRORS_MAX: usize = 100;
// Test chạy với lô nhỏ, để phần nhiều lô được chạy thật.
const CHUNK: usize = if cfg!(test) { 2 } else { 50 };
/// Số khách tra mỗi câu truy vấn.
const LOOKED: usize = if cfg!(test) { 2 } else { 500 };
/// Số điểm tối đa của một dòng.
const POINTS_MAX: i64 = 100_000_000;
const COLUMNS: [&str; 2] = ["customer", "points"];

/// Người được cho tham gia theo file: không có ngày sinh hay số giấy tờ, trang quản trị nhắc bổ sung sau.
const NEWCOMER: Newcomer = Newcomer {
    via: source::IMPORT,
    sure: false,
    birth_date: None,
    vouched: true,
    identity: None,
    needs_identity: false,
};

/// Một file số dư, chưa kiểm.
#[derive(Clone)]
pub(crate) struct BalancesInput {
    pub csv: String,
    /// Tên của file, để gửi lại không cộng hai lần.
    pub key: String,
    pub note: String,
    /// Khách chưa tham gia thì cho tham gia luôn.
    pub enrol: bool,
    /// Người nhập đã xác nhận: ai được cho tham gia cũng đủ tuổi.
    pub ages_checked: bool,
    pub dry_run: bool,
}

text::hides_personal_data!(BalancesInput, key, enrol, ages_checked, dry_run);

/// Một dòng không cộng được vì khách vừa đổi sau khi file đã kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Missed {
    pub line: usize,
    pub customer_id: Uuid,
    pub code: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BalancesOutcome {
    /// Khách vừa được cộng điểm.
    pub added: usize,
    /// Khách đã nhận điểm của chính file này từ trước.
    pub known: usize,
    pub points: i64,
    pub missed: Vec<Missed>,
}

/// Một dòng đã kiểm.
#[derive(Debug, Clone, Copy)]
struct Wanted {
    id: Uuid,
    points: i64,
    line: usize,
}

/// Khách được nêu trong file: ID, email, hay số điện thoại gõ trọn.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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

/// Khách mà file nêu tên.
struct Holders {
    /// Email, số điện thoại → (khách, tự họ gõ mà chưa ai kiểm).
    contacts: HashMap<Named, (Uuid, bool)>,
    /// Khách người gọi điều chỉnh được → nút của họ.
    seen: HashMap<Uuid, Uuid>,
}

impl CustomerService {
    /// Cộng số dư mang sang từ hệ thống khác; mỗi khách một dòng mỗi file.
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
        let rules = rules_on(&read, today()).await?.ok_or_else(no_program)?;
        let who = |raw: Option<String>| raw.as_deref().and_then(named);
        let asked = table.rows().filter_map(|row| who(row.cell("customer"))).collect();
        let holders = self.holders(tenant, principal, asked).await?;
        let mut wanted: BTreeMap<Uuid, Wanted> = BTreeMap::new();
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
            let found = match who(row.cell("customer")) {
                Some(Named::Id(id)) => Some((id, false)),
                Some(contact) => holders.contacts.get(&contact).copied(),
                None => None,
            };
            let Some((id, typed)) = found.filter(|(id, _)| holders.seen.contains_key(id)) else {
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
            let one = Wanted { id, points: points.unwrap_or_default(), line: row.number() };
            if wanted.insert(id, one).is_some() {
                problems.push(FieldError::new(
                    field("customer"),
                    "repeated",
                    "is also on an earlier line",
                ));
            }
        }
        let wanted: Vec<Wanted> = wanted.into_values().collect();
        let import_key = format!("import:{key}");
        // Khách chưa tham gia, trừ người đã nhận điểm của chính file này (rồi rời).
        let mut joining: Vec<Wanted> = Vec::new();
        for some in wanted.chunks(LOOKED) {
            let ids = || some.iter().map(|one| one.id);
            let find = read.find::<Member>().filter(Member::CUSTOMER_ID.is_in(ids()));
            let find = find.filter(Member::LEFT_AT.is_null()).select((Member::CUSTOMER_ID,));
            let members: BTreeSet<Uuid> = find.all().await?.into_iter().map(|(id,)| id).collect();
            let find = read.find::<Entry>().filter(Entry::CUSTOMER_ID.is_in(ids()));
            let find = find.filter(Entry::REQUEST_KEY.eq(Some(import_key.clone())));
            let known = find.select((Entry::CUSTOMER_ID, Entry::POINTS)).all().await?;
            // Hồ sơ khác gộp vào thì một người có thể có hai dòng sổ của cùng file.
            let mut got: HashMap<Uuid, Vec<i64>> = HashMap::new();
            for (id, points) in known {
                got.entry(id).or_default().push(points);
            }
            // Người có hồ sơ gộp vào: dòng sổ có thể của hồ sơ kia. Lúc ghi mới xét (`received`), và chỉ dòng của họ bị nêu ra.
            let merged = read.find::<Merged>().filter(Merged::CUSTOMER_ID.is_in(ids()));
            let merged = merged.select((Merged::CUSTOMER_ID,)).all().await?;
            let merged: BTreeSet<Uuid> = merged.into_iter().map(|(id,)| id).collect();
            for one in some {
                match got.get(&one.id).map(Vec::as_slice) {
                    Some(got @ [points, ..])
                        if !got.contains(&one.points) && !merged.contains(&one.id) =>
                    {
                        let problem = FieldError::new(
                            format!("lines.{}.points", one.line),
                            "changed",
                            "is not the {points} this customer already got from the file of this name: send the lines that were not added yet under a new `key`",
                        );
                        problems.push(problem.with_param("points", *points));
                    }
                    None if !members.contains(&one.id) => joining.push(*one),
                    _ => {}
                }
            }
        }
        if !input.enrol {
            problems.extend(joining.iter().map(|one| {
                FieldError::new(
                    format!("lines.{}.customer", one.line),
                    "not_a_member",
                    "does not take part in the programme: send `enrol` when they agreed to",
                )
            }));
        }
        if input.enrol && !joining.is_empty() && !input.ages_checked {
            let problem = FieldError::new(
                "ages_checked",
                "required",
                "must be `true` to let customers join: you made sure that none of them is under {age}",
            );
            problems.push(problem.with_param("age", law::age(law::CHILD, today())?));
        }
        if input.enrol {
            // `join` cũng từ chối người chưa đủ tuổi, nhưng lúc đó các lô trước đã được cộng.
            let age = law::age(law::CHILD, today())?;
            for some in joining.chunks(LOOKED) {
                let find = read.find::<Customer>();
                let find = find.filter(Customer::ID.is_in(some.iter().map(|one| one.id)));
                let find = find.select((Customer::ID, Customer::BIRTH_DATE));
                let born: HashMap<Uuid, Option<Date>> = find.all().await?.into_iter().collect();
                for one in some {
                    let Some(born) = born.get(&one.id).copied().flatten() else { continue };
                    if adult_on(born, today(), false)
                        .is_err_and(|no| no.kind() == ErrorKind::Validation)
                    {
                        let field = format!("lines.{}.customer", one.line);
                        let problem = FieldError::new(
                            field,
                            "child",
                            "is under {age} by the date of birth of the profile, so may not join",
                        );
                        problems.push(problem.with_param("age", age));
                    }
                }
            }
        }
        problems.truncate(ERRORS_MAX);
        finish(problems)?;
        // Chương trình đã ngừng thì không nhận người mới: nói trước khi cộng cho bất cứ ai.
        if !joining.is_empty() && !rules.open_on(today()) {
            return Err(no_program());
        }
        // Trong một transaction ghi: phép kiểm này khoá nút đơn vị. Nó không đổi gì nên bỏ đi.
        let transaction = tenant.db().begin_write().await?;
        for (right, people) in [(&LOYALTY_ADJUST, &wanted), (&CUSTOMERS_WRITE, &joining)] {
            let unit_of = |one: &Wanted| Some((*holders.seen.get(&one.id)?, one.id));
            for (unit, id) in people.iter().filter_map(unit_of).collect::<BTreeMap<_, _>>() {
                scope::write(principal, &transaction, right, unit, || not_a_member(id)).await?;
            }
        }
        transaction.rollback().await?;
        let about =
            &Note { order_id: None, reason: None, note: Some(note), request_key: Some(import_key) };
        let mut outcome = BalancesOutcome::default();
        for some in wanted.chunks(CHUNK) {
            match self.add_balances(tenant, principal, some, about, input).await {
                Ok(done) => outcome.add(done),
                Err(error) if of_one_customer(&error) => {
                    // Có người vừa đổi: làm lại từng người, để chỉ người đó không được cộng.
                    for one in some {
                        let one_by_one = std::slice::from_ref(one);
                        match self.add_balances(tenant, principal, one_by_one, about, input).await {
                            Ok(done) => outcome.add(done),
                            Err(error) if of_one_customer(&error) => outcome.missed.push(Missed {
                                line: one.line,
                                customer_id: one.id,
                                code: error.code().to_owned(),
                            }),
                            Err(error) => return Err(error),
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(outcome)
    }

    /// Tra một lượt mọi khách mà file nêu tên.
    async fn holders(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        asked: Vec<Named>,
    ) -> Result<Holders, Error> {
        let read = tenant.db().read_latest();
        let (mut ids, mut typed) = (BTreeSet::new(), Vec::new());
        for one in asked {
            match one {
                Named::Id(id) => {
                    ids.insert(id);
                }
                Named::Contact(_, value) => typed.push(value),
            }
        }
        let mut contacts = HashMap::new();
        for values in typed.chunks(LOOKED) {
            let find = read.find::<Contact>().filter(Contact::VALUE.is_in(values.to_vec()));
            for row in find.all().await? {
                let kind = if row.kind == EMAIL { EMAIL } else { PHONE };
                ids.insert(row.customer_id);
                contacts.insert(Named::Contact(kind, row.value), (row.customer_id, row.self_typed));
            }
        }
        let mut seen = HashMap::new();
        for ids in ids.into_iter().collect::<Vec<_>>().chunks(LOOKED) {
            let find = read.find::<Customer>().filter(Customer::ID.is_in(ids.to_vec()));
            let find = find.filter(scope::within(principal, &LOYALTY_ADJUST, Customer::ORG_ID)?);
            seen.extend(find.select((Customer::ID, Customer::ORG_ID)).all().await?);
        }
        Ok(Holders { contacts, seen })
    }

    /// Một lô, một transaction: cộng cho mọi người trong lô, hay không cho ai.
    async fn add_balances(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        some: &[Wanted],
        about: &Note,
        input: &BalancesInput,
    ) -> Result<BalancesOutcome, Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let mut outcome = BalancesOutcome::default();
            let actor = Actor::from(principal);
            // Theo ID (danh sách đã xếp): hai file có chung người thì chờ nhau chứ không kẹt.
            for Wanted { id, points, .. } in some {
                let right = &LOYALTY_ADJUST;
                let customer = lock_for_write(&transaction, principal, right, *id, None).await?;
                let key = about.request_key.as_deref().unwrap_or_default();
                if received(&transaction, *id, *points, key).await? {
                    outcome.known += 1;
                    continue;
                }
                if input.enrol {
                    // Cho tham gia là việc của quyền sửa khách.
                    let write = &CUSTOMERS_WRITE;
                    let hidden = || not_a_member(*id);
                    scope::write(principal, &transaction, write, customer.org_id, hidden).await?;
                    self.join(&transaction, tenant, &actor, &customer, &NEWCOMER).await?;
                }
                let kind = kind::IMPORT;
                self.move_points(&transaction, tenant, &actor, &customer, kind, *points, about)
                    .await?;
                outcome.added += 1;
                outcome.points += points;
            }
            if input.dry_run {
                transaction.rollback().await?;
            } else {
                transaction.commit().await?;
            }
            Ok(outcome)
        };
        tenant.db().write_with_retry(attempt).await
    }
}

impl BalancesOutcome {
    fn add(&mut self, done: BalancesOutcome) {
        self.added += done.added;
        self.known += done.known;
        self.points += done.points;
        self.missed.extend(done.missed);
    }
}

/// Khách `id` đã nhận dòng này của file chưa. Hồ sơ của một dòng khác gộp vào họ (giữa hai lô, hay trước khi gửi lại file) thì dòng sổ của nó theo sang, mang cùng khoá: coi đó là
/// của họ thì họ mất điểm mà câu trả lời vẫn nói "đã có". Mỗi hồ sơ gộp vào SAU khi dòng được ghi mang theo tối đa một dòng, nên nhiều dòng hơn số hồ sơ đó thì chắc có dòng của
/// chính họ. Không chắc thì nói ra, để người nhập xem lại sổ.
pub(crate) async fn received(
    transaction: &TenantTx,
    id: Uuid,
    points: i64,
    key: &str,
) -> Result<bool, Error> {
    let find = transaction.find::<Entry>().filter(Entry::CUSTOMER_ID.eq(id));
    let known = find.filter(Entry::REQUEST_KEY.eq(Some(key.to_owned()))).all().await?;
    let Some(first) = known.iter().map(|entry| entry.created_at).min() else { return Ok(false) };
    let merged = transaction.find::<Merged>().filter(Merged::CUSTOMER_ID.eq(id));
    let merged = merged.filter(Merged::MERGED_AT.gte(first)).count().await?;
    let own = usize::try_from(merged).is_ok_and(|merged| known.len() > merged);
    if own && known.iter().any(|entry| entry.points == points) {
        return Ok(true);
    }
    Err(Error::conflict(
        "customers.balance_unclear",
        "The record of another line of this file was merged into this customer, or a file of the \
         same name gave them other points. Look at their points, then add what is missing by hand.",
    ))
}

/// Lỗi vì chính khách đó hay nút của họ vừa đổi (kể cả ngày sinh vừa sửa thành chưa đủ tuổi), không phải vì máy chủ hỏng.
fn of_one_customer(error: &Error) -> bool {
    let theirs =
        [ErrorKind::NotFound, ErrorKind::Conflict, ErrorKind::Forbidden, ErrorKind::Validation];
    theirs.contains(&error.kind())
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
