//! Xuất bài, trang, chuyên mục, thẻ qua khung xuất của core (`POST /kernel/exports`): chạy nền, kiểm lại người xuất trước mỗi trang, giữ
//! file, chặn công thức. Cùng cột với file nhập, nên xuất rồi nhập lại không đổi gì. Chỉ lấy thứ trong phạm vi đọc của người xuất.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{ExportColumn, ExportContext, ExportHandler, ExportRow, Exporter};
use autoxide_kernel::imports::ColumnKind;
use autoxide_kernel::module::StartContext;
use autoxide_kernel::pagination::{Order, Page, PageRequest};
use uuid::Uuid;

use super::Sheets;
use super::terms::key_of;
use crate::entity::{Entry, EntryListing};
use crate::http::version;
use crate::permissions::CONTENT_READ;
use crate::service::EntryKind;
use crate::terms::{EntryTerm, Term, TermKind, TermText};

/// Đứng trước phiên bản trong ô: chỉ có số thì bảng tính lưu lại thành `1.79E+15` và mất phiên bản.
pub(super) const VERSION_PREFIX: &str = "v";
/// Số mục đọc mỗi lượt, ít hơn mức core hỏi: mỗi thân bài có thể tới 512 KiB.
const BATCH: u32 = 50;

/// Cột của file bài và trang, xuất lẫn nhập.
pub(super) const ENTRY_COLUMNS: [ExportColumn; 12] = [
    ExportColumn::text("kind", "`post` or `page`."),
    ExportColumn::text("locale", "Language."),
    ExportColumn::text(
        "slug",
        "Last part of the address; with `kind` and `locale` it says which entry a row is.",
    ),
    ExportColumn::text("parent", "Slug of the parent page."),
    ExportColumn::text("title", "Title of the draft."),
    ExportColumn::text("excerpt", "Excerpt of the draft."),
    ExportColumn::text("body", "Body of the draft, the JSON document of the REST API."),
    ExportColumn::text("categories", "Keys of the categories, separated by `|`."),
    ExportColumn::text("tags", "Keys of the tags, separated by `|`."),
    ExportColumn::new("org_id", ColumnKind::Uuid, "Organization unit of the entry."),
    ExportColumn::text("status", "`draft`, `published` or `archived`; ignored when read back."),
    ExportColumn::text(
        "version",
        "Version of the draft: read back, it refuses to overwrite a later change.",
    ),
];

/// Cột của file chuyên mục và thẻ, xuất lẫn nhập.
pub(super) const TERM_COLUMNS: [ExportColumn; 8] = [
    ExportColumn::text("kind", "`category` or `tag`."),
    ExportColumn::text(
        "term",
        "Key: the slug in the default language, or `en:slug` for one without a name in it.",
    ),
    ExportColumn::text("locale", "Language of the texts of the row."),
    ExportColumn::text("name", "Name."),
    ExportColumn::text("slug", "Last part of the address."),
    ExportColumn::text("description", "Description."),
    ExportColumn::text("parent", "Key of the parent category, on the first row of a category."),
    ExportColumn::new("org_id", ColumnKind::Uuid, "Organization unit, on the first row."),
];

const POSTS: Exporter = Exporter::new(
    "content.posts",
    "The posts you may read, drafts included, one per row.",
    CONTENT_READ.permission(),
    &ENTRY_COLUMNS,
);
const PAGES: Exporter = Exporter::new(
    "content.pages",
    "The pages you may read, drafts included, one per row.",
    CONTENT_READ.permission(),
    &ENTRY_COLUMNS,
);
const CATEGORIES: Exporter = Exporter::new(
    "content.categories",
    "The categories you may read, one row for each language.",
    CONTENT_READ.permission(),
    &TERM_COLUMNS,
);
const TAGS: Exporter = Exporter::new(
    "content.tags",
    "The tags you may read, one row for each language.",
    CONTENT_READ.permission(),
    &TERM_COLUMNS,
);

pub(crate) fn exporters() -> [Exporter; 4] {
    [POSTS, PAGES, CATEGORIES, TAGS]
}

/// Tên các cột, như dòng đầu của file.
pub(super) fn names<const N: usize>(columns: &[ExportColumn; N]) -> [&'static str; N] {
    columns.each_ref().map(ExportColumn::name)
}

