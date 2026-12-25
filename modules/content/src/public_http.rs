//! Endpoint công khai cho website, dưới `/api/v1/content/public/…`: danh sách bài đã đăng, trang chuyên mục / thẻ, trang
//! tác giả (tra địa chỉ: `public_resolve_http.rs`). Không cần đăng nhập; khách xác định như mọi route công khai của core (tên
//! miền đã xác minh hay header `Autoxide-Tenant`). Chỉ trả trường công khai: không người tạo, không trạng thái nháp,
//! không tài khoản liên kết của tác giả.
//!
//! Cache: thành công trả `Cache-Control: public, no-cache` (`http::PublicCache::revalidate`, như `menus`);
//! lớp cache của kernel đổi nó thành chính sách CDN đã cấu hình (`AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS`, mặc định 60
//! giây) cho request ẩn danh, thêm `Vary` và ETag yếu từ thân (gửi lại `If-None-Match` → 304). 404 / 410 cũng được
//! cache theo cùng chính sách và mang ETag yếu từ mã lỗi và câu lỗi ([`cached_problem`]; theo RFC 9110 không bao giờ
//! thành 304); lỗi khác (400, 422, 500) không cache.

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::http::{Params, Path, PublicCache, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest, Pagination};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::api::SiteChoice;
use crate::api::{PublicImage, PublicImageSize};
use crate::authors::Author;
use crate::http::Kind;
use crate::images::{self, Images};
use crate::public::{
    AuthorPage, ListFilter, PublicEntry, PublicService, PublicSummary, TermPage, TermView,
};
use crate::public_load::{EntryTerms, TermRef};
use crate::seo::SeoRow;
use crate::service::EntryKind;
use crate::terms_seo::{self, TermSeo};
use crate::terms_seo_http::PublicTermSeoResponse;

pub(crate) fn routes(service: Arc<PublicService>) -> Routes {
    routes![list_public_entries, public_term, public_author].with_state(service)
}

/// Kết quả của endpoint công khai. Nhánh `Ok` mang header cache công khai: thành công, và cả 404 / 410 (CDN giữ ngắn,
/// đỡ cho server khi bị dò địa chỉ) — `Result<T, Error>` bên trong tự là một response (thân hay Problem). Nhánh `Err`
/// là lỗi trả như thường, không bao giờ cache (400, 422, 500). Bọc `Result` bên trong `PublicCache` chứ không bọc
/// `Error`: nhánh `Err` giữ đúng kiểu `Error` nhỏ gọn (clippy `result_large_err`).
pub(crate) type Public<T> = Result<PublicCache<Result<T, Error>>, Error>;

/// ETag yếu: dấu vân SHA-256 (16 byte đầu) của `bytes`.
pub(crate) fn weak_etag(bytes: &[u8]) -> String {
    let digest: String =
        Sha256::digest(bytes).iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    format!("W/\"{digest}\"")
}

/// 404 / 410 công khai: cùng `Cache-Control` như 200, kèm ETag (lớp cache của core chỉ tự thêm cho 200). Dùng chung cho
/// mọi endpoint công khai của module.
pub(crate) fn cached_problem<T>(error: Error) -> PublicCache<Result<T, Error>> {
    let etag = weak_etag(error.to_string().as_bytes());
    PublicCache::revalidate(Err(error)).with_etag(Some(etag))
}

pub(crate) fn answer<T>(result: Result<T, Error>) -> Public<T> {
    match result {
        Ok(body) => Ok(PublicCache::revalidate(Ok(body))),
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::Gone | ErrorKind::UnavailableForLegalReasons
            ) =>
        {
            Ok(cached_problem(error))
        }
        Err(error) => Err(error),
    }
}

// ---- response ------------------------------------------------------------------------------------------------------

