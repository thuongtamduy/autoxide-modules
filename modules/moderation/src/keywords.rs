//! Từ khoá: của cửa hàng (thêm, sửa, xoá, nhập / xuất file) và bộ mặc định (tắt, bật). Chung cả khách, không theo nút: sửa cần
//! `moderation.manage` ở nút gốc.
//!
//! Mỗi thay đổi tăng `moderation_state.revision` và lập một lượt quét lại (`rescan.rs`): thêm từ thì hàng cũ cũng được xét, bớt từ thì mục
//! thừa tự đóng.
//!
//! **Trần** ([`KEYWORDS_MAX`] từ, mỗi từ [`PHRASE_MAX`] ký tự và [`WORDS_MAX`] tiếng, [`EXCEPT_MAX`] cụm loại trừ) và không nhận biểu thức chính
//! quy: từ khoá không làm máy quá tải được (`matcher.rs`).

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Event};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::csv::{self, Problem, Table};
use modules_common::scope::{self, target};
use uuid::Uuid;

use crate::entity::{KeywordRow, State, SwitchedOff};
use crate::events::{
    DefaultSnapshot, DefaultSwitched, ImportSnapshot, KeywordChanged, KeywordSnapshot,
    KeywordsImported,
};
use crate::ids;
use crate::matcher::{WORDS_MAX, key, word_count};
use crate::pack::pack;
use crate::permissions::{MODERATION_MANAGE, MODERATION_READ};
use crate::rescan::{self, Reason};
use crate::service::ModerationService;

pub(crate) const KEYWORDS_MAX: usize = 500;
const PHRASE_MAX: usize = 80;
/// Sau khi bỏ dấu và đổi chữ kiểu thành chữ thường: một ký tự có thể thành nhiều.
const KEY_MAX: usize = 160;
const EXCEPT_MAX: usize = 20;
/// Dấu được có giữa từ khoá, ngoài chữ, số và dấu cách.
const MARKS: [char; 6] = ['-', '.', '/', '&', '\'', '’'];
const COLUMNS: [&str; 5] = ["phrase", "group", "accents", "except", "enabled"];

/// Phần sửa được của một từ khoá, chưa kiểm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct KeywordInput {
    pub group: Option<String>,
    pub match_accents: bool,
    pub except: Vec<String>,
    pub enabled: bool,
}

/// Kết quả đọc file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Imported {
    pub added: i64,
    pub changed: i64,
    pub unchanged: i64,
}

/// Bộ mặc định và những mã đã tắt.
pub(crate) struct Defaults {
    pub pack: &'static crate::pack::Pack,
    pub off: std::collections::HashSet<String>,
    /// `phrase_key` của từ khoá cửa hàng tự khai, đang bật hay tắt: chúng thay từ có sẵn cùng chữ.
    pub own: std::collections::HashSet<String>,
}

impl KeywordRow {
    pub(crate) fn except(&self) -> Result<Vec<String>, Error> {
        serde_json::from_str(&self.except_phrases).map_err(Error::internal)
    }

    fn snapshot(&self) -> Result<KeywordSnapshot, Error> {
        Ok(KeywordSnapshot {
            phrase: self.phrase.clone(),
            group: self.group_code.clone(),
            match_accents: self.match_accents,
            except: self.except()?,
            enabled: self.enabled,
        })
    }
}

/// Từ khoá đã kiểm.
struct Checked {
    phrase: String,
    phrase_key: String,
    input: KeywordInput,
}

