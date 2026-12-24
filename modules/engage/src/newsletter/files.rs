//! File CSV của một danh sách bản tin.
//!
//! - **Xuất:** mỗi đăng ký một dòng, kèm bằng chứng đồng ý (họ đọc chữ nào, ở đâu, lúc nào). Dựng ngay trong request và KHÔNG giữ lại bản nào trên
//!   máy chủ: file nằm chờ là thêm một chỗ phải xoá khi người đăng ký đòi xoá dữ liệu. Đọc theo lô, nhưng câu trả lời phải nằm đủ trong bộ
//!   nhớ (core chỉ gửi luồng được ở hạng `unstable`, `docs/CORE-REQUESTS.md`) nên trần để thấp; quá [`ROWS_MAX`] dòng hay [`BYTES_MAX`]
//!   thì từ chối và nhắc chia theo ngày, thay vì lặng lẽ cắt bớt.
//! - **Nhập:** đúng đường của `import_subscribers` (bằng chứng đồng ý bắt buộc, bỏ qua người đã từ chối), chỉ khác cách đọc người. Có dòng sai thì
//!   chưa ghi ai. File lớn ghi từng [`IMPORT_MAX`] người một transaction; đứt giữa chừng thì gửi lại cả file: ai có rồi thì bỏ qua.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::csv::{self, Problem, Table};
use uuid::Uuid;

use super::consent::{CONFIRMED, IMPORTED};
use super::entity::{Consent, List, PENDING, SUBSCRIBED, Subscriber, Subscription, UNSUBSCRIBED};
use super::rules::{finish, list_not_found};
use super::scope;
use super::service::NewsletterService;
use super::subscribers::{IMPORT_MAX, ImportOutcome, ImportedPerson, Proof, checked_people};
use crate::permissions::{NEWSLETTER_EXPORT, NEWSLETTER_MANAGE};

const ROWS_MAX: i64 = 20_000;
const BYTES_MAX: usize = 8 * 1024 * 1024;
const BATCH: u64 = 500;
/// Số người tối đa trong một file nhập.
pub(crate) const FILE_ROWS_MAX: usize = 5_000;

const EXPORT_COLUMNS: [&str; 12] = [
    "email",
    "name",
    "locale",
    "status",
    "subscribed_at",
    "consent_text",
    "consent_version",
    "consent_source",
    "consented_at",
    "confirmed_at",
    "unsubscribed_at",
    "subscription_id",
];
/// Cột file nhập nhận. Cột khác của file xuất bị từ chối chứ không lờ đi: người nhập tưởng bằng chứng trong file được giữ thì sai.
const IMPORT_COLUMNS: [&str; 3] = ["email", "name", "locale"];

/// Đăng ký nào vào file.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExportFilter {
    pub status: Option<String>,
    /// Đăng ký từ lúc này (kể cả).
    pub from: Option<Timestamp>,
    /// Đăng ký trước lúc này (không kể).
    pub to: Option<Timestamp>,
}

/// Một file nhập, chưa kiểm.
#[derive(Debug)]
pub(crate) struct ImportFile {
    pub csv: String,
    pub consent_source: String,
    pub consent_text: String,
    pub consented_at: Timestamp,
    pub dry_run: bool,
}

impl NewsletterService {
    /// File CSV các đăng ký của danh sách `list_id` (cũ trước), và khoá của danh sách để đặt tên file.
    pub(crate) async fn export_subscribers(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        list_id: Uuid,
        filter: &ExportFilter,
    ) -> Result<(String, Vec<u8>), Error> {
        let read = tenant.db().read_latest();
        let list = read.find::<List>().filter(List::ID.eq(list_id)).one().await?;
        let missing = || list_not_found(list_id);
        let list = list.ok_or_else(missing)?;
        scope::read_with(&read, principal, &NEWSLETTER_EXPORT, list.org_id, missing).await?;
        if let Some(status) = &filter.status
            && ![PENDING, SUBSCRIBED, UNSUBSCRIBED].contains(&status.as_str())
        {
            finish(vec![FieldError::new(
                "status",
                "choice",
                "must be `pending`, `subscribed` or `unsubscribed`",
            )])?;
        }
        let wanted = || {
            let mut wanted = Cond::all().with(Subscription::LIST_ID.eq(list_id));
            if let Some(status) = &filter.status {
                wanted = wanted.with(Subscription::STATUS.eq(status.clone()));
            }
            if let Some(from) = filter.from {
                wanted = wanted.with(Subscription::CREATED_AT.gte(from));
            }
            if let Some(to) = filter.to {
                wanted = wanted.with(Subscription::CREATED_AT.lt(to));
            }
            wanted
        };
        if read.find::<Subscription>().filter(wanted()).count().await? > ROWS_MAX {
            return Err(too_large());
        }
        // Ghi nhật ký TRƯỚC khi đọc: xuất hỏng giữa chừng thì thừa một dòng nhật ký, không bao giờ thiếu.
        self.note_read(tenant, principal, "engage.newsletter_export", &[list_id]).await?;
        let mut file = csv::start(&EXPORT_COLUMNS);
        let mut after = Uuid::nil();
        loop {
            let rows = read
                .find::<Subscription>()
                .filter(wanted())
                .filter(Subscription::ID.gt(after))
                .order_asc(Subscription::ID)
                .limit(BATCH)
                .all()
                .await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            let people = rows.iter().map(|row| row.subscriber_id);
            let people = read.find::<Subscriber>().filter(Subscriber::ID.is_in(people));
            let people: HashMap<Uuid, Subscriber> =
                people.all().await?.into_iter().map(|person| (person.id, person)).collect();
            // Lời đồng ý mới nhất của từng đăng ký: xếp cũ trước nên dòng sau đè dòng trước.
            let agreed = read
                .find::<Consent>()
                .filter(Consent::SUBSCRIPTION_ID.is_in(rows.iter().map(|row| row.id)))
                .filter(Consent::ACTION.is_in([CONFIRMED.to_owned(), IMPORTED.to_owned()]))
                .order_asc(Consent::AT)
                .order_asc(Consent::ID);
            let agreed: HashMap<Uuid, Consent> =
                agreed.all().await?.into_iter().map(|row| (row.subscription_id, row)).collect();
            for row in &rows {
                // Người vừa bị xoá giữa hai câu đọc: không đưa ra nữa.
                let Some(person) = people.get(&row.subscriber_id) else { continue };
                csv::line(&mut file, &cells(row, person, agreed.get(&row.id)));
                if file.len() > BYTES_MAX {
                    return Err(too_large());
                }
            }
        }
        Ok((list.key, file.into_bytes()))
    }