/// A published post or page, as readers see it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicEntryResponse {
    id: Uuid,
    /// `post` or `page`.
    #[schema(example = "post")]
    kind: String,
    /// Language (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    /// Plain text: escape it when you put it in HTML.
    #[schema(example = "Đường đến Đà Lạt")]
    title: String,
    #[schema(example = "duong-den-da-lat")]
    slug: String,
    /// Address within the website, without the language prefix: a post's starts with the website's prefix for posts
    /// (tenant setting `content.post_prefix` or the website's own, default `/bai-viet`).
    #[schema(example = "/bai-viet/duong-den-da-lat")]
    path: String,
    /// `path` with the language prefix (none for the default language of the website, `/<language>` for the others):
    /// put it in links.
    #[schema(example = "/bai-viet/duong-den-da-lat")]
    href: String,
    /// Short summary, plain text; empty when not set.
    excerpt: String,
    /// The published body: a ProseMirror / Tiptap JSON document. Render every string in it as text, never as HTML.
    #[schema(value_type = Object, example = json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Xin chào."}]}]}))]
    body: Value,
    /// Addresses of the pictures in `body` (its `image` nodes, by their `fileId`). A picture that is not listed is not
    /// public: leave it out.
    body_images: Vec<PublicBodyImageResponse>,
    #[schema(example = 2)]
    word_count: i32,
    /// Minutes to read, rounded up.
    #[schema(example = 1)]
    reading_time_minutes: i32,
    /// Publication date: the first time it was published.
    published_at: Timestamp,
    /// Last time the published version changed.
    updated_at: Timestamp,
    /// Categories, main one first, with their names in this language (a category with no name in it is left out).
    categories: Vec<PublicTermRefResponse>,
    /// Tags, with their names in this language.
    tags: Vec<PublicTermRefResponse>,
    /// Authors in display order.
    authors: Vec<PublicAuthorResponse>,
    /// Search engine and sharing data of the published version.
    seo: PublicSeoResponse,
    /// The other published translations, for `hreflang` links and a language switch: only languages enabled on the
    /// website and published there (no fallback to another language). The entry itself is not listed.
    translations: Vec<PublicTranslationResponse>,
    /// Whether AI made or helped make this version, and whether the website must say so.
    ai: PublicAiResponse,
}

/// A picture in the body of an entry.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicBodyImageResponse {
    /// The `fileId` of the `image` node.
    file_id: Uuid,
    /// Address of the picture, open to everyone; relative to this API when the server has no public address configured.
    #[schema(example = "/api/v1/files/public/0190c6a2-7c1e-7f00-8000-000000000001")]
    url: String,
    /// Width in pixels, `null` (always with `height`) when it is not known.
    #[schema(example = 2400)]
    width: Option<u32>,
    /// Height in pixels.
    #[schema(example = 1600)]
    height: Option<u32>,
    /// The smaller versions that exist now, narrowest first, for a `srcset`.
    sizes: Vec<PublicImageSize>,
}

/// AI disclosure of a published version.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicAiResponse {
    /// `ai_generated` (an AI made most of it), `ai_assisted` (an AI helped: spelling, summary, translation…) or `null`
    /// (no AI label).
    #[schema(example = "ai_generated")]
    label: Option<String>,
    /// Whether a person with `content.publish` published (reviewed) this AI-labelled version. Always `false` for an
    /// author profile, a category, a tag or a banner: they show at once, without a review step.
    reviewed: bool,
    /// Whether the website must show readers a clear notice that the content was made by AI, before or where they
    /// see it (on the content, in its title, description or caption, or in the page around it), kept as long as it is
    /// shown. Required for `ai_generated` (Vietnam: Law on Artificial Intelligence 134/2025/QH15 art. 11(3), Decree
    /// 142/2026/ND-CP art. 18); for `ai_assisted` showing it is up to the website.
    notice_required: bool,
}

impl PublicAiResponse {
    /// Từ nhãn đã lưu (`label`) và cờ đã duyệt; `notice_required` theo luật đang hiệu lực lúc này.
    pub(crate) fn of(label: &str, reviewed: bool) -> Self {
        let label = crate::ai_label::AiLabel::stored(label);
        PublicAiResponse {
            label: (label != crate::ai_label::AiLabel::None).then(|| label.as_str().to_owned()),
            reviewed,
            notice_required: crate::ai_label::notice_required(
                label,
                autoxide_kernel::time::Timestamp::now(),
            ),
        }
    }
}

