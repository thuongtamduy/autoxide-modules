//! Xuất bài, trang, chuyên mục, thẻ qua khung xuất của core (`POST /api/v1/kernel/exports`, tool `kernel.create_export`): `content.entries`,
//! `content.terms`. Core lo job, kiểm lại người xuất trước mỗi trang, giữ và xoá file, chỉ người tạo tải được. Ở đây chỉ dựng dòng.
//!
//! - Cùng cột với file nhập, nên xuất rồi nhập lại không đổi gì.
//! - Chỉ lấy thứ trong phạm vi đọc của người xuất; bộ lọc là điều kiện THÊM bên cạnh phạm vi đó, không bao giờ thay nó. ID lạ hay của chi nhánh
//!   khác thì ra file không dòng nào, không phải lỗi.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::pagination::{Order, Page, PageRequest};
use modules_common::csv;
use uuid::Uuid;

use super::Sheets;
use super::terms::key_of;
use crate::entity::{Entry, EntryListing};
use crate::http::version;
use crate::permissions::CONTENT_READ;
use crate::publish::{ARCHIVED, DRAFT, PUBLISHED};
use crate::service::EntryKind;
use crate::terms::{EntryTerm, Term, TermKind, TermText};

/// Đứng trước phiên bản trong ô: chỉ có số thì bảng tính lưu lại thành `1.79E+15` và mất phiên bản.
pub(super) const VERSION_PREFIX: &str = "v";
/// Số mục đọc mỗi trang: mỗi thân bài có thể tới 512 KiB.
const BATCH: u32 = 50;

/// Cột của file bài và trang; file nhập (`entries.rs`) đọc đúng các tên này.
pub(super) const ENTRY_COLUMNS: [ExportColumn; 12] = [
    ExportColumn::text("kind", "`post` or `page`."),
    ExportColumn::text("locale", "Language."),
    ExportColumn::text(
        "slug",
        "Last part of the address: with the kind and the language, what a row is matched by.",
    ),
    ExportColumn::text("parent", "Slug of the page above it; for pages only."),
    ExportColumn::text("title", "Title of the draft."),
    ExportColumn::text("excerpt", "Short text of the draft."),
    ExportColumn::text("body", "Body of the draft: the JSON document of the REST API."),
    ExportColumn::text(
        "categories",
        "Keys of its categories, separated by `|`: the slug in the default language, or `en:slug` for one without a name in it.",
    ),
    ExportColumn::text("tags", "Keys of its tags, as in `categories`."),
    ExportColumn::text("org_id", "Organization unit it belongs to."),
    ExportColumn::text(
        "status",
        "`draft`, `published` or `archived`; ignored when the file is read back.",
    ),
    ExportColumn::text(
        "version",
        "Version when exported: reading the file back refuses a row changed since then.",
    ),
];

/// Cột của file chuyên mục và thẻ; file nhập (`terms.rs`) đọc đúng các tên này.
pub(super) const TERM_COLUMNS: [ExportColumn; 8] = [
    ExportColumn::text("kind", "`category` or `tag`."),
    ExportColumn::text(
        "term",
        "Its key, what a row is matched by: the slug in the default language, or `en:slug` for one without a name in it.",
    ),
    ExportColumn::text("locale", "Language of the texts of the row."),
    ExportColumn::text("name", "Name."),
    ExportColumn::text("slug", "Last part of the address."),
    ExportColumn::text("description", "Description."),
    ExportColumn::text(
        "parent",
        "Key of the category above it; on the first row of a category only.",
    ),
    ExportColumn::text(
        "org_id",
        "Organization unit it belongs to; on the first row of a category or tag only.",
    ),
];

const KINDS: [&str; 2] = [EntryKind::Post.as_str(), EntryKind::Page.as_str()];
const STATUSES: [&str; 3] = [DRAFT, PUBLISHED, ARCHIVED];
const TERM_KINDS: [&str; 2] = [TermKind::Category.as_str(), TermKind::Tag.as_str()];

const ORG: ExportFilter = ExportFilter::uuid(
    "org_id",
    "Only what belongs to exactly this unit, not to the ones below it.",
);
const ENTRY_FILTERS: [ExportFilter; 6] = [
    ExportFilter::choice("kind", &KINDS, "Only posts, or only pages."),
    ExportFilter::text("locale", "Only this language, such as `vi`.").max_length(35),
    ExportFilter::choice("status", &STATUSES, "Only entries in this status."),
    ORG,
    ExportFilter::date("created_from", "Only entries created on this day (UTC) or later."),
    ExportFilter::date("created_to", "Only entries created on this day (UTC) or earlier.")
        .not_before("created_from"),
];
const TERM_FILTERS: [ExportFilter; 2] =
    [ExportFilter::choice("kind", &TERM_KINDS, "Only categories, or only tags."), ORG];

pub(super) const ENTRIES: Exporter = Exporter::new(
    "content.entries",
    "The posts and pages you may read, with the bodies of their drafts, one per row. SEO fields, images and authors are not in the file. `POST /content/entries/import` reads it back, at most 500 rows at a time.",
    CONTENT_READ.permission(),
    &ENTRY_COLUMNS,
)
.filters(&ENTRY_FILTERS);

pub(super) const TERMS: Exporter = Exporter::new(
    "content.terms",
    "The categories and tags you may read, one row for each language. `POST /content/terms/import` reads the file back, at most 500 rows at a time.",
    CONTENT_READ.permission(),
    &TERM_COLUMNS,
)
.filters(&TERM_FILTERS);

