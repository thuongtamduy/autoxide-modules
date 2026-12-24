//! Xuất bài, trang, chuyên mục, thẻ: cùng cột với file nhập, nên xuất rồi nhập lại không đổi gì. Chỉ lấy thứ trong phạm vi đọc của người
//! xuất. Đọc từng lô, dừng ngay khi quá trần: không bao giờ giữ quá một file trong bộ nhớ.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::csv;
use uuid::Uuid;

use super::terms::key_of;
use super::{ENTRY_COLUMNS, Sheets, TERM_COLUMNS};
use crate::entity::{Entry, EntryListing};
use crate::http::version;
use crate::permissions::CONTENT_READ;
use crate::service::EntryKind;
use crate::terms::{EntryTerm, MAX_DEPTH, Term, TermKind, TermText};

/// Trần của một file tải về.
pub(super) const ROWS_MAX: usize = 5_000;
pub(super) const BYTES_MAX: usize = 8 * 1024 * 1024;
/// Đứng trước phiên bản trong ô: chỉ có số thì bảng tính lưu lại thành `1.79E+15` và mất phiên bản.
pub(super) const VERSION_PREFIX: &str = "v";
/// Số mục đọc mỗi lượt: mỗi thân bài có thể tới 512 KiB.
const BATCH: u64 = 50;

/// Bài nào vào file.
#[derive(Debug, Clone, Default)]
pub(super) struct EntryExport {
    pub kind: Option<EntryKind>,
    pub locale: Option<String>,
    pub status: Option<&'static str>,
    /// Chỉ mục của đúng nút này.
    pub org_id: Option<Uuid>,
    /// Tạo từ lúc này (kể cả).
    pub from: Option<Timestamp>,
    /// Tạo trước lúc này (không kể).
    pub to: Option<Timestamp>,
}

/// Các dòng đang dựng, kèm khoá sắp, và trần của file.
struct Lines {
    lines: Vec<(String, String)>,
    bytes: usize,
    bytes_max: usize,
}

impl Lines {
    fn new(bytes_max: usize) -> Lines {
        Lines { lines: Vec::new(), bytes: 0, bytes_max }
    }

    fn push(&mut self, order: String, cells: &[String]) -> Result<(), Error> {
        let mut line = String::new();
        csv::line(&mut line, cells);
        self.bytes += line.len();
        self.lines.push((order, line));
        if self.lines.len() > ROWS_MAX || self.bytes > self.bytes_max {
            return Err(Error::conflict(
                "content.export_too_large",
                "There is too much for one file (at most {rows} rows and {kib} KiB). Export in parts, by kind, language, \
                 unit, status or date.",
            )
            .with_param("rows", ROWS_MAX)
            .with_param("kib", self.bytes_max / 1024));
        }
        Ok(())
    }

    fn file(mut self, columns: &[&str]) -> String {
        // Sắp giữ thứ tự: các dòng cùng khoá vẫn theo thứ tự đã đọc.
        self.lines.sort_by(|one, other| one.0.cmp(&other.0));
        let mut file = csv::start(columns);
        for (_, line) in self.lines {
            file.push_str(&line);
        }
        file
    }
}

impl Sheets {
    /// File CSV các bài và trang người gọi đọc được, tối đa `bytes_max` byte.
    pub(super) async fn export_entries(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &EntryExport,
        bytes_max: usize,
    ) -> Result<String, Error> {
        const NO_OWNER: Option<Col<Entry, Uuid>> = None;
        let scope = principal.scope(&CONTENT_READ, Entry::ORG_ID, NO_OWNER)?;
        let locales = self.entries.locales().for_tenant(tenant).await?;
        // `read_latest`: phiên bản trong file dẫn tới lệnh ghi lúc nhập lại.
        let read = tenant.db().read_latest();
        let mut lines = Lines::new(bytes_max);
        let mut after = Uuid::nil();
        loop {
            let mut find = read.find::<Entry>().filter(scope.clone()).filter(Entry::ID.gt(after));
            if let Some(org) = filter.org_id {
                find = find.filter(Entry::ORG_ID.eq(org));
            }
            if let Some(kind) = filter.kind {
                find = find.filter(Entry::KIND.eq(kind.as_str().to_owned()));
            }
            if let Some(locale) = &filter.locale {
                find = find.filter(Entry::LOCALE.eq(locale.clone()));
            }
            if let Some(status) = filter.status {
                find = find.filter(Entry::STATUS.eq(status.to_owned()));
            }
            if let Some(from) = filter.from {
                find = find.filter(Entry::CREATED_AT.gte(from));
            }
            if let Some(to) = filter.to {
                find = find.filter(Entry::CREATED_AT.lt(to));
            }
            let rows = find.order_asc(Entry::ID).limit(BATCH).all().await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            let parents = parent_slugs(&read, &rows).await?;
            let mut terms = entry_terms(&read, &rows, locales.default_locale()).await?;
            for entry in rows {
                let (categories, tags) = terms.remove(&entry.id).unwrap_or_default();
                let parent = entry.parent_id.and_then(|id| parents.get(&id)).cloned();
                // Trang cha đứng trước trang con: địa chỉ của nó là đầu địa chỉ của con. Bài đứng trước mọi trang.
                let order = if entry.kind == EntryKind::Page.as_str() {
                    entry.path.clone()
                } else {
                    String::new()
                };
                let cells = [
                    entry.kind,
                    entry.locale,
                    entry.slug,
                    parent.unwrap_or_default(),
                    entry.title,
                    entry.excerpt,
                    entry.body,
                    categories.join("|"),
                    tags.join("|"),
                    entry.org_id.to_string(),
                    entry.status,
                    format!("{VERSION_PREFIX}{}", version(entry.updated_at)),
                ];
                lines.push(order, &cells)?;
            }
        }
        Ok(lines.file(&ENTRY_COLUMNS))
    }