/// Search engine and sharing data.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicSeoResponse {
    /// Title for search engines; empty: use the entry's title. Plain text.
    meta_title: String,
    /// Description for search engines; empty when not set. Plain text.
    meta_description: String,
    /// Canonical address; empty: the entry's own address. Escape it when you put it in HTML.
    canonical_url: String,
    /// Ask search engines not to index the entry.
    noindex: bool,
    /// Id of the sharing picture (a file of the core file service), or `null`.
    og_file_id: Option<Uuid>,
    /// Address of the sharing picture, open to everyone; relative to this API when the server has no public address
    /// configured. `null`: no picture, or its file is not public.
    og_image_url: Option<String>,
    /// The sharing picture with its sizes; `null` like `og_image_url`.
    og_image: Option<PublicImage>,
    /// Id of the featured picture (a file of the core file service), or `null`.
    featured_file_id: Option<Uuid>,
    /// Address of the featured picture, as `og_image_url`.
    featured_image_url: Option<String>,
    /// The featured picture with its sizes, for a `srcset`; `null` like `featured_image_url`.
    featured_image: Option<PublicImage>,
}

/// Another language of the same content.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicTranslationResponse {
    #[schema(example = "en")]
    locale: String,
    /// Address within the website in that language, without the language prefix.
    #[schema(example = "/bai-viet/the-road-to-da-lat")]
    path: String,
    /// `path` with the language prefix: for links and `hreflang`.
    #[schema(example = "/en/bai-viet/the-road-to-da-lat")]
    href: String,
}

/// A category or tag on an entry.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicTermRefResponse {
    id: Uuid,
    /// Name in the entry's language. Plain text.
    #[schema(example = "Du lịch")]
    name: String,
    /// Slug in the entry's language: `GET /public/terms/{kind}/{slug}` lists its posts.
    #[schema(example = "du-lich")]
    slug: String,
    /// Address of its page within the website, without the language prefix.
    #[schema(example = "/chuyen-muc/du-lich")]
    path: String,
    /// `path` with the language prefix: put it in links.
    #[schema(example = "/chuyen-muc/du-lich")]
    href: String,
}

/// An author profile, as shown on the website.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicAuthorResponse {
    id: Uuid,
    /// Display name. Plain text.
    #[schema(example = "Nguyễn Văn An", extensions(("x-data-class" = json!("personal"))))]
    name: String,
    /// `GET /public/authors/{slug}` shows the author's page.
    #[schema(example = "nguyen-van-an")]
    slug: String,
    /// Short biography, plain text; empty when not set.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    bio: String,
    /// Id of the photo (a file of the core file service), or `null`.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    photo_file_id: Option<Uuid>,
    /// Address of the photo, open to everyone; relative to this API when the server has no public address configured.
    /// `null`: no photo, or its file is not public.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    photo_url: Option<String>,
    /// The photo with its sizes, for a `srcset`; `null` like `photo_url`.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    photo: Option<PublicImage>,
    /// Whether AI made or helped make this profile (name, biography, photo), and whether the website must say so
    /// wherever it shows the biography or the photo.
    ai: PublicAiResponse,
}

/// A published post or page in a list: everything but the body.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicSummaryResponse {
    id: Uuid,
    #[schema(example = "post")]
    kind: String,
    #[schema(example = "vi")]
    locale: String,
    /// Plain text.
    #[schema(example = "Đường đến Đà Lạt")]
    title: String,
    #[schema(example = "duong-den-da-lat")]
    slug: String,
    /// Address within the website, without the language prefix.
    #[schema(example = "/bai-viet/duong-den-da-lat")]
    path: String,
    /// `path` with the language prefix: put it in links.
    #[schema(example = "/bai-viet/duong-den-da-lat")]
    href: String,
    /// Plain text; empty when not set.
    excerpt: String,
    word_count: i32,
    reading_time_minutes: i32,
    published_at: Timestamp,
    updated_at: Timestamp,
    categories: Vec<PublicTermRefResponse>,
    tags: Vec<PublicTermRefResponse>,
    /// Authors in display order.
    authors: Vec<PublicAuthorResponse>,
    /// Id of the featured picture of the published version, or `null`.
    featured_file_id: Option<Uuid>,
    /// Address of the featured picture, open to everyone; relative to this API when the server has no public address
    /// configured. `null`: no picture, or its file is not public.
    featured_image_url: Option<String>,
    /// The featured picture with its sizes, for a `srcset`; `null` like `featured_image_url`.
    featured_image: Option<PublicImage>,
    /// Whether AI made or helped make this version, and whether the website must say so (also in lists).
    ai: PublicAiResponse,
}

