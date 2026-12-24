//! Đọc công khai cho website (không cần đăng nhập): danh sách bài đã đăng, trang chuyên mục / thẻ và trang tác giả. Chỉ đọc BẢN ĐÃ ĐĂNG (`content_published`, `content_seo` bản `published`), không bao giờ
//! đọc bản nháp; không rơi về ngôn ngữ khác.
//!
//! Địa chỉ của mọi thứ trả ra theo quy ước của website (`addresses.rs`). Tra một địa chỉ (`resolve`): `public_resolve.rs`.
//!
//! Phần đọc kèm (chuyên mục / thẻ, tác giả, ảnh đại diện, bản dịch) nạp theo lô ở `public_load.rs`: số truy vấn không
//! tăng theo số bài của trang.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::addresses::{Address, AddressBook, Place, scope_of};
use crate::api::SiteChoice;
use crate::authors::{Author, EntryAuthor};
use crate::config;
use crate::images::{self, FilesApi, Images};
use crate::public_load::{self, Decorations, EntryTerms};
use crate::publish::Published;
use crate::redirects::RedirectService;
use crate::restrictions::shown;
use crate::seo::SeoRow;
use crate::service::EntryKind;
use crate::sites::{self, Site, SiteDirectory};
use crate::terms_model::{EntryTerm, Term, TermKind, TermText};
use crate::terms_read::{carries_live_post, live_posts, subtree};

// ---- bản ghi chỉ đọc -----------------------------------------------------------------------------------------------

/// Cùng bảng `content_published`, mọi cột trừ `body`: danh sách không kéo thân bài (tới 512 KiB mỗi mục). Chỉ đọc.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_published", scope = tenant)]
pub(crate) struct PublishedListing {
    #[record(primary_key)]
    pub entry_id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    pub kind: String,
    pub locale: String,
    pub title: String,
    pub slug: String,
    pub path: String,
    pub excerpt: String,
    pub word_count: i32,
    pub reading_time_minutes: i32,
    pub published_at: Timestamp,
    pub updated_at: Timestamp,
    /// Nhãn AI của bản đã đăng (`ai_label.rs`).
    pub ai_label: String,
    pub ai_reviewed: bool,
    /// Cột tìm kiếm (`search.rs`); chỉ để lọc `q`.
    pub search_folded: String,
    /// Mục đang bị ẩn vì lý do pháp lý: mọi đường đọc công khai phải bỏ dòng này (`restrictions::shown`).
    pub restricted: bool,
}

// ---- kết quả -------------------------------------------------------------------------------------------------------

/// Một bài / trang đã đăng, đủ để dựng trang.
#[derive(Debug, Clone)]
pub(crate) struct PublicEntry {
    pub published: Published,
    pub place: Place,
    pub terms: EntryTerms,
    pub authors: Vec<Author>,
    /// SEO bản đã đăng; `None`: chưa đặt.
    pub seo: Option<SeoRow>,
    /// Bản dịch ĐÃ ĐĂNG khác cùng nhóm (ngôn ngữ còn bật): (ngôn ngữ, địa chỉ), sắp theo ngôn ngữ.
    pub translations: Vec<(String, Place)>,
}

impl PublicEntry {
    /// ID mọi ảnh câu trả lời nhắc tới: chia sẻ, đại diện, trong thân bài, chân dung tác giả.
    pub(crate) fn image_ids(&self) -> Vec<Uuid> {
        let seo = self.seo.iter().flat_map(|seo| [seo.og_file_id, seo.featured_file_id]);
        let photos = self.authors.iter().map(|author| author.photo_file_id);
        let mut ids: Vec<Uuid> = seo.chain(photos).flatten().collect();
        ids.extend(crate::body::image_ids(&self.published.body));
        ids
    }
}

impl PublicSummary {
    /// ID mọi ảnh của một bài trong danh sách: đại diện, chân dung tác giả.
    pub(crate) fn image_ids(&self) -> impl Iterator<Item = Uuid> {
        self.authors.iter().filter_map(|author| author.photo_file_id).chain(self.featured_file_id)
    }
}