/// Đăng ký phần đọc của từng exporter.
pub(super) fn start(context: &mut StartContext<'_>, sheets: &Arc<Sheets>) -> Result<(), Error> {
    for (exporter, kind) in [(POSTS, EntryKind::Post), (PAGES, EntryKind::Page)] {
        context.export_handler(&exporter, Arc::new(Entries { sheets: sheets.clone(), kind }))?;
    }
    for (exporter, kind) in [(CATEGORIES, TermKind::Category), (TAGS, TermKind::Tag)] {
        context.export_handler(&exporter, Arc::new(Terms { sheets: sheets.clone(), kind }))?;
    }
    Ok(())
}

/// Trang `page` với cỡ [`BATCH`].
fn smaller(page: &PageRequest) -> PageRequest {
    let first = PageRequest::first(BATCH.min(page.limit()), Order::Asc);
    page.cursor().map_or(first.clone(), |cursor| first.after(cursor))
}

struct Entries {
    sheets: Arc<Sheets>,
    kind: EntryKind,
}

#[autoxide_kernel::async_trait]
impl ExportHandler for Entries {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        const NO_OWNER: Option<Col<Entry, Uuid>> = None;
        let tenant = context.tenant();
        let scope = context.principal().scope(&CONTENT_READ, Entry::ORG_ID, NO_OWNER)?;
        let locales = self.sheets.entries.locales().for_tenant(tenant).await?;
        // `read_latest`: phiên bản trong file dẫn tới lệnh ghi lúc nhập lại.
        let read = tenant.db().read_latest();
        let entries = read
            .find::<Entry>()
            .filter(scope)
            .filter(Entry::KIND.eq(self.kind.as_str().to_owned()))
            .page(Entry::ID, &smaller(page))
            .await?;
        let parents = parent_slugs(&read, &entries.data).await?;
        let mut terms = entry_terms(&read, &entries.data, locales.default_locale()).await?;
        Ok(entries.map(|entry| {
            let (categories, tags) = terms.remove(&entry.id).unwrap_or_default();
            let parent = entry.parent_id.and_then(|id| parents.get(&id)).cloned();
            ExportRow::new()
                .with("kind", entry.kind)
                .with("locale", entry.locale)
                .with("slug", entry.slug)
                .with("parent", parent)
                .with("title", entry.title)
                .with("excerpt", entry.excerpt)
                .with("body", entry.body)
                .with("categories", categories.join("|"))
                .with("tags", tags.join("|"))
                .with("org_id", entry.org_id)
                .with("status", entry.status)
                .with("version", format!("{VERSION_PREFIX}{}", version(entry.updated_at)))
        }))
    }
}

struct Terms {
    sheets: Arc<Sheets>,
    kind: TermKind,
}

#[autoxide_kernel::async_trait]
impl ExportHandler for Terms {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        const NO_OWNER: Option<Col<Term, Uuid>> = None;
        let tenant = context.tenant();
        let scope = context.principal().scope(&CONTENT_READ, Term::ORG_ID, NO_OWNER)?;
        let locales = self.sheets.terms.book().locales().for_tenant(tenant).await?;
        let default = locales.default_locale();
        let read = tenant.db().read_latest();
        let terms = read
            .find::<Term>()
            .filter(scope)
            .filter(Term::KIND.eq(self.kind.as_str().to_owned()))
            .page(Term::ID, &smaller(page))
            .await?;
        let ids = terms.data.iter().flat_map(|term| [Some(term.id), term.parent_id]).flatten();
        let mut texts = texts_of(&read, ids.collect(), default).await?;
        let keys: HashMap<Uuid, String> = texts
            .iter()
            .filter_map(|(id, texts)| Some((*id, key_of(texts.first()?, default))))
            .collect();
        let mut rows = Vec::new();
        for term in terms.data {
            let key = keys.get(&term.id).cloned().unwrap_or_default();
            let parent = term.parent_id.and_then(|id| keys.get(&id)).cloned();
            for (at, text) in texts.remove(&term.id).unwrap_or_default().into_iter().enumerate() {
                let row = ExportRow::new()
                    .with("kind", term.kind.clone())
                    .with("term", key.clone())
                    .with("locale", text.locale)
                    .with("name", text.name)
                    .with("slug", text.slug)
                    .with("description", text.description);
                // Thứ của cả chuyên mục chỉ ở dòng đầu: sửa một ô thì không dòng nào phía sau nói khác.
                rows.push(if at == 0 {
                    row.with("parent", parent.clone()).with("org_id", term.org_id)
                } else {
                    row
                });
            }
        }
        Ok(Page { data: rows, pagination: terms.pagination })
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