/// A category or tag page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicTermPageResponse {
    term: PublicTermResponse,
    /// One page of the published posts that carry it, newest first.
    entries: Vec<PublicSummaryResponse>,
    pagination: Pagination,
}

/// A category or tag in one language.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicTermResponse {
    id: Uuid,
    /// `category` or `tag`.
    #[schema(example = "category")]
    kind: String,
    #[schema(example = "vi")]
    locale: String,
    /// Plain text.
    #[schema(example = "Du lịch")]
    name: String,
    #[schema(example = "du-lich")]
    slug: String,
    /// Address of its page within the website, without the language prefix: under the website's prefix for categories
    /// or tags (tenant settings `content.category_prefix` and `content.tag_prefix`, or the website's own).
    #[schema(example = "/chuyen-muc/du-lich")]
    path: String,
    /// `path` with the language prefix: put it in links.
    #[schema(example = "/chuyen-muc/du-lich")]
    href: String,
    /// Plain text; empty when not set.
    description: String,
    /// Search engine and sharing data of this page.
    seo: PublicTermSeoResponse,
    /// Whether AI made or helped make the name, description or SEO texts in this language, and whether the website must
    /// say so on this page.
    ai: PublicAiResponse,
}

/// An author page.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicAuthorPageResponse {
    author: PublicAuthorResponse,
    /// One page of the author's published posts in this language, newest first.
    entries: Vec<PublicSummaryResponse>,
    pagination: Pagination,
}

impl PublicTermResponse {
    pub(crate) fn of(TermView { text, place }: TermView, seo: TermSeo, images: &Images) -> Self {
        PublicTermResponse {
            seo: PublicTermSeoResponse::of(seo, images),
            ai: PublicAiResponse::of(&text.ai_label, false),
            id: text.term_id,
            kind: text.kind,
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            path: place.path,
            href: place.href,
            description: text.description,
        }
    }
}

fn term_refs(terms: Vec<TermRef>) -> Vec<PublicTermRefResponse> {
    terms
        .into_iter()
        .map(|term| PublicTermRefResponse {
            id: term.id,
            name: term.name,
            slug: term.slug,
            path: term.place.path,
            href: term.place.href,
        })
        .collect()
}

fn split_terms(terms: EntryTerms) -> (Vec<PublicTermRefResponse>, Vec<PublicTermRefResponse>) {
    (term_refs(terms.categories), term_refs(terms.tags))
}

impl PublicAuthorResponse {
    fn of(author: Author, images: &Images) -> Self {
        // Không trả `user_id`, thời gian, phiên bản: chỉ phần hồ sơ hiện trên website.
        PublicAuthorResponse {
            ai: PublicAiResponse::of(&author.ai_label, false),
            id: author.id,
            name: author.name,
            slug: author.slug,
            bio: author.bio,
            photo_url: images::url_of(images, author.photo_file_id),
            photo: images::image_of(images, author.photo_file_id),
            photo_file_id: author.photo_file_id,
        }
    }
}

