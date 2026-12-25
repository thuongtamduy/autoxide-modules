//! Nhập bài và trang.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use modules_common::csv::Row;
use serde_json::{Value, json};
use uuid::Uuid;

use super::export::{ENTRY_COLUMNS, VERSION_PREFIX, names};
use super::terms::by_key;
use super::{
    Done, Imported, Report, Sheets, bad, breaks_transaction, cell, default_unit, keys_cell,
    no_access, parents_first, read, unit_cell, unit_mismatch,
};
use crate::ai_label::{self, create_permission};
use crate::body::{MAX_BYTES, MAX_NODES};
use crate::config::Locales;
use crate::entity::{Entry, EntryListing};
use crate::entries_write::{Addresses, draft};
use crate::held_files::new_images;
use crate::revisions::Save;
use crate::scope;
use crate::service::{EntryChanges, EntryKind, NewEntry, not_found, slug_conflict};
use crate::service_check::check_changes;
use crate::slug::TopLevel;
use crate::terms::{ENTRY_TERMS_MAX, EntryTerm, Term, TermKind};
use crate::tree;

/// Một dòng đã đọc, chưa đối chiếu với dữ liệu.
#[derive(Debug, Clone)]
struct Line {
    number: usize,
    kind: EntryKind,
    locale: String,
    slug: String,
    parent: Option<String>,
    title: Option<String>,
    excerpt: Option<String>,
    /// Chữ của ô. Chỉ dựng thành tài liệu lúc ghi dòng đó: cây của 500 thân bài cùng lúc là quá nhiều bộ nhớ.
    body: Option<String>,
    categories: Option<Vec<String>>,
    tags: Option<Vec<String>>,
    org_id: Option<Uuid>,
    version: Option<Timestamp>,
}

/// Ảnh của thân bài vừa ghi, để giữ sau khi commit. Chỉ ID: giữ cả thân cũ của 500 bài thì một file vài KB cũng tốn hàng trăm MB.
struct Written {
    entry_id: Uuid,
    images: BTreeSet<Uuid>,
    created: bool,
}

/// Thứ đọc trước transaction, chung cho mọi dòng.
struct Around {
    locales: Locales,
    top: TopLevel,
    unit: Result<Uuid, Vec<FieldError>>,
}

/// Chuyên mục, thẻ đã tra trong một lượt, theo (nút của mục, loại, khoá).
type Known = HashMap<(Uuid, TermKind, String), Uuid>;