/// Tên các cột của `columns`.
pub(super) fn names(columns: &[ExportColumn]) -> Vec<&'static str> {
    columns.iter().map(ExportColumn::name).collect()
}

/// Các ô `cells`, theo thứ tự cột, thành một dòng.
fn row(columns: &[ExportColumn], cells: Vec<String>) -> ExportRow {
    let cells = columns.iter().zip(cells).filter(|(_, cell)| !cell.is_empty());
    cells
        .fold(ExportRow::new(), |row, (column, cell)| row.with(column.name(), csv::exported(&cell)))
}

/// Trang core xin, nhưng ngắn hơn: con trỏ của trang theo ID không phụ thuộc cỡ trang.
fn smaller(page: &PageRequest) -> PageRequest {
    let request = PageRequest::first(BATCH, Order::Asc);
    match page.cursor() {
        Some(cursor) => request.after(cursor),
        None => request,
    }
}

pub(super) struct EntriesExport(pub(super) Arc<Sheets>);

#[autoxide_kernel::async_trait]
impl ExportHandler for EntriesExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        const NO_OWNER: Option<Col<Entry, Uuid>> = None;
        let principal: &Principal = context.principal();
        let scope = principal.scope(&CONTENT_READ, Entry::ORG_ID, NO_OWNER)?;
        let locales = self.0.entries.locales().for_tenant(context.tenant()).await?;
        // `read_latest`: phiên bản trong file dẫn tới lệnh ghi lúc nhập lại.
        let read = context.tenant().db().read_latest();
        let filters = context.filters();
        let mut find = read.find::<Entry>().filter(scope);
        if let Some(org) = filters.uuid("org_id")? {
            find = find.filter(Entry::ORG_ID.eq(org));
        }
        if let Some(kind) = filters.text("kind")? {
            find = find.filter(Entry::KIND.eq(kind.to_owned()));
        }
        if let Some(locale) = filters.text("locale")? {
            find = find.filter(Entry::LOCALE.eq(locale.to_owned()));
        }
        if let Some(status) = filters.text("status")? {
            find = find.filter(Entry::STATUS.eq(status.to_owned()));
        }
        if let Some(from) = filters.date("created_from")? {
            find = find.filter(Entry::CREATED_AT.gte(from.start_of_day_utc()));
        }
        // Cả ngày cuối. Không có ngày sau nó (năm 9999) thì mọi mục đều trước ngày đó.
        if let Some(after) = filters.date("created_to")?.and_then(|to| to.succ()) {
            find = find.filter(Entry::CREATED_AT.lt(after.start_of_day_utc()));
        }
        let Page { data: rows, pagination } = find.page(Entry::ID, &smaller(page)).await?;
        let parents = parent_slugs(&read, &rows).await?;
        let mut terms = entry_terms(&read, &rows, locales.default_locale()).await?;
        let rows = rows.into_iter().map(|entry| {
            let (categories, tags) = terms.remove(&entry.id).unwrap_or_default();
            let parent = entry.parent_id.and_then(|id| parents.get(&id)).cloned();
            let cells = vec![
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
            row(&ENTRY_COLUMNS, cells)
        });
        Ok(Page { data: rows.collect(), pagination })
    }
}

pub(super) struct TermsExport(pub(super) Arc<Sheets>);

#[autoxide_kernel::async_trait]
impl ExportHandler for TermsExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        const NO_OWNER: Option<Col<Term, Uuid>> = None;
        let principal: &Principal = context.principal();
        let scope = principal.scope(&CONTENT_READ, Term::ORG_ID, NO_OWNER)?;
        let locales = self.0.terms.book().locales().for_tenant(context.tenant()).await?;
        let default = locales.default_locale();
        let read = context.tenant().db().read_latest();
        let filters = context.filters();
        let mut find = read.find::<Term>().filter(scope);
        if let Some(org) = filters.uuid("org_id")? {
            find = find.filter(Term::ORG_ID.eq(org));
        }
        if let Some(kind) = filters.text("kind")? {
            find = find.filter(Term::KIND.eq(kind.to_owned()));
        }
        let Page { data: terms, pagination } = find.page(Term::ID, page).await?;
        let ids = terms.iter().flat_map(|term| [Some(term.id), term.parent_id]).flatten();
        let mut texts = texts_of(&read, ids.collect(), default).await?;
        let keys: HashMap<Uuid, String> = texts
            .iter()
            .filter_map(|(id, texts)| Some((*id, key_of(texts.first()?, default))))
            .collect();
        let mut data = Vec::new();
        for term in terms {
            let own = texts.remove(&term.id).unwrap_or_default();
            let key = keys.get(&term.id).cloned().unwrap_or_default();
            let parent = term.parent_id.and_then(|id| keys.get(&id)).cloned();
            for (at, text) in own.into_iter().enumerate() {
                // Thứ của cả chuyên mục chỉ ở dòng đầu: sửa một ô thì không dòng nào phía sau nói khác.
                let once = |value: String| if at == 0 { value } else { String::new() };
                let cells = vec![
                    term.kind.clone(),
                    key.clone(),
                    text.locale,
                    text.name,
                    text.slug,
                    text.description,
                    once(parent.clone().unwrap_or_default()),
                    once(term.org_id.to_string()),
                ];
                data.push(row(&TERM_COLUMNS, cells));
            }
        }
        Ok(Page { data, pagination })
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