impl PublicSeoResponse {
    fn of(row: Option<SeoRow>, images: &Images) -> Self {
        match row {
            Some(row) => PublicSeoResponse {
                meta_title: row.meta_title,
                meta_description: row.meta_description,
                canonical_url: row.canonical_url,
                noindex: row.noindex,
                og_image_url: images::url_of(images, row.og_file_id),
                og_image: images::image_of(images, row.og_file_id),
                og_file_id: row.og_file_id,
                featured_image_url: images::url_of(images, row.featured_file_id),
                featured_image: images::image_of(images, row.featured_file_id),
                featured_file_id: row.featured_file_id,
            },
            None => PublicSeoResponse {
                meta_title: String::new(),
                meta_description: String::new(),
                canonical_url: String::new(),
                noindex: false,
                og_file_id: None,
                og_image_url: None,
                og_image: None,
                featured_file_id: None,
                featured_image_url: None,
                featured_image: None,
            },
        }
    }
}

impl PublicEntryResponse {
    pub(crate) fn of(entry: PublicEntry, images: &Images) -> Self {
        let (categories, tags) = split_terms(entry.terms);
        let published = entry.published;
        let ai = PublicAiResponse::of(&published.ai_label, published.ai_reviewed);
        // Thân bài đã kiểm khi lưu; chuỗi hỏng (không xảy ra) thành tài liệu rỗng thay vì lỗi 500 cho người đọc.
        let body = serde_json::from_str(&published.body).unwrap_or_else(|error| {
            tracing::error!(entry_id = %published.entry_id, %error, "published body of a content entry is not JSON");
            crate::body::empty()
        });
        let mut listed = HashSet::new();
        let body_images = crate::body::images_in(&body)
            .into_iter()
            .filter(|id| listed.insert(*id))
            .filter_map(|id| {
                let PublicImage { url, width, height, sizes } = images::image_of(images, Some(id))?;
                Some(PublicBodyImageResponse { file_id: id, url, width, height, sizes })
            })
            .collect();
        PublicEntryResponse {
            id: published.entry_id,
            kind: published.kind,
            locale: published.locale,
            title: published.title,
            slug: published.slug,
            path: entry.place.path,
            href: entry.place.href,
            excerpt: published.excerpt,
            body,
            body_images,
            word_count: published.word_count,
            reading_time_minutes: published.reading_time_minutes,
            published_at: published.published_at,
            updated_at: published.updated_at,
            categories,
            tags,
            authors: authors(entry.authors, images),
            seo: PublicSeoResponse::of(entry.seo, images),
            translations: entry
                .translations
                .into_iter()
                .map(|(locale, place)| PublicTranslationResponse {
                    locale,
                    path: place.path,
                    href: place.href,
                })
                .collect(),
            ai,
        }
    }
}

impl PublicSummaryResponse {
    fn of(summary: PublicSummary, images: &Images) -> Self {
        let (categories, tags) = split_terms(summary.terms);
        let listing = summary.listing;
        let ai = PublicAiResponse::of(&listing.ai_label, listing.ai_reviewed);
        PublicSummaryResponse {
            id: listing.entry_id,
            kind: listing.kind,
            locale: listing.locale,
            title: listing.title,
            slug: listing.slug,
            path: summary.place.path,
            href: summary.place.href,
            excerpt: listing.excerpt,
            word_count: listing.word_count,
            reading_time_minutes: listing.reading_time_minutes,
            published_at: listing.published_at,
            updated_at: listing.updated_at,
            categories,
            tags,
            authors: authors(summary.authors, images),
            featured_image_url: images::url_of(images, summary.featured_file_id),
            featured_image: images::image_of(images, summary.featured_file_id),
            featured_file_id: summary.featured_file_id,
            ai,
        }
    }
}

fn authors(authors: Vec<Author>, images: &Images) -> Vec<PublicAuthorResponse> {
    authors.into_iter().map(|author| PublicAuthorResponse::of(author, images)).collect()
}

/// ID mọi ảnh của một trang danh sách.
fn images_of(page: &Page<PublicSummary>) -> impl Iterator<Item = Uuid> {
    page.data.iter().flat_map(PublicSummary::image_ids)
}

fn summaries(
    page: Page<PublicSummary>,
    images: &Images,
) -> (Vec<PublicSummaryResponse>, Pagination) {
    let page = page.map(|summary| PublicSummaryResponse::of(summary, images));
    (page.data, page.pagination)
}