    /// File CSV các chuyên mục và thẻ người gọi đọc được, mỗi ngôn ngữ một dòng, cha trước con.
    pub(super) async fn export_terms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: Option<TermKind>,
        org_id: Option<Uuid>,
        bytes_max: usize,
    ) -> Result<String, Error> {
        const NO_OWNER: Option<Col<Term, Uuid>> = None;
        let scope = principal.scope(&CONTENT_READ, Term::ORG_ID, NO_OWNER)?;
        let locales = self.terms.book().locales().for_tenant(tenant).await?;
        let default = locales.default_locale();
        let read = tenant.db().read_latest();
        let mut lines = Lines::new(bytes_max);
        // Cả cây (chỉ ID và cha) để xếp cha trước con, kể cả khi cha ở ngoài phạm vi đọc.
        let find = read.find::<Term>().filter(Term::PARENT_ID.is_not_null());
        let tree: Vec<(Uuid, Option<Uuid>)> =
            find.select((Term::ID, Term::PARENT_ID)).all().await?;
        let parents: HashMap<Uuid, Uuid> =
            tree.into_iter().filter_map(|(id, parent)| Some((id, parent?))).collect();
        let depth = |id: Uuid| {
            let up = std::iter::successors(Some(id), |id| parents.get(id).copied());
            up.take(MAX_DEPTH + 1).count()
        };
        let mut after = Uuid::nil();
        loop {
            let mut find = read.find::<Term>().filter(scope.clone()).filter(Term::ID.gt(after));
            if let Some(org) = org_id {
                find = find.filter(Term::ORG_ID.eq(org));
            }
            if let Some(kind) = kind {
                find = find.filter(Term::KIND.eq(kind.as_str().to_owned()));
            }
            let rows = find.order_asc(Term::ID).limit(BATCH).all().await?;
            let Some(last) = rows.last() else { break };
            after = last.id;
            let ids = rows.iter().flat_map(|term| [Some(term.id), term.parent_id]).flatten();
            let mut texts = texts_of(&read, ids.collect(), default).await?;
            let keys: HashMap<Uuid, String> = texts
                .iter()
                .filter_map(|(id, texts)| Some((*id, key_of(texts.first()?, default))))
                .collect();
            for term in rows {
                let own = texts.remove(&term.id).unwrap_or_default();
                let key = keys.get(&term.id).cloned().unwrap_or_default();
                let parent = term.parent_id.and_then(|id| keys.get(&id)).cloned();
                for (at, text) in own.into_iter().enumerate() {
                    // Thứ của cả chuyên mục chỉ ở dòng đầu: sửa một ô thì không dòng nào phía sau nói khác.
                    let once = |value: String| if at == 0 { value } else { String::new() };
                    let cells = [
                        term.kind.clone(),
                        key.clone(),
                        text.locale,
                        text.name,
                        text.slug,
                        text.description,
                        once(parent.clone().unwrap_or_default()),
                        once(term.org_id.to_string()),
                    ];
                    lines.push(format!("{} {}", term.kind, depth(term.id)), &cells)?;
                }
            }
        }
        Ok(lines.file(&TERM_COLUMNS))
    }
}

/// Slug của các trang cha.
async fn parent_slugs<D: Handle<Access = InTenant>>(
    read: &D,
    rows: &[Entry],
) -> Result<HashMap<Uuid, String>, Error> {
    let ids: BTreeSet<Uuid> = rows.iter().filter_map(|entry| entry.parent_id).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let find = read.find::<EntryListing>().filter(EntryListing::ID.is_in(ids));
    let found: Vec<(Uuid, String)> =
        find.select((EntryListing::ID, EntryListing::SLUG)).all().await?;
    Ok(found.into_iter().collect())
}

/// Khoá chuyên mục và khoá thẻ của từng mục, theo thứ tự gắn.
async fn entry_terms<D: Handle<Access = InTenant>>(
    read: &D,
    rows: &[Entry],
    default: &str,
) -> Result<HashMap<Uuid, (Vec<String>, Vec<String>)>, Error> {
    let ids: Vec<Uuid> = rows.iter().map(|entry| entry.id).collect();
    let find = read.find::<EntryTerm>().filter(EntryTerm::ENTRY_ID.is_in(ids));
    let links = find.order_asc(EntryTerm::SORT_ORDER).all().await?;
    let texts = texts_of(read, links.iter().map(|link| link.term_id).collect(), default).await?;
    let mut terms: HashMap<Uuid, (Vec<String>, Vec<String>)> = HashMap::new();
    for link in links {
        let Some(text) = texts.get(&link.term_id).and_then(|texts| texts.first()) else { continue };
        let (categories, tags) = terms.entry(link.entry_id).or_default();
        let list = if text.kind == TermKind::Category.as_str() { categories } else { tags };
        list.push(key_of(text, default));
    }
    Ok(terms)
}

/// Chữ của các term `ids`: ngôn ngữ mặc định trước (chữ đầu tiên cho khoá, `key_of`), rồi theo mã.
async fn texts_of<D: Handle<Access = InTenant>>(
    read: &D,
    ids: BTreeSet<Uuid>,
    default: &str,
) -> Result<HashMap<Uuid, Vec<TermText>>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let find = read.find::<TermText>().filter(TermText::TERM_ID.is_in(ids));
    let mut grouped: HashMap<Uuid, Vec<TermText>> = HashMap::new();
    for text in find.order_asc(TermText::LOCALE).all().await? {
        grouped.entry(text.term_id).or_default().push(text);
    }
    for texts in grouped.values_mut() {
        texts.sort_by_key(|text| text.locale != default);
    }
    Ok(grouped)
}