/// Một bài trong danh sách.
#[derive(Debug, Clone)]
pub(crate) struct PublicSummary {
    pub listing: PublishedListing,
    pub place: Place,
    pub terms: EntryTerms,
    pub authors: Vec<Author>,
    pub featured_file_id: Option<Uuid>,
}

/// Một chuyên mục / thẻ đang hiện, trong ngôn ngữ hỏi.
#[derive(Debug, Clone)]
pub(crate) struct TermView {
    pub text: TermText,
    pub place: Place,
}

/// Trang chuyên mục / thẻ: term (tên trong ngôn ngữ hỏi) và một trang bài.
#[derive(Debug, Clone)]
pub(crate) struct TermPage {
    pub term: TermView,
    pub entries: Page<PublicSummary>,
}

/// Trang tác giả: hồ sơ và một trang bài.
#[derive(Debug, Clone)]
pub(crate) struct AuthorPage {
    pub author: Author,
    pub entries: Page<PublicSummary>,
}

/// Lọc danh sách bài đã đăng.
#[derive(Debug, Clone)]
pub(crate) struct ListFilter {
    pub kind: EntryKind,
    pub term: Option<Uuid>,
    pub author: Option<Uuid>,
    /// Chữ tìm trong tiêu đề / tóm tắt ĐÃ ĐĂNG, đã chuẩn hoá bằng `search::query` (`None`: không lọc).
    pub q: Option<String>,
}

// ---- service -------------------------------------------------------------------------------------------------------

pub(crate) struct PublicService {
    book: AddressBook,
    redirects: Arc<RedirectService>,
    /// Website theo `site=<khoá>` (C16).
    sites: Arc<SiteDirectory>,
    files: FilesApi,
}

impl PublicService {
    pub(crate) fn new(
        book: AddressBook,
        redirects: Arc<RedirectService>,
        sites: Arc<SiteDirectory>,
        files: FilesApi,
    ) -> Self {
        PublicService { book, redirects, sites, files }
    }

    pub(crate) fn redirects(&self) -> &RedirectService {
        &self.redirects
    }

    /// Địa chỉ công khai của các ảnh `ids`, một lần hỏi cho cả câu trả lời (`images.rs`).
    pub(crate) async fn images(
        &self,
        tenant: &TenantContext,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<Images, Error> {
        images::public_images(&self.files, tenant, ids).await
    }

    /// Website mà request hỏi (`None`: cả khách). Khoá không có: 404 `content.site_not_found`.
    pub(crate) async fn site(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
    ) -> Result<Option<Site>, Error> {
        self.sites.resolve(tenant, site).await
    }

    /// Quy ước địa chỉ và ngôn ngữ của website `site` (`None`: của cả khách).
    pub(crate) async fn address(
        &self,
        tenant: &TenantContext,
        site: Option<&Site>,
    ) -> Result<Address, Error> {
        self.book.site(tenant, site).await
    }

    /// Danh sách bài đã đăng ở ngôn ngữ `locale`, mới đăng trước (`order=asc`: cũ trước).
    /// Có `site`: chỉ mục của nút website đó và các nút trên.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: &str,
        filter: ListFilter,
        request: &PageRequest,
    ) -> Result<Page<PublicSummary>, Error> {
        let site = self.site(tenant, site).await?;
        self.list_in(tenant, site.as_ref(), locale, filter, request).await
    }

    /// Như [`list`](Self::list) với website đã tra (feed tra website một lần cho cả việc).
    pub(crate) async fn list_in(
        &self,
        tenant: &TenantContext,
        site: Option<&Site>,
        locale: &str,
        filter: ListFilter,
        request: &PageRequest,
    ) -> Result<Page<PublicSummary>, Error> {
        let address = self.address(tenant, site).await?;
        let locale = checked_locale(&address, locale)?;
        let read = tenant.db().read();
        // Lọc theo chuyên mục là lọc theo cả cây con của nó.
        let terms = match filter.term {
            Some(term) => Some(subtree(&read, term).await?),
            None => None,
        };
        list_published(&read, site, &locale, filter, terms, request, &address).await
    }