// ---- tham số ---------------------------------------------------------------------------------------------------------

/// Filters of the public list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicListQuery {
    /// Language (BCP 47), required: only entries published in it.
    locale: String,
    /// `post` (default) or `page`.
    #[param(inline)]
    kind: Option<Kind>,
    /// Only entries that carry this category or tag (its `id`). A category includes the entries of its
    /// subcategories, at every level; an entry that carries several of them is listed once.
    term: Option<Uuid>,
    /// Only entries of this author (their `id`).
    author: Option<Uuid>,
    /// Search the published title and excerpt: each word typed must be the start of a word there, in any order,
    /// ignoring case, diacritics and punctuation. The first 8 words count; text without a letter or digit finds nothing.
    /// At most 100 characters; not together with `count=true`.
    q: Option<String>,
    /// Key of the website (tenant setting `content.sites`): only the content of its unit of the organization tree and
    /// of the units above it. Omitted: the website of the domain the request came
    /// through, when that domain is attached to a unit; else the content of the whole tenant.
    site: Option<String>,
}

/// Language of a category or author page.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct PublicPageQuery {
    /// Language (BCP 47), required.
    locale: String,
    /// Key of the website (tenant setting `content.sites`): only the content of its unit of the organization tree and
    /// of the units above it. Omitted: the website of the domain the request came
    /// through, when that domain is attached to a unit; else the content of the whole tenant.
    site: Option<String>,
}

// ---- endpoint --------------------------------------------------------------------------------------------------------

/// List published posts or pages.
///
/// No sign-in needed. Newest publication first (`order=asc`: oldest first), without bodies. Answers carry
/// `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/entries",
    public,
    params(PublicListQuery, PageQuery),
    responses(
        (status = 200, description = "One page of published entries in the language asked for.", body = Page<PublicSummaryResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 404, description = "There is no website with the key `site` (code `content.site_not_found`), or it does not have this language (code `content.public_locale_not_found`).", body = Problem),
        (status = 400, description = "The language is not a language code (code `content.public_locale_invalid`) or not enabled (code `content.locale_not_allowed`).", body = Problem),
        (status = 422, description = "A parameter is missing or invalid (paging included); see `errors`.", body = Problem),
    )
)]
pub(crate) async fn list_public_entries(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicListQuery>,
    Query(page): Query<PageQuery>,
) -> Public<Page<PublicSummaryResponse>> {
    let request = PageRequest::try_from(page)?;
    let filter = ListFilter {
        kind: query.kind.map_or(EntryKind::Post, EntryKind::from),
        term: query.term,
        author: query.author,
        q: crate::search::query(query.q.as_deref())?,
    };
    if filter.q.is_some() && request.wants_total() {
        // Đếm cả tập kết quả của một chữ tìm hiếm là quét mọi bài đã đăng của khách (chữ ngắn không dùng được chỉ mục tìm):
        // endpoint không đăng nhập không cho ghép hai thứ này.
        return Err(autoxide_kernel::error::Error::validation(vec![
            autoxide_kernel::error::FieldError::new(
                "count",
                "not_allowed",
                "cannot be combined with q on the public list",
            ),
        ]));
    }
    let page = service
        .list(
            &tenant,
            SiteChoice::of(query.site.as_deref(), &domain),
            &query.locale,
            filter,
            &request,
        )
        .await;
    let images = match &page {
        Ok(page) => service.images(&tenant, images_of(page)).await?,
        // 404 (website không có) vẫn qua `answer`: cache ngắn.
        Err(_) => Images::new(),
    };
    answer(page.map(|page| page.map(|summary| PublicSummaryResponse::of(summary, &images))))
}

