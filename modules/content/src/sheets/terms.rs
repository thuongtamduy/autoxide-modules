//! Nhập chuyên mục và thẻ: mỗi ngôn ngữ một dòng, khớp theo khoá ([`key_of`]): slug ở ngôn ngữ mặc định; thứ chưa có chữ ở ngôn ngữ đó thì
//! `<ngôn ngữ>:<slug>`.

use std::collections::HashSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use modules_common::csv::Row;
use uuid::Uuid;

use super::export::TERM_COLUMNS;
use super::{
    Done, Imported, Report, Sheets, bad, breaks_transaction, default_unit, no_access,
    parents_first, read, unit_cell, unit_mismatch,
};
use crate::canonical::Addresses;
use crate::config::Locales;
use crate::permissions::CONTENT_MANAGE;
use crate::scope;
use crate::terms::{self, Term, TermChanges, TermKind, TermText, TextInput};
use crate::terms_check::check_texts;
use crate::terms_write::{NewRow, ensure_enabled};

#[derive(Debug, Clone)]
struct Line {
    number: usize,
    kind: TermKind,
    key: String,
    locale: String,
    name: Option<String>,
    slug: Option<String>,
    description: Option<String>,
    parent: Option<String>,
    org_id: Option<Uuid>,
}

struct Around {
    locales: Locales,
    addresses: Addresses,
    unit: Result<Uuid, Vec<FieldError>>,
}