impl Sheets {
    /// Nhập bài và trang từ `csv`. `dry_run`: kiểm đủ mà không ghi gì.
    pub(super) async fn import_entries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        csv: &str,
        dry_run: bool,
    ) -> Result<Imported, Error> {
        let table = read(csv, &names(&ENTRY_COLUMNS), "slug")?;
        let locales = self.entries.locales().for_tenant(tenant).await?;
        let mut report = Report::default();
        let mut lines: Vec<Line> = Vec::with_capacity(table.len());
        let mut seen = HashSet::new();
        for row in table.rows() {
            let Some(line) = parse(&row, locales.default_locale(), &mut report) else { continue };
            if !seen.insert((line.kind.as_str(), line.locale.clone(), line.slug.clone())) {
                report.push(
                    line.number,
                    FieldError::new(
                        "slug",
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
        // Bài không có cha, và slug của nó là chuyện khác với slug của trang.
        parents_first(
            &mut lines,
            |line| (line.kind.as_str(), line.locale.clone(), line.slug.clone()),
            |line| Some((line.kind.as_str(), line.locale.clone(), line.parent.clone()?)),
        );
        let around = Around {
            top: self.entries.top_level(tenant).await?,
            unit: default_unit(tenant, principal, create_permission(principal)).await?,
            locales,
        };
        let attempt =
            async || self.write_entries(tenant, principal, &lines, &around, dry_run).await;
        let (done, written) = tenant.db().write_with_retry(attempt).await?;
        for one in written {
            let held = self.entries.held();
            held.hold_images(tenant, principal, one.entry_id, one.images, one.created).await;
        }
        Ok(done)
    }

    async fn write_entries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        lines: &[Line],
        around: &Around,
        dry_run: bool,
    ) -> Result<(Imported, Vec<Written>), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Khoá cây trước mọi dòng mục (thứ tự khoá của `tree.rs`), kể cả file không có trang: hai lượt nhập đi lần lượt.
        tree::lock_tree(&transaction, tenant).await?;
        let (mut done, mut written) = (Imported::default(), Vec::new());
        let (mut report, mut known) = (Report::default(), Known::new());
        for line in lines {
            let write =
                Write { sheets: self, transaction: &transaction, tenant, principal, around };
            match write.line(line, &mut known, &mut written).await {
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
            return Ok((done, Vec::new()));
        }
        transaction.commit().await?;
        tracing::info!(added = done.added, changed = done.changed, "content entries imported");
        Ok((done, written))
    }
}

fn parse(row: &Row<'_>, default_locale: &str, report: &mut Report) -> Option<Line> {
    let before = report.problems.len();
    let number = row.number();
    let kind = match cell(row, "kind").as_deref() {
        None | Some("post") => EntryKind::Post,
        Some("page") => EntryKind::Page,
        Some(_) => {
            let problem = FieldError::new("kind", "invalid", "must be `post` or `page`");
            report.push(number, problem);
            EntryKind::Post
        }
    };
    let parent = cell(row, "parent");
    if parent.is_some() && kind == EntryKind::Post {
        let problem = FieldError::new("parent", "not_allowed", "only pages have a parent page");
        report.push(number, problem);
    }
    let slug = cell(row, "slug").unwrap_or_default();
    if slug.is_empty() {
        let problem = FieldError::new("slug", "required", "is what a row is matched by");
        report.push(number, problem);
    }
    let body = cell(row, "body");
    if let Some(problem) = body.as_deref().and_then(|cell| document(cell).err()) {
        report.push(number, problem);
    }
    let version = cell(row, "version").and_then(|cell| match version(&cell) {
        Some(version) => Some(version),
        None => {
            let problem = FieldError::new(
                "version",
                "format",
                "must be the version from an exported file, or empty",
            );
            report.push(number, problem);
            None
        }
    });
    let line = Line {
        number,
        kind,
        locale: cell(row, "locale").unwrap_or_else(|| default_locale.to_owned()),
        slug,
        parent,
        title: cell(row, "title"),
        excerpt: cell(row, "excerpt"),
        body,
        categories: keys_cell(row, "categories", report),
        tags: keys_cell(row, "tags", report),
        org_id: unit_cell(row, report),
        version,
    };
    (report.problems.len() == before).then_some(line)
}

/// Ô phiên bản, như file xuất ghi.
fn version(cell: &str) -> Option<Timestamp> {
    IfMatch::from_value(cell.strip_prefix(VERSION_PREFIX)?).expected().ok().flatten()
}

/// Ô thân bài: tài liệu JSON như REST, hay chữ thường, mỗi dòng một đoạn. Nội dung được kiểm sau, bằng đúng `body::check`;
/// ô chắc chắn quá trần của nó thì từ chối TRƯỚC khi dựng cây: cây tốn gấp hàng trăm lần chữ của ô.
fn document(cell: &str) -> Result<Value, FieldError> {
    // Mỗi đoạn ít nhất hai node: đoạn và chữ.
    let paragraphs = if cell.starts_with('{') { 0 } else { cell.lines().count() };
    if cell.len() > MAX_BYTES || paragraphs > MAX_NODES / 2 {
        return Err(FieldError::new("body", "size", "is too long for one post or page"));
    }
    if cell.starts_with('{') {
        return serde_json::from_str(cell).map_err(|_| {
            FieldError::new(
                "body",
                "json",
                "starts with `{` but is not valid JSON (a spreadsheet cuts a cell at 32767 characters): write the \
                 document as exported, or plain text",
            )
        });
    }
    let lines = cell.lines().map(str::trim).filter(|line| !line.is_empty());
    let paragraphs: Vec<Value> = lines
        .map(|line| json!({"type": "paragraph", "content": [{"type": "text", "text": line}]}))
        .collect();
    Ok(json!({"type": "doc", "content": paragraphs}))
}

/// Ghi một dòng trong transaction của cả file.
struct Write<'a> {
    sheets: &'a Sheets,
    transaction: &'a TenantTx,
    tenant: &'a TenantContext,
    principal: &'a Principal,
    around: &'a Around,
}

impl Write<'_> {
    async fn line(
        &self,
        line: &Line,
        known: &mut Known,
        written: &mut Vec<Written>,
    ) -> Result<Done, Error> {
        let find = self.transaction.find::<Entry>();
        let find = find.filter(Entry::KIND.eq(line.kind.as_str().to_owned()));
        let find = find.filter(Entry::LOCALE.eq(line.locale.clone()));
        let found = find.filter(Entry::SLUG.eq(line.slug.clone())).for_update().one().await?;
        let (id, status, changed) = match found {
            Some(entry) => {
                let (id, org) = (entry.id, entry.org_id);
                let version = entry.updated_at;
                let changed = self.change(line, entry, written).await?;
                let changed = self.link(line, id, org, known).await? || changed;
                // Chỉ dòng THẬT SỰ đổi gì mới xét phiên bản: nhập lại một file cũ mà không sửa gì thì vô hại.
                if changed && line.version.is_some_and(|expected| expected != version) {
                    return Err(bad(FieldError::new(
                        "version",
                        "stale",
                        "someone changed this entry after the file was made: export it again, or empty the cell to overwrite",
                    )));
                }
                (id, if changed { Done::Changed } else { Done::Unchanged }, changed)
            }
            None => {
                let (id, org) = self.add(line, written).await?;
                self.link(line, id, org, known).await?;
                (id, Done::Added, true)
            }
        };
        tracing::debug!(entry_id = %id, line = line.number, changed, "content import line");
        Ok(status)
    }

    /// Sửa mục đã có; `true`: có đổi.
    async fn change(
        &self,
        line: &Line,
        entry: Entry,
        written: &mut Vec<Written>,
    ) -> Result<bool, Error> {
        let id = entry.id;
        ai_label::require_write(self.transaction, self.principal, &entry).await.map_err(
            |error| {
                let hidden = scope::is_scope_error(&error) || error.code() == not_found(id).code();
                if hidden { no_access("slug") } else { error }
            },
        )?;
        if line.org_id.is_some_and(|org| org != entry.org_id) {
            return Err(unit_mismatch());
        }
        if let Some(parent) = &line.parent
            && Some(self.parent(line, parent, entry.org_id).await?) != entry.parent_id
        {
            return Err(bad(FieldError::new(
                "parent",
                "fixed",
                "a file cannot move a page: leave the cell empty and move the page in the admin screens",
            )));
        }
        let changes = check_changes(&EntryChanges {
            title: line.title.clone(),
            slug: None,
            excerpt: line.excerpt.clone(),
            body: self.body(line)?,
        })?;
        let around = Addresses::default();
        let entries = &self.sheets.entries;
        let (before, after) = entries
            .update_in(
                self.transaction,
                self.tenant,
                self.principal,
                id,
                changes,
                None,
                Save::Auto,
                around,
            )
            .await?;
        let Some(after) = after else { return Ok(false) };
        let images = new_images(&after.body, Some(&before.body));
        if !images.is_empty() {
            written.push(Written { entry_id: id, images, created: false });
        }
        Ok(true)
    }

    /// Tạo bản nháp.
    async fn add(&self, line: &Line, written: &mut Vec<Written>) -> Result<(Uuid, Uuid), Error> {
        if line.version.is_some() {
            return Err(bad(FieldError::new(
                "version",
                "not_found",
                "the entry this row was exported from is gone, or its address changed: empty the cell to create a new one",
            )));
        }
        let org = match (line.org_id, &self.around.unit) {
            (Some(org), _) => org,
            (None, Ok(org)) => *org,
            (None, Err(problems)) => return Err(Error::validation(problems.clone())),
        };
        // Quyền trước khi tìm trang cha: không thì câu trả lời cho biết một nút không với tới có trang nào.
        ai_label::require_create(self.transaction, self.principal, org, line.parent.is_some())
            .await?;
        let parent = match &line.parent {
            Some(parent) => Some(self.parent(line, parent, org).await?),
            None => None,
        };
        let input = NewEntry {
            kind: line.kind,
            locale: Some(line.locale.clone()),
            title: line.title.clone().unwrap_or_default(),
            slug: Some(line.slug.clone()),
            excerpt: line.excerpt.clone(),
            body: self.body(line)?,
            org_id: line.org_id,
        };
        let mut entry = draft(self.tenant, self.principal, &input, parent, &self.around.locales)?;
        entry.org_id = org;
        let top = &self.around.top;
        self.sheets
            .entries
            .insert_new(self.transaction, self.tenant, self.principal, top, &mut entry)
            .await
            .map_err(|error| slug_conflict(error, &line.slug))?;
        let images = new_images(&entry.body, None);
        if !images.is_empty() {
            written.push(Written { entry_id: entry.id, images, created: true });
        }
        Ok((entry.id, org))
    }

    /// Thân bài của dòng.
    fn body(&self, line: &Line) -> Result<Option<Value>, Error> {
        line.body.as_deref().map(document).transpose().map_err(bad)
    }

    /// Trang của nút `org` có slug `slug` ở ngôn ngữ của dòng. Trang của nút khác không làm cha được, và báo y như không có.
    async fn parent(&self, line: &Line, slug: &str, org: Uuid) -> Result<Uuid, Error> {
        let find = self.transaction.find::<EntryListing>();
        let find = find.filter(EntryListing::KIND.eq(EntryKind::Page.as_str().to_owned()));
        let find = find.filter(EntryListing::LOCALE.eq(line.locale.clone()));
        let find = find.filter(EntryListing::ORG_ID.eq(org));
        let found = find.filter(EntryListing::SLUG.eq(slug.to_owned())).one().await?;
        found.map(|page| page.id).ok_or_else(|| {
            bad(FieldError::new(
                "parent",
                "not_found",
                "no page has this slug in this language, here or in the file",
            ))
        })
    }

    /// Gắn chuyên mục, thẻ theo hai ô; ô trống thì giữ phần đó. `true`: có đổi.
    async fn link(
        &self,
        line: &Line,
        entry_id: Uuid,
        org: Uuid,
        known: &mut Known,
    ) -> Result<bool, Error> {
        if line.categories.is_none() && line.tags.is_none() {
            return Ok(false);
        }
        let find = self.transaction.find::<EntryTerm>().filter(EntryTerm::ENTRY_ID.eq(entry_id));
        let links = find.order_asc(EntryTerm::SORT_ORDER).all().await?;
        let ids: Vec<Uuid> = links.into_iter().map(|link| link.term_id).collect();
        let kinds: Vec<(Uuid, String)> = if ids.is_empty() {
            Vec::new()
        } else {
            let find = self.transaction.find::<Term>().filter(Term::ID.is_in(ids.clone()));
            find.select((Term::ID, Term::KIND)).all().await?
        };
        let now = |kind: TermKind| -> Vec<Uuid> {
            let of = |id: &Uuid| kinds.iter().any(|(term, is)| term == id && is == kind.as_str());
            ids.iter().copied().filter(of).collect()
        };
        let (had_categories, had_tags) = (now(TermKind::Category), now(TermKind::Tag));
        let categories = match &line.categories {
            Some(keys) => self.terms(TermKind::Category, keys, org, known).await?,
            None => had_categories.clone(),
        };
        let tags = match &line.tags {
            Some(keys) => self.terms(TermKind::Tag, keys, org, known).await?,
            None => had_tags.clone(),
        };
        if categories == had_categories && tags == had_tags {
            return Ok(false);
        }
        let all: Vec<Uuid> = categories.into_iter().chain(tags).collect();
        if all.len() > ENTRY_TERMS_MAX {
            let problem = FieldError::new("categories", "length", "at most {max} terms per entry");
            return Err(bad(problem.with_param("max", ENTRY_TERMS_MAX)));
        }
        let terms = &self.sheets.terms;
        terms
            .set_entry_terms_in(self.transaction, self.tenant, self.principal, entry_id, &all, None)
            .await
            .map_err(|error| in_column(line, error))?;
        Ok(true)
    }

    /// Chuyên mục hay thẻ theo khoá, bỏ cái lặp. Cái mà website của mục (nút `org`) không thấy thì báo y như không có: người soạn bài không dò được
    /// nhánh khác đang dùng khoá nào.
    async fn terms(
        &self,
        kind: TermKind,
        keys: &[String],
        org: Uuid,
        known: &mut Known,
    ) -> Result<Vec<Uuid>, Error> {
        let column = if kind == TermKind::Category { "categories" } else { "tags" };
        let mut ids = Vec::with_capacity(keys.len());
        for key in keys {
            let look = (org, kind, key.clone());
            let id = match known.get(&look) {
                Some(id) => *id,
                None => {
                    let default = self.around.locales.default_locale();
                    let found = by_key(self.transaction, kind, key, default).await?;
                    let id = self.seen_from(org, found).await?.ok_or_else(|| {
                        let problem = FieldError::new(
                            column,
                            "not_found",
                            "no category or tag has the key `{key}`: import categories and tags first",
                        );
                        bad(problem.with_param("key", key.chars().take(100).collect::<String>()))
                    })?;
                    known.insert(look, id);
                    id
                }
            };
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// `term` nếu website ở nút `org` thấy được nó: của nút đó hay một nút trên.
    async fn seen_from(&self, org: Uuid, term: Option<Uuid>) -> Result<Option<Uuid>, Error> {
        let Some(id) = term else { return Ok(None) };
        let units = scope::chain(self.transaction, self.tenant, org).await?;
        let seen = self.transaction.find::<Term>().filter(Term::ID.eq(id));
        Ok(seen.filter(Term::ORG_ID.is_in(units)).exists().await?.then_some(id))
    }
}

/// Lỗi lúc gắn chuyên mục, thẻ thuộc cột người dùng đã điền; lỗi quyền cũng vậy.
fn in_column(line: &Line, error: Error) -> Error {
    let column = if line.categories.is_some() { "categories" } else { "tags" };
    if !error.fields().is_empty() {
        let fields = error.fields().iter().cloned().map(|mut field| {
            column.clone_into(&mut field.field);
            field
        });
        return Error::validation(fields.collect());
    }
    if !scope::is_scope_error(&error) {
        return error;
    }
    let problem = FieldError::new(column, error.code().to_owned(), "{detail}");
    bad(problem.with_param("detail", error.message()))
}