    /// Trang chuyên mục / thẻ: term `kind` (`category` / `tag`) có slug `slug` ở ngôn ngữ `locale`, và các bài viết
    /// đã đăng mang nó hay chuyên mục dưới nó (mọi cấp). Không có tên ở ngôn ngữ đó, hay chưa bài viết nào ĐANG ĐĂNG ở
    /// ngôn ngữ đó trong cây con của nó: 404 — term làm sẵn cho bài nháp (thẻ sản phẩm sắp ra mắt) không lộ ra website.
    pub(crate) async fn term_page(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: &str,
        kind: &str,
        slug: &str,
        request: &PageRequest,
    ) -> Result<TermPage, Error> {
        let site = self.site(tenant, site).await?;
        let site = site.as_ref();
        let address = self.address(tenant, site).await?;
        let locale = checked_locale(&address, locale)?;
        let known = [TermKind::Category.as_str(), TermKind::Tag.as_str()];
        if !known.contains(&kind) {
            return Err(term_not_found(kind, slug));
        }
        let read = tenant.db().read();
        let (term, terms) = live_term(&read, site, &address, &locale, kind, TermKey::Slug(slug))
            .await?
            .ok_or_else(|| term_not_found(kind, slug))?;
        let filter = ListFilter { kind: EntryKind::Post, term: None, author: None, q: None };
        let entries =
            list_published(&read, site, &locale, filter, Some(terms), request, &address).await?;
        Ok(TermPage { term, entries })
    }

    /// Trang tác giả: hồ sơ có slug `slug` và các bài viết đã đăng của họ ở ngôn ngữ `locale`. Tác giả chưa có bài
    /// nào ĐANG ĐĂNG ở ngôn ngữ đó: 404 — hồ sơ của người chỉ có bản nháp không lộ ra website.
    pub(crate) async fn author_page(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: &str,
        slug: &str,
        request: &PageRequest,
    ) -> Result<AuthorPage, Error> {
        let site = self.site(tenant, site).await?;
        let site = site.as_ref();
        let address = self.address(tenant, site).await?;
        let locale = checked_locale(&address, locale)?;
        let read = tenant.db().read();
        // Một câu: slug không có và tác giả chưa có bài viết đang đăng ở ngôn ngữ này trả 404 như nhau, cùng số truy
        // vấn.
        let chain = sites::chain(site);
        let posts = live_posts(&read, std::slice::from_ref(&locale), chain.as_deref());
        let mut find = read.find::<Author>().filter(Author::SLUG.eq(slug.to_owned())).filter(
            Author::ID.exists_in(
                read.sub(EntryAuthor::ID).filter(EntryAuthor::ENTRY_ID.in_sub(posts)),
                EntryAuthor::AUTHOR_ID,
            ),
        );
        if let Some(chain) = chain {
            find = find.filter(Author::ORG_ID.is_in(chain));
        }
        let author = find.one().await?.ok_or_else(|| author_not_found(slug))?;
        let filter =
            ListFilter { kind: EntryKind::Post, term: None, author: Some(author.id), q: None };
        let entries = list_published(&read, site, &locale, filter, None, request, &address).await?;
        Ok(AuthorPage { author, entries })
    }
}

/// Chuyên mục / thẻ cần tìm.
#[derive(Debug, Clone, Copy)]
pub(crate) enum TermKey<'a> {
    Slug(&'a str),
    Id(Uuid),
}