impl Sheets {
    /// Nhập chuyên mục và thẻ từ `csv`. `dry_run`: kiểm đủ mà không ghi gì.
    pub(super) async fn import_terms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        csv: &str,
        dry_run: bool,
    ) -> Result<Imported, Error> {
        let table = read(csv, &TERM_COLUMNS, "term")?;
        let locales = self.terms.book().locales().for_tenant(tenant).await?;
        let mut report = Report::default();
        let mut lines: Vec<Line> = Vec::with_capacity(table.len());
        let mut seen = HashSet::new();
        for row in table.rows() {
            let Some(line) = parse(&row, locales.default_locale(), &mut report) else { continue };
            if !seen.insert((line.kind.as_str(), line.key.clone(), line.locale.clone())) {
                report.push(
                    line.number,
                    FieldError::new(
                        "term",
                        "duplicate",
                        "is in the file twice for this kind and language",
                    ),
                );
            }
            lines.push(line);
            if report.full() {
                break;
            }
        }
        report.finish()?;
        // Chỉ chuyên mục có cha. Các dòng ngôn ngữ của một chuyên mục cùng khoá nên đi cùng nhau, đúng thứ tự trong file.
        parents_first(
            &mut lines,
            |line| (line.kind, line.key.clone()),
            |line| Some((line.kind, line.parent.clone()?)),
        );
        let around = Around {
            addresses: self.terms.websites().load(tenant).await?,
            unit: default_unit(tenant, principal, &CONTENT_MANAGE).await?,
            locales,
        };
        let attempt = async || self.write_terms(tenant, principal, &lines, &around, dry_run).await;
        tenant.db().write_with_retry(attempt).await
    }

    async fn write_terms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        lines: &[Line],
        around: &Around,
        dry_run: bool,
    ) -> Result<Imported, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá cây trước dòng nào: thứ tự khoá của `terms.rs`; hai lượt nhập đi lần lượt.
        terms::lock_tree(&transaction, tenant).await?;
        let (mut done, mut report) = (Imported::default(), Report::default());
        for line in lines {
            match self.term_line(&transaction, tenant, principal, line, around).await {
                Ok(one) => done.count(one),
                Err(error) => {
                    let last = breaks_transaction(&error);
                    report.add(line.number, error)?;
                    if last || report.full() {
                        break;
                    }
                }
            }
        }
        if let Err(error) = report.finish() {
            transaction.rollback().await?;
            return Err(error);
        }
        if dry_run || !done.writes() {
            transaction.rollback().await?;
            return Ok(done);
        }
        transaction.commit().await?;
        tracing::info!(added = done.added, changed = done.changed, "content terms imported");
        Ok(done)
    }

    async fn term_line(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        line: &Line,
        around: &Around,
    ) -> Result<Done, Error> {
        let default = around.locales.default_locale();
        let found = by_key(transaction, line.kind, &line.key, default).await?;
        let parent = match &line.parent {
            Some(key) => {
                let parent = by_key(transaction, TermKind::Category, key, default).await?;
                Some(parent.ok_or_else(|| {
                    bad(FieldError::new(
                        "parent",
                        "not_found",
                        "no category has this key, here or in the file",
                    ))
                })?)
            }
            None => None,
        };
        let Some(id) = found else {
            self.add_term(transaction, tenant, principal, line, parent, around).await?;
            return Ok(Done::Added);
        };
        let find = transaction.find::<Term>().filter(Term::ID.eq(id)).for_update();
        let term = find.one().await?.ok_or_else(|| no_access("term"))?;
        let write = scope::write(principal, transaction, &CONTENT_MANAGE, term.org_id, || {
            no_access("term")
        });
        write.await.map_err(|error| {
            if scope::is_scope_error(&error) { no_access("term") } else { error }
        })?;
        if line.org_id.is_some_and(|org| org != term.org_id) {
            return Err(unit_mismatch());
        }
        let find = transaction.find::<TermText>().filter(TermText::TERM_ID.eq(id));
        let text = find.filter(TermText::LOCALE.eq(line.locale.clone())).one().await?;
        let mut changed = false;
        if let Some(input) = text_change(line, text.as_ref())? {
            let changes = TermChanges { upsert: vec![input], remove_locales: Vec::new() };
            let around = (&around.locales, &around.addresses);
            self.terms.update_in(transaction, tenant, principal, id, changes, None, around).await?;
            changed = true;
        }
        if parent.is_some() && parent != term.parent_id {
            self.terms.move_in(transaction, tenant, principal, id, parent, None).await?;
            changed = true;
        }
        Ok(if changed { Done::Changed } else { Done::Unchanged })
    }

    async fn add_term(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        line: &Line,
        parent: Option<Uuid>,
        around: &Around,
    ) -> Result<(), Error> {
        let (locale, key) = split_key(&line.key, around.locales.default_locale());
        // Tạo ở ngôn ngữ khác thì các dòng sau, và lần nhập sau, không tìm lại được nó bằng khoá này.
        if line.locale != locale {
            return Err(bad(FieldError::new(
                "locale",
                "differs_from_key",
                "the first row of a new category or tag must be in the default language, or `term` must start with the \
                 language, like `en:news`",
            )));
        }
        if line.slug.as_ref().is_some_and(|slug| slug != key) {
            return Err(bad(FieldError::new(
                "slug",
                "differs_from_key",
                "for the first row of a new category or tag, leave `slug` empty or make it equal to `term`",
            )));
        }
        if line.kind == TermKind::Tag && parent.is_some() {
            return Err(flat());
        }
        let input = TextInput {
            locale: line.locale.clone(),
            name: line.name.clone().unwrap_or_default(),
            slug: Some(key.to_owned()),
            description: line.description.clone(),
            ai_label: None,
        };
        let mut problems = Vec::new();
        let texts = check_texts(&[input], &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        ensure_enabled(&around.locales, &texts, &[])?;
        let org = match (line.org_id, &around.unit) {
            (Some(org), _) => org,
            (None, Ok(org)) => *org,
            (None, Err(problems)) => return Err(Error::validation(problems.clone())),
        };
        let row = NewRow { kind: line.kind, parent, org };
        let mounts = around.addresses.mounts();
        self.terms.create_in(transaction, tenant, principal, row, texts, mounts).await?;
        Ok(())
    }
}