/// Show a category or tag page.
///
/// No sign-in needed. The category or tag with this slug in the language asked for, and one page of the published
/// posts that carry it, newest first. A category also lists the posts of its subcategories, at every level, each post
/// once. A category or tag with no published post in that language (for a category: in itself or below) is not shown.
/// Answers carry `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/terms/{kind}/{slug}",
    public,
    params(
        ("kind" = String, Path, description = "`category` or `tag`."),
        ("slug" = String, Path, description = "Slug of the category or tag in the language asked for."),
        PublicPageQuery,
        PageQuery
    ),
    responses(
        (status = 200, description = "The category or tag and one page of its published posts.", body = Data<PublicTermPageResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (code `content.public_locale_invalid`) or not enabled (code `content.locale_not_allowed`).", body = Problem),
        (status = 404, description = "No category or tag of this kind has this slug in this language, or no post published in this language carries it or, for a category, one of its subcategories (code `content.public_term_not_found`); or there is no website with the key `site` (code `content.site_not_found`), or it does not have this language (code `content.public_locale_not_found`). Cached briefly by shared caches.", body = Problem, etag),
        (status = 422, description = "A parameter is missing or invalid (paging included); see `errors`.", body = Problem),
    )
)]
pub(crate) async fn public_term(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path((kind, slug)): Path<(String, String)>,
    Query(query): Query<PublicPageQuery>,
    Query(page): Query<PageQuery>,
) -> Public<Data<PublicTermPageResponse>> {
    let request = PageRequest::try_from(page)?;
    let found = service
        .term_page(
            &tenant,
            SiteChoice::of(query.site.as_deref(), &domain),
            &query.locale,
            &kind,
            &slug,
            &request,
        )
        .await;
    let (seo, images) = match &found {
        Ok(page) => {
            let term = &page.term.text;
            let seo = terms_seo::published(&tenant, term.term_id, &term.locale).await?;
            let ids = images_of(&page.entries).chain(seo.og_file_id);
            let images = service.images(&tenant, ids).await?;
            (seo, images)
        }
        Err(_) => (TermSeo::default(), Images::new()),
    };
    answer(found.map(|page| Data { data: term_page_response(page, seo, &images) }))
}

fn term_page_response(
    TermPage { term, entries }: TermPage,
    seo: TermSeo,
    images: &Images,
) -> PublicTermPageResponse {
    let (entries, pagination) = summaries(entries, images);
    PublicTermPageResponse { term: PublicTermResponse::of(term, seo, images), entries, pagination }
}

/// Show an author page.
///
/// No sign-in needed. The author profile with this slug and one page of their published posts in the language asked
/// for, newest first. An author with no post published in that language is not shown. Answers carry `Cache-Control`
/// for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/authors/{slug}",
    public,
    params(
        ("slug" = String, Path, description = "Slug of the author."),
        PublicPageQuery,
        PageQuery
    ),
    responses(
        (status = 200, description = "The author profile and one page of their published posts.", body = Data<PublicAuthorPageResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (code `content.public_locale_invalid`) or not enabled (code `content.locale_not_allowed`).", body = Problem),
        (status = 404, description = "No author has this slug, or the author has no post published in this language (code `content.public_author_not_found`); or there is no website with the key `site` (code `content.site_not_found`), or it does not have this language (code `content.public_locale_not_found`). Cached briefly by shared caches.", body = Problem, etag),
        (status = 422, description = "A parameter is missing or invalid (paging included); see `errors`.", body = Problem),
    )
)]
pub(crate) async fn public_author(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Path(slug): Path<String>,
    Query(query): Query<PublicPageQuery>,
    Query(page): Query<PageQuery>,
) -> Public<Data<PublicAuthorPageResponse>> {
    let request = PageRequest::try_from(page)?;
    let found = service
        .author_page(
            &tenant,
            SiteChoice::of(query.site.as_deref(), &domain),
            &query.locale,
            &slug,
            &request,
        )
        .await;
    let images = match &found {
        Ok(page) => {
            let ids = images_of(&page.entries).chain(page.author.photo_file_id);
            service.images(&tenant, ids).await?
        }
        Err(_) => Images::new(),
    };
    answer(found.map(|AuthorPage { author, entries }| {
        let (entries, pagination) = summaries(entries, &images);
        let author = PublicAuthorResponse::of(author, &images);
        Data { data: PublicAuthorPageResponse { author, entries, pagination } }
    }))
}