/// Chuyên mục / thẻ loại `kind` ĐANG HIỆN trên website ở ngôn ngữ `locale`, kèm id mọi chuyên mục trong cây con của nó: có tên
/// ở ngôn ngữ đó, và ít nhất một bài viết đang đăng ở ngôn ngữ đó trong cây con.
///
/// Không có tên vẫn chạy đủ các truy vấn (id rỗng): term chưa có bài đang đăng và term không có cho cùng kết quả, cùng số truy
/// vấn (không đếm truy vấn mà đoán được term của bài nháp).
pub(crate) async fn live_term(
    read: &TenantRead<'_>,
    site: Option<&Site>,
    address: &Address,
    locale: &str,
    kind: &str,
    key: TermKey<'_>,
) -> Result<Option<(TermView, Vec<Uuid>)>, Error> {
    let chain = sites::chain(site);
    let mut find = read
        .find::<TermText>()
        .filter(TermText::KIND.eq(kind.to_owned()))
        .filter(TermText::LOCALE.eq(locale.to_owned()))
        .filter(match key {
            TermKey::Slug(slug) => TermText::SLUG.eq(slug.to_owned()),
            TermKey::Id(id) => TermText::TERM_ID.eq(id),
        });
    if let Some(chain) = &chain {
        // Term của nút website và các nút trên (bảng chữ không có nút: câu con trên `content_term`, theo khoá chính).
        find = find.filter(
            TermText::TERM_ID.in_sub(read.sub(Term::ID).filter(Term::ORG_ID.is_in(chain.clone()))),
        );
    }
    let found = find.one().await?;
    let root = found.as_ref().map_or_else(Uuid::nil, |text| text.term_id);
    let terms = subtree(read, root).await?;
    let live = read
        .find::<Term>()
        .filter(Term::ID.is_in(terms.clone()))
        .filter(carries_live_post(read, &[locale.to_owned()], chain.as_deref()))
        .exists()
        .await?;
    Ok(found.filter(|_| live).map(|text| {
        let place = address.place(locale, scope_of(kind), &format!("/{}", text.slug));
        (TermView { text, place }, terms)
    }))
}

/// Một trang bài đã đăng theo `filter`, sắp theo (`published_at`, id) — index `content_published_list_idx`
/// `(tenant_id, locale, kind, published_at, entry_id)` (m0016) khớp cả lọc lẫn sắp. Lọc tác giả và lọc một term là
/// `EXISTS` tương quan (không `IN`: SQLite dựng cả kết quả câu con cho mỗi trang) đi theo unique `(tenant_id, entry_id,
/// term_id)` / `(tenant_id, entry_id, author_id)` của bảng nối — chỉ tra các dòng của trang. `terms` là cây con của
/// chuyên mục đang lọc ([`subtree`]): bài mang BẤT KỲ term nào trong đó, mỗi bài một dòng; nhiều term thì dùng `IN`
/// (xem ở dưới), đổi lại mỗi trang đọc mọi dòng nối của cây một lần.
async fn list_published(
    read: &TenantRead<'_>,
    site: Option<&Site>,
    locale: &str,
    filter: ListFilter,
    terms: Option<Vec<Uuid>>,
    request: &PageRequest,
    address: &Address,
) -> Result<Page<PublicSummary>, Error> {
    let mut find = read
        .find::<PublishedListing>()
        .filter(PublishedListing::LOCALE.eq(locale.to_owned()))
        .filter(PublishedListing::KIND.eq(filter.kind.as_str().to_owned()))
        .filter(shown());
    if let Some(chain) = sites::chain(site) {
        // Nút của website và các nút trên: vài giá trị, lọc ngay trên index (`org_id` ở cuối index m0013).
        find = find.filter(PublishedListing::ORG_ID.is_in(chain));
    }
    match terms.as_deref() {
        None => {}
        // Một term (thẻ, chuyên mục không có con).
        Some(&[term]) => {
            find = find.filter(PublishedListing::ENTRY_ID.exists_in(
                read.sub(EntryTerm::ID).filter(EntryTerm::TERM_ID.eq(term)),
                EntryTerm::ENTRY_ID,
            ));
        }
        // Cả cây con: `IN` chứ không `EXISTS`. Với `EXISTS`, SQLite dò từng term cho từng bài duyệt qua (số bài × số
        // chuyên mục: vài giây một trang khi cây lớn mà bài ít); `IN` dựng tập bài của cây một lần.
        Some(all) => {
            find = find.filter(PublishedListing::ENTRY_ID.in_sub(
                read.sub(EntryTerm::ENTRY_ID).filter(EntryTerm::TERM_ID.is_in(all.to_vec())),
            ));
        }
    }
    if let Some(author) = filter.author {
        find = find.filter(PublishedListing::ENTRY_ID.exists_in(
            read.sub(EntryAuthor::ID).filter(EntryAuthor::AUTHOR_ID.eq(author)),
            EntryAuthor::ENTRY_ID,
        ));
    }
    if let Some(q) = &filter.q {
        // Tìm trên cột chuẩn hoá của BẢN ĐÃ ĐĂNG (chữ của bản nháp chưa đăng không lộ qua tìm kiếm); `LIKE '%…%'`
        // lọc thêm các dòng index m0016 duyệt, cùng câu trang, không thêm truy vấn (`search.rs`).
        find = find.filter(PublishedListing::SEARCH_FOLDED.contains_verbatim(q));
    }
    let page = find
        .page_by_keyed(
            PublishedListing::PUBLISHED_AT,
            |row| row.published_at,
            PublishedListing::ENTRY_ID,
            |row| row.entry_id,
            request,
        )
        .await?;
    let ids: Vec<Uuid> = page.data.iter().map(|row| row.entry_id).collect();
    let Decorations { mut terms, mut authors } =
        public_load::decorations(read, site, address, &ids, locale).await?;
    let mut featured = public_load::featured_images(read, &ids).await?;
    let data = page
        .data
        .into_iter()
        .map(|listing| PublicSummary {
            place: address.place(locale, scope_of(&listing.kind), &listing.path),
            terms: terms.remove(&listing.entry_id).unwrap_or_default(),
            authors: authors.remove(&listing.entry_id).unwrap_or_default(),
            featured_file_id: featured.remove(&listing.entry_id).flatten(),
            listing,
        })
        .collect();
    Ok(Page { data, pagination: page.pagination })
}