    /// Nhập người đã đồng ý ở nơi khác từ một file CSV. `dry_run`: chỉ tính.
    pub(crate) async fn import_subscriber_file(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        list_id: Uuid,
        input: ImportFile,
    ) -> Result<ImportOutcome, Error> {
        principal.may_attempt(&NEWSLETTER_MANAGE)?;
        self.may_import(tenant).await?;
        let ImportFile { csv, consent_source, consent_text, consented_at, dry_run } = input;
        let mut problems = Vec::new();
        let proof = Proof::check(&consent_source, &consent_text, consented_at, &mut problems);
        let table = Table::read(&csv, &IMPORT_COLUMNS, &IMPORT_COLUMNS[..1], FILE_ROWS_MAX)
            .map_err(unreadable)?;
        if table.is_empty() {
            problems.push(FieldError::new("csv", "empty", "has no line below the column names"));
        }
        let rows: Vec<(String, ImportedPerson)> = table
            .rows()
            .map(|row| {
                let person = ImportedPerson {
                    email: row.cell("email").unwrap_or_default(),
                    name: row.cell("name"),
                    locale: row.cell("locale"),
                };
                (format!("lines.{}", row.number()), person)
            })
            .collect();
        let rows = rows.iter().map(|(field, person)| (field.clone(), person));
        let people = checked_people(rows, &mut problems);
        finish(problems)?;
        let mut total = ImportOutcome::default();
        let mut people = people.into_iter().peekable();
        while people.peek().is_some() {
            let chunk = people.by_ref().take(IMPORT_MAX).collect();
            let done =
                self.add_subscribers(tenant, principal, list_id, &proof, chunk, dry_run).await?;
            total.added += done.added;
            total.already_subscribed += done.already_subscribed;
            total.refused += done.refused;
        }
        Ok(total)
    }
}

fn cells(row: &Subscription, person: &Subscriber, agreed: Option<&Consent>) -> [String; 12] {
    let text = |value: Option<&String>| value.cloned().unwrap_or_default();
    let at = |value: Option<Timestamp>| value.map(|at| at.to_rfc3339()).unwrap_or_default();
    let version = agreed.and_then(|agreed| agreed.consent_version);
    [
        person.email.clone(),
        text(person.name.as_ref()),
        person.locale.clone(),
        row.status.clone(),
        row.created_at.to_rfc3339(),
        text(agreed.and_then(|agreed| agreed.consent_text.as_ref())),
        version.map(|version| version.to_string()).unwrap_or_default(),
        text(agreed.and_then(|agreed| agreed.source.as_ref())),
        at(agreed.map(|agreed| agreed.requested_at)),
        at(row.confirmed_at),
        at(row.unsubscribed_at),
        row.id.to_string(),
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
            "must name the columns: `email`, and any of `name`, `locale`, each once",
        ),
        Problem::TooManyCells(line) => FieldError::new(
            format!("lines.{line}"),
            "columns",
            "has more cells than the first line has columns",
        ),
        Problem::TooManyRows => FieldError::new("csv", "length", "must hold 1 to {max} people")
            .with_param("max", FILE_ROWS_MAX),
    };
    Error::validation(vec![problem])
}

fn too_large() -> Error {
    Error::conflict(
        "engage.newsletter_export_too_large",
        "There are too many subscriptions for one file (at most {max}). Export them in parts with `from` and `to`.",
    )
    .with_param("max", ROWS_MAX)
}