/// Một cụm chữ: bỏ khoảng trắng thừa; lỗi vào `problems` dưới tên trường `field`.
fn phrase(field: &str, text: &str, problems: &mut Vec<FieldError>) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let length = text.chars().count();
    if length > PHRASE_MAX || key(&text).chars().count() > KEY_MAX {
        problems.push(
            FieldError::new(field, "length", "must be at most {phrase_max} characters")
                .with_param("phrase_max", PHRASE_MAX),
        );
        return text;
    }
    let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mark = |c: char| ('\u{300}'..='\u{36f}').contains(&c);
    let allowed = |c: char| c.is_alphanumeric() || c == ' ' || mark(c) || MARKS.contains(&c);
    let last = text.chars().rev().find(|c| !mark(*c));
    if !letter(text.chars().next()) || !letter(last) || !text.chars().all(allowed) {
        problems.push(FieldError::new(
            field,
            "characters",
            "must start and end with a letter or digit, with only letters, digits, spaces and - . / & ' between",
        ));
        return text;
    }
    // Một chữ cái thì khớp gần như mọi đoạn.
    if key(&text).chars().count() < 2 {
        problems.push(FieldError::new(field, "length", "must have at least 2 letters or digits"));
    }
    if word_count(&text) > WORDS_MAX {
        problems.push(
            FieldError::new(field, "words", "must have at most {words_max} words")
                .with_param("words_max", WORDS_MAX),
        );
    }
    text
}

/// Kiểm một từ khoá; `prefix` đứng trước tên trường trong lỗi (`lines.3.` khi đọc file).
fn check(
    prefix: &str,
    typed: &str,
    input: KeywordInput,
    problems: &mut Vec<FieldError>,
) -> Result<Checked, Error> {
    let name = |field: &str| format!("{prefix}{field}");
    let typed = phrase(&name("phrase"), typed, problems);
    let phrase_key = key(&typed);
    if input.except.len() > EXCEPT_MAX {
        problems.push(
            FieldError::new(name("except"), "length", "must have at most {except_max} entries")
                .with_param("except_max", EXCEPT_MAX),
        );
    }
    let mut except: Vec<String> = Vec::new();
    for text in input.except.iter().take(EXCEPT_MAX) {
        let before = problems.len();
        let text = phrase(&name("except"), text, problems);
        // Cụm không chứa từ khoá thì không bao giờ loại trừ được gì: người gõ hiểu nhầm, nói ngay.
        if problems.len() == before
            && !format!(" {} ", key(&text)).contains(&format!(" {phrase_key} "))
        {
            problems.push(FieldError::new(
                name("except"),
                "keyword",
                "must contain the keyword itself, with the words around it",
            ));
        }
        if !except.contains(&text) {
            except.push(text);
        }
    }
    let group = input.group.map(|code| code.trim().to_owned()).filter(|code| !code.is_empty());
    if let Some(code) = &group
        && pack()?.group(code).is_none()
    {
        problems.push(FieldError::new(
            name("group"),
            "choice",
            "must be the code of a group of default keywords",
        ));
    }
    Ok(Checked { phrase: typed, phrase_key, input: KeywordInput { group, except, ..input } })
}

fn refuse(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("moderation.keyword_not_found", "There is no keyword `{id}`.")
        .with_param("id", id)
}

fn full() -> Error {
    Error::conflict(
        "moderation.keywords_full",
        "There can be at most {keywords_max} keywords; delete some first.",
    )
    .with_param("keywords_max", KEYWORDS_MAX)
}

fn json(except: &[String]) -> Result<String, Error> {
    serde_json::to_string(except).map_err(Error::internal)
}

fn row(tenant: &TenantContext, checked: Checked, now: Timestamp) -> Result<KeywordRow, Error> {
    Ok(KeywordRow {
        id: ids::of("moderation_keyword", &checked.phrase_key),
        tenant_id: TenantKey::new(tenant.id()),
        except_phrases: json(&checked.input.except)?,
        phrase: checked.phrase,
        phrase_key: checked.phrase_key,
        group_code: checked.input.group,
        match_accents: checked.input.match_accents,
        enabled: checked.input.enabled,
        created_at: now,
        updated_at: now,
    })
}