/// Ngôn ngữ hỏi: đúng dạng (400 `content.public_locale_invalid`), khách đang bật (400 `content.locale_not_allowed`), website có
/// phục vụ (404 `content.public_locale_not_found`: với website này nó như không có).
pub(crate) fn checked_locale(address: &Address, raw: &str) -> Result<String, Error> {
    let locale = raw.trim();
    if !config::is_locale(locale) {
        return Err(locale_invalid(locale));
    }
    if address.locales.is_elsewhere(locale) {
        return Err(locale_not_found(locale));
    }
    if !address.locales.allows(locale) {
        return Err(address.locales.not_allowed(locale));
    }
    Ok(locale.to_owned())
}

// `code` là hợp đồng với client và là i18n key; bản tiếng Việt ở `locales/vi.json`, mô tả ở `ERRORS.md`.

fn locale_invalid(locale: &str) -> Error {
    Error::bad_request(
        "content.public_locale_invalid",
        "`{locale}` is not a language code; send one such as `vi` or `en-US`.",
    )
    .with_param("locale", locale)
}

fn locale_not_found(locale: &str) -> Error {
    Error::not_found(
        "content.public_locale_not_found",
        "This website has no content in the language `{locale}`.",
    )
    .with_param("locale", locale)
}

/// 451 (RFC 7725) cho người đọc: không nói lý do, căn cứ hay cơ quan nào yêu cầu, không nhắc lại địa chỉ.
pub(crate) fn restricted() -> Error {
    Error::new(
        ErrorKind::UnavailableForLegalReasons,
        "content.public_restricted",
        "This content is not available for legal reasons.",
    )
}

fn term_not_found(kind: &str, slug: &str) -> Error {
    Error::not_found(
        "content.public_term_not_found",
        "No {kind} with the slug `{slug}` in this language.",
    )
    .with_param("kind", kind)
    .with_param("slug", slug)
}

fn author_not_found(slug: &str) -> Error {
    Error::not_found(
        "content.public_author_not_found",
        "No author with the slug `{slug}` has a published post in this language.",
    )
    .with_param("slug", slug)
}