/// Chữ phải ghi cho dòng `line`; `None`: không đổi gì. `text`: chữ đang có ở ngôn ngữ đó.
fn text_change(line: &Line, text: Option<&TermText>) -> Result<Option<TextInput>, Error> {
    let Some(text) = text else {
        // Thêm một ngôn ngữ. Dòng chỉ để đổi chuyên mục cha thì không nêu chữ nào.
        if line.name.is_none() && line.slug.is_none() && line.description.is_none() {
            return Ok(None);
        }
        return Ok(Some(TextInput {
            locale: line.locale.clone(),
            name: line.name.clone().unwrap_or_default(),
            slug: line.slug.clone(),
            description: line.description.clone(),
            ai_label: None,
        }));
    };
    if line.slug.as_ref().is_some_and(|slug| *slug != text.slug) {
        return Err(bad(FieldError::new(
            "slug",
            "fixed",
            "a file cannot change an address: leave the cell empty and change it in the admin screens",
        )));
    }
    let name = line.name.clone().filter(|name| *name != text.name);
    let description = line.description.clone().filter(|given| *given != text.description);
    if name.is_none() && description.is_none() {
        return Ok(None);
    }
    Ok(Some(TextInput {
        locale: line.locale.clone(),
        name: name.unwrap_or_else(|| text.name.clone()),
        slug: None,
        description,
        ai_label: None,
    }))
}

fn flat() -> Error {
    bad(FieldError::new("parent", "not_allowed", "tags are flat; only categories have a parent"))
}

fn parse(row: &Row<'_>, default_locale: &str, report: &mut Report) -> Option<Line> {
    let before = report.problems.len();
    let number = row.number();
    let kind = match row.cell("kind").as_deref() {
        None | Some("category") => TermKind::Category,
        Some("tag") => TermKind::Tag,
        Some(_) => {
            let problem = FieldError::new("kind", "invalid", "must be `category` or `tag`");
            report.push(number, problem);
            TermKind::Category
        }
    };
    let key = row.cell("term").unwrap_or_default();
    if key.is_empty() {
        let problem = FieldError::new("term", "required", "is what a row is matched by");
        report.push(number, problem);
    }
    let line = Line {
        number,
        kind,
        key,
        locale: row.cell("locale").unwrap_or_else(|| default_locale.to_owned()),
        name: row.cell("name"),
        slug: row.cell("slug"),
        description: row.cell("description"),
        parent: row.cell("parent"),
        org_id: unit_cell(row, report),
    };
    (report.problems.len() == before).then_some(line)
}

/// Khoá của một term trong file. `text`: chữ ở ngôn ngữ mặc định nếu có, không thì ở ngôn ngữ đầu. Slug chỉ duy nhất trong một ngôn ngữ, nên khoá
/// của term chưa có chữ ở ngôn ngữ mặc định phải nói ngôn ngữ; không thì nó trùng khoá của một term khác.
pub(super) fn key_of(text: &TermText, default: &str) -> String {
    if text.locale == default {
        text.slug.clone()
    } else {
        format!("{}:{}", text.locale, text.slug)
    }
}

/// (ngôn ngữ, slug) của khoá `key`. Slug không bao giờ có dấu `:`.
fn split_key<'a>(key: &'a str, default: &'a str) -> (&'a str, &'a str) {
    key.split_once(':').unwrap_or((default, key))
}

/// Term có khoá `key`.
pub(super) async fn by_key(
    transaction: &TenantTx,
    kind: TermKind,
    key: &str,
    default: &str,
) -> Result<Option<Uuid>, Error> {
    let (locale, slug) = split_key(key, default);
    let find = transaction.find::<TermText>();
    let find = find.filter(TermText::KIND.eq(kind.as_str().to_owned()));
    let find = find.filter(TermText::LOCALE.eq(locale.to_owned()));
    let found = find.filter(TermText::SLUG.eq(slug.to_owned())).one().await?;
    Ok(found.map(|text| text.term_id))
}