impl ModerationService {
    pub(crate) async fn list_keywords(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<KeywordRow>, Error> {
        let read = tenant.db().read();
        principal.require_at(&read, &MODERATION_READ, target(scope::root(tenant))).await?;
        let find = read.find::<KeywordRow>();
        let of = |row: &KeywordRow| row.phrase_key.clone();
        find.page_by(KeywordRow::PHRASE_KEY, of, KeywordRow::ID, page).await
    }

    pub(crate) async fn create_keyword(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        phrase: &str,
        input: KeywordInput,
    ) -> Result<KeywordRow, Error> {
        let mut problems = Vec::new();
        let checked = check("", phrase, input, &mut problems)?;
        refuse(problems)?;
        let row = row(tenant, checked, Timestamp::now())?;
        let (transaction, state) = self.manage(tenant, principal).await?;
        if count(&transaction).await? >= KEYWORDS_MAX {
            return Err(full());
        }
        let insert = transaction.insert(row.clone());
        if insert
            .on_conflict_do_nothing([KeywordRow::TENANT_ID.key(), KeywordRow::ID.key()])
            .exec()
            .await?
            == 0
        {
            return Err(Error::conflict(
                "moderation.keyword_exists",
                "The keyword `{phrase}` is there already (case and accents do not count).",
            )
            .with_param("phrase", &row.phrase));
        }
        let change = KeywordChanged(Change::created(row.snapshot()?));
        self.changed(transaction, tenant, principal, &state, Some(row.id), &change).await?;
        Ok(row)
    }

    /// Thay mọi phần sửa được; chữ của từ khoá thì không đổi được (đổi chữ là một từ khoá khác).
    pub(crate) async fn update_keyword(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: KeywordInput,
        expected: Option<Timestamp>,
    ) -> Result<KeywordRow, Error> {
        let (transaction, state) = self.manage(tenant, principal).await?;
        let before = one(&transaction, id, expected).await?;
        let mut problems = Vec::new();
        let checked = check("", &before.phrase, input, &mut problems)?;
        refuse(problems)?;
        let after = write(&transaction, &before, &checked.input).await?;
        let Some(after) = after else {
            transaction.rollback().await?;
            return Ok(before);
        };
        let change = KeywordChanged(Change::updated(before.snapshot()?, after.snapshot()?));
        self.changed(transaction, tenant, principal, &state, Some(id), &change).await?;
        Ok(after)
    }

    pub(crate) async fn delete_keyword(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let (transaction, state) = self.manage(tenant, principal).await?;
        let before = one(&transaction, id, expected).await?;
        transaction.delete::<KeywordRow>().filter(KeywordRow::ID.eq(id)).exec().await?;
        let change = KeywordChanged(Change::deleted(before.snapshot()?));
        self.changed(transaction, tenant, principal, &state, Some(id), &change).await
    }

    pub(crate) async fn defaults(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Defaults, Error> {
        let read = tenant.db().read();
        principal.require_at(&read, &MODERATION_READ, target(scope::root(tenant))).await?;
        let latest = tenant.db().read_latest();
        let off = latest.find::<SwitchedOff>().all().await?;
        let own = latest.find::<KeywordRow>().select((KeywordRow::PHRASE_KEY,)).all().await?;
        Ok(Defaults {
            pack: pack()?,
            off: off.into_iter().map(|row| row.code).collect(),
            own: own.into_iter().map(|(key,)| key).collect(),
        })
    }

    /// Tắt hay bật một từ, một nhóm của bộ mặc định.
    pub(crate) async fn switch_default(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        code: &str,
        enabled: bool,
    ) -> Result<(), Error> {
        let (transaction, state) = self.manage(tenant, principal).await?;
        if !pack()?.knows(code) {
            return Err(Error::not_found(
                "moderation.default_not_found",
                "There is no default keyword or group `{code}`.",
            )
            .with_param("code", code));
        }
        let changed = if enabled {
            let delete = transaction.delete::<SwitchedOff>();
            delete.filter(SwitchedOff::CODE.eq(code.to_owned())).exec().await?
        } else {
            let row = SwitchedOff {
                id: ids::of("moderation_switch", code),
                tenant_id: TenantKey::new(tenant.id()),
                code: code.to_owned(),
                created_at: Timestamp::now(),
            };
            let target = [SwitchedOff::TENANT_ID.key(), SwitchedOff::ID.key()];
            transaction.insert(row).on_conflict_do_nothing(target).exec().await?
        };
        if changed == 0 {
            return transaction.rollback().await;
        }
        let side = |enabled| DefaultSnapshot { code: code.to_owned(), enabled };
        let change = DefaultSwitched(Change::updated(side(!enabled), side(enabled)));
        self.changed(transaction, tenant, principal, &state, None, &change).await
    }

    /// Mọi từ khoá của cửa hàng thành một file CSV mà [`import_keywords`](Self::import_keywords) đọc lại được.
    pub(crate) async fn export_keywords(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<String, Error> {
        let read = tenant.db().read_latest();
        principal.require_at(&read, &MODERATION_READ, target(scope::root(tenant))).await?;
        let rows = read.find::<KeywordRow>().order_asc(KeywordRow::PHRASE_KEY).all().await?;
        let mut file = csv::start(&COLUMNS);
        for row in rows {
            let except = row.except()?.join("|");
            let group = row.group_code.as_deref().unwrap_or_default();
            let yes = |value: bool| if value { "true" } else { "false" };
            let (accents, enabled) = (yes(row.match_accents), yes(row.enabled));
            csv::line(&mut file, &[&row.phrase, group, accents, &except, enabled]);
        }
        Ok(file)
    }

    /// Đọc file: từ chưa có thì thêm, có rồi thì sửa theo file, không có trong file thì giữ nguyên. Có dòng sai thì không ghi gì, và
    /// lỗi nêu từng dòng. `dry_run`: chỉ tính.
    pub(crate) async fn import_keywords(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        file: &str,
        dry_run: bool,
    ) -> Result<Imported, Error> {
        principal.may_attempt(&MODERATION_MANAGE)?;
        let lines = read_file(file)?;
        let (transaction, state) = self.manage(tenant, principal).await?;
        let there = transaction.find::<KeywordRow>().all().await?;
        let mut there: BTreeMap<String, KeywordRow> =
            there.into_iter().map(|row| (row.phrase_key.clone(), row)).collect();
        let total = there.len() + lines.keys().filter(|key| !there.contains_key(*key)).count();
        if total > KEYWORDS_MAX {
            return Err(full());
        }
        let (now, mut done, mut new) = (Timestamp::now(), Imported::default(), Vec::new());
        for (key, checked) in lines {
            match there.remove(&key) {
                None => {
                    done.added += 1;
                    new.push(row(tenant, checked, now)?);
                }
                Some(before) => match write(&transaction, &before, &checked.input).await? {
                    Some(_) => done.changed += 1,
                    None => done.unchanged += 1,
                },
            }
        }
        if dry_run || (done.added == 0 && done.changed == 0) {
            transaction.rollback().await?;
            return Ok(done);
        }
        transaction.insert_many(new).exec().await?;
        let after = ImportSnapshot { added: done.added, changed: done.changed };
        let change = KeywordsImported(Change::created(after));
        self.changed(transaction, tenant, principal, &state, None, &change).await?;
        Ok(done)
    }

    /// Mở transaction ghi, kiểm quyền, khoá dòng trạng thái: hai người sửa từ khoá cùng lúc chạy nối tiếp nên trần số từ đúng.
    async fn manage(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<(TenantTx, State), Error> {
        let transaction = tenant.db().begin_write().await?;
        let root = target(scope::root(tenant));
        principal.require_write_at(&transaction, &MODERATION_MANAGE, root).await?;
        let state = rescan::lock_state(&transaction, tenant).await?;
        Ok((transaction, state))
    }

    /// Ghi event, tăng số phiên bản, lập lượt quét lại, rồi commit.
    async fn changed<E: Event>(
        &self,
        transaction: TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        state: &State,
        keyword: Option<Uuid>,
        event: &E,
    ) -> Result<(), Error> {
        let update = transaction.update::<State>().filter(State::ID.eq(state.id));
        update.set(State::REVISION, state.revision + 1).exec().await?;
        rescan::start(self, &transaction, tenant, Reason::Keywords).await?;
        let subject = keyword.map(|id| format!("moderation.keyword:{id}"));
        let actor = Actor::from(principal);
        self.outbox.record(&transaction, tenant, actor, subject, event).await?;
        transaction.commit().await
    }
}

async fn count(transaction: &TenantTx) -> Result<usize, Error> {
    usize::try_from(transaction.find::<KeywordRow>().count().await?).map_err(Error::internal)
}

async fn one(
    transaction: &TenantTx,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<KeywordRow, Error> {
    let find = transaction.find::<KeywordRow>().filter(KeywordRow::ID.eq(id)).for_update();
    let row = find.one().await?.ok_or_else(|| not_found(id))?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    Ok(row)
}

/// `None`: không có gì đổi, không ghi.
async fn write(
    transaction: &TenantTx,
    before: &KeywordRow,
    input: &KeywordInput,
) -> Result<Option<KeywordRow>, Error> {
    let except = json(&input.except)?;
    let same = before.group_code == input.group
        && before.match_accents == input.match_accents
        && before.enabled == input.enabled
        && before.except_phrases == except;
    if same {
        return Ok(None);
    }
    let update = transaction
        .update::<KeywordRow>()
        .set(KeywordRow::GROUP_CODE, input.group.clone())
        .set(KeywordRow::MATCH_ACCENTS, input.match_accents)
        .set(KeywordRow::EXCEPT_PHRASES, except)
        .set(KeywordRow::ENABLED, input.enabled)
        .set(KeywordRow::UPDATED_AT, Timestamp::now())
        .filter(KeywordRow::ID.eq(before.id));
    let row = update.returning().await?.into_iter().next();
    Ok(Some(row.ok_or_else(version::changed)?))
}

/// Các dòng của file, theo khoá của từ. Lỗi nêu đủ mọi dòng sai (tối đa 100 lỗi), tên trường dạng `lines.<số dòng trong file>.<cột>`.
fn read_file(file: &str) -> Result<BTreeMap<String, Checked>, Error> {
    const PROBLEMS_MAX: usize = 100;
    let table = match Table::read(file, &COLUMNS, &["phrase"], KEYWORDS_MAX) {
        Ok(table) => table,
        Err(Problem::TooManyRows) => return Err(full()),
        Err(problem) => return Err(Error::validation(vec![unreadable(problem)])),
    };
    let mut problems = Vec::new();
    let mut found = BTreeMap::new();
    for row in table.rows() {
        let prefix = format!("lines.{}.", row.number());
        let cell = |name: &str| row.cell(name);
        let mut yes =
            |name: &str, default: bool| match cell(name).map(|cell| cell.to_lowercase()).as_deref()
            {
                None => default,
                Some("true" | "yes" | "1" | "x" | "có") => true,
                Some("false" | "no" | "0" | "không") => false,
                Some(_) => {
                    let field = format!("{prefix}{name}");
                    problems.push(FieldError::new(field, "invalid", "must be `true` or `false`"));
                    default
                }
            };
        let (match_accents, enabled) = (yes("accents", false), yes("enabled", true));
        let except = cell("except").unwrap_or_default();
        let except = except.split('|').map(str::trim).filter(|text| !text.is_empty());
        // Thêm một để `check` thấy là quá trần; không tách hết một ô cố ý rất dài.
        let except = except.take(EXCEPT_MAX + 1).map(str::to_owned);
        let input =
            KeywordInput { group: cell("group"), match_accents, except: except.collect(), enabled };
        let checked = check(&prefix, &cell("phrase").unwrap_or_default(), input, &mut problems)?;
        let key = checked.phrase_key.clone();
        if !key.is_empty() && found.insert(key, checked).is_some() {
            problems.push(FieldError::new(
                format!("{prefix}phrase"),
                "duplicate",
                "is in the file twice (case and accents do not count)",
            ));
        }
        if problems.len() >= PROBLEMS_MAX {
            problems.truncate(PROBLEMS_MAX);
            break;
        }
    }
    refuse(problems)?;
    Ok(found)
}

/// Vì sao không đọc được cả file, thành lỗi của đúng dòng.
fn unreadable(problem: Problem) -> FieldError {
    match problem {
        Problem::OpenQuote(line) => {
            FieldError::new(format!("lines.{line}"), "quote", "opens a quote that is never closed")
        }
        Problem::TooManyCells(line) => FieldError::new(
            format!("lines.{line}"),
            "columns",
            "has more cells than the first line has columns",
        ),
        Problem::Columns | Problem::TooManyRows => FieldError::new(
            "lines.1",
            "columns",
            "must name the columns: `phrase`, and any of {columns}, each once",
        )
        .with_param("columns", COLUMNS[1..].join(", ")),
    }
}
