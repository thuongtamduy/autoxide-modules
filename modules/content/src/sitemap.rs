//! Sitemap XML của website (`GET /public/sitemap.xml`): mọi trang và bài viết ĐANG ĐĂNG của khách ở các ngôn ngữ còn
//! bật, và trang của chuyên mục / thẻ có bài đang đăng (`sitemap_terms.rs`), trừ mục có SEO `noindex` (bản đã đăng) và mục có `canonical_url` trỏ nơi khác địa chỉ của chính nó
//! ([`canonical_is_self`]; cũng không xuất hiện trong hreflang của bản dịch). Mỗi mục: `loc` (URL tuyệt đối theo quy ước của `site.rs`), `lastmod`
//! (lần bản đã đăng đổi gần nhất) và `xhtml:link` hreflang cho mọi bản dịch đã đăng cùng nhóm (gồm chính nó, như
//! Google yêu cầu), khi nhóm có từ hai bản.
//!
//! Chia tệp: mỗi tệp tối đa [`per_file`] mục — dưới trần 50 000 URL và 50 MB của chuẩn cả khi mọi URL dài tối đa và có
//! bản dịch ở mọi ngôn ngữ (URL dài hơn 2047 byte bị bỏ, như chuẩn đòi). `GET /public/sitemap.xml` (không `after` /
//! `to`) trả thẳng `urlset` khi vừa một tệp; nhiều hơn thì trả `sitemapindex`, mỗi tệp con là một khoảng keyset theo
//! id mục (hay id chuyên mục / thẻ) `(after, to]` của một (ngôn ngữ, loại) — `…/sitemap.xml?locale=vi&kind=post&after=…&to=…`; tệp cuối mỗi
//! (ngôn ngữ, loại) không có `to`. Index chia khối ở NỬA số mục mỗi tệp, còn tệp con đọc tới đủ số đó: index (qua CDN)
//! và tệp con được tải ở hai lúc khác nhau, nửa còn lại chừa chỗ cho bài đăng trong lúc đó — bài mới (vào tệp cuối) và
//! nháp cũ được đăng (id của nó rơi vào khoảng của một tệp giữa). Địa chỉ tệp con nằm trên website
//! (`content.site_url` + `/sitemap.xml?…`): website chuyển `/sitemap.xml` kèm nguyên query tới endpoint này.
//!
//! Số truy vấn không tăng theo số mục: phần bài / trang của một tệp là bốn câu (mục, nhóm bản dịch, canonical, bản dịch đã đăng — câu cuối
//! chỉ khi có bản dịch); sitemap index đọc id
//! theo từng khối (số câu = số tệp + 1 cho mỗi (ngôn ngữ, loại), không theo số mục), chỉ đi trong index m0017
//! `(tenant_id, locale, kind, entry_id)`. Canonical so trong ứng dụng (địa chỉ của mục phụ thuộc website, tiền tố
//! ngôn ngữ, tiền tố bài viết) nên tệp con của index có thể ít mục hơn khối của nó, kể cả rỗng.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::db::{Cond, Queries as _, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::SiteChoice;
use crate::public::{PublicService, PublishedListing, checked_locale};
use crate::redirects_check::normalize_path;
use crate::restrictions::shown;
use crate::seo::{STAGE_PUBLISHED, SeoRow};
use crate::service::EntryKind;
use crate::site::{SiteResolver, UrlBuilder};
use crate::sitemap_terms::{TermPages, TermRow};
use crate::sites::{self, Site};
use crate::terms_model::TermKind;
use crate::translations::EntryGroup;
use crate::xml::{self, DECLARATION};

/// URL dài hơn thế bị bỏ khỏi sitemap (chuẩn sitemap: dưới 2048 ký tự).
pub(crate) const URL_MAX_BYTES: usize = 2047;
/// Trần cỡ một tệp sitemap của chuẩn (byte, chưa nén).
const FILE_MAX_BYTES: usize = 50_000_000;
/// Số mục tối đa mỗi tệp dù ngôn ngữ ít: dưới trần 50 000 URL, giữ thân vừa bộ nhớ của server.
const PER_FILE_MAX: usize = 10_000;
/// Byte tối đa của một thẻ chứa URL (`<loc>…</loc>`, `<xhtml:link … href="…"/>`), không kể URL: rộng tay.
const TAG_OVERHEAD_BYTES: usize = 120;

/// Số mục mỗi tệp khi khách bật `locales` ngôn ngữ: mỗi mục là một `<url>` với tối đa `locales` thẻ `xhtml:link`, mỗi
/// thẻ tối đa [`URL_MAX_BYTES`] + [`TAG_OVERHEAD_BYTES`], nên tệp không vượt [`FILE_MAX_BYTES`].
pub(crate) fn per_file(locales: usize) -> usize {
    let entry_max = (locales + 1) * (URL_MAX_BYTES + TAG_OVERHEAD_BYTES);
    (FILE_MAX_BYTES / entry_max).clamp(1, PER_FILE_MAX)
}

/// Loại trang của một tệp sitemap con.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PageKind {
    Entry(EntryKind),
    Term(TermKind),
}

impl PageKind {
    const ALL: [PageKind; 4] = [
        PageKind::Entry(EntryKind::Page),
        PageKind::Entry(EntryKind::Post),
        PageKind::Term(TermKind::Category),
        PageKind::Term(TermKind::Tag),
    ];

    fn as_str(self) -> &'static str {
        match self {
            PageKind::Entry(kind) => kind.as_str(),
            PageKind::Term(kind) => kind.as_str(),
        }
    }
}

/// Phạm vi một tệp sitemap con: (ngôn ngữ, loại) và khoảng id `(after, to]`.
#[derive(Debug, Clone, Default)]
pub(crate) struct SitemapQuery {
    /// Một ngôn ngữ; `None`: mọi ngôn ngữ đang bật.
    pub locale: Option<String>,
    pub kind: Option<PageKind>,
    pub after: Option<Uuid>,
    pub to: Option<Uuid>,
}

/// Một dòng đọc cho sitemap: id, loại, ngôn ngữ, địa chỉ (chưa tiền tố bài viết), lần đổi gần nhất.
type Row = (Uuid, String, String, String, Timestamp);

pub(crate) struct SitemapService {
    public: std::sync::Arc<PublicService>,
    site: SiteResolver,
    /// Số mục mỗi tệp đặt tay (test chia tệp); `None`: [`per_file`] theo số ngôn ngữ.
    per_file: Option<usize>,
}

impl SitemapService {
    pub(crate) fn new(public: std::sync::Arc<PublicService>, site: SiteResolver) -> Self {
        SitemapService { public, site, per_file: None }
    }

    /// Số mục mỗi tệp cố định: để test chia tệp mà không phải tạo hàng nghìn bài.
    #[cfg(test)]
    pub(crate) fn with_per_file(mut self, per_file: usize) -> Self {
        self.per_file = Some(per_file.max(1));
        self
    }

    /// Tài liệu XML của sitemap (urlset hay sitemap index).
    pub(crate) async fn sitemap(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        query: &SitemapQuery,
    ) -> Result<String, Error> {
        let website = self.public.site(tenant, site).await?;
        let address = self.public.address(tenant, website.as_ref()).await?;
        let requested = match &query.locale {
            Some(raw) => vec![checked_locale(&address, raw)?],
            None => address.locales.list().to_vec(),
        };
        let site = self.site.for_site(tenant, website.as_ref()).await?;
        let per_file = self.per_file.unwrap_or_else(|| per_file(address.locales.list().len()));
        let urls = UrlBuilder::new(&site.url, address);
        let read = tenant.db().read();
        let builder = Builder { read: &read, urls: &urls, site: website.as_ref() };

        // Tệp con: có `after` hay `to` (link của sitemap index). Không có thì là gốc (lọc `kind` nếu có).
        let root = query.after.is_none() && query.to.is_none();
        if !root {
            return match query.kind {
                Some(PageKind::Term(kind)) => {
                    let (rows, _) = builder.term_rows(&requested, &[kind], query, per_file).await?;
                    builder.urlset(Vec::new(), rows, &requested).await
                }
                _ => {
                    let rows = builder.rows(&requested, query, per_file, true).await?;
                    builder.urlset(rows, Vec::new(), &requested).await
                }
            };
        }
        // Gốc: đọc tới `per_file + 1` mục — vừa một tệp thì đó là cả sitemap (một câu, không đếm riêng). Không
        // `ORDER BY` (nhiều ngôn ngữ, cả hai loại: index không cho sẵn thứ tự, database sẽ phải sắp mọi mục của khách
        // lớn chỉ để biết "có quá một tệp không"); `LIMIT` dừng sớm, vừa một tệp thì sắp trong bộ nhớ.
        // Bài / trang trước, còn chỗ thì mới đọc chuyên mục / thẻ.
        let mut rows = match query.kind {
            Some(PageKind::Term(_)) => Vec::new(),
            _ => builder.rows(&requested, query, per_file + 1, false).await?,
        };
        if rows.len() <= per_file {
            let kinds = match query.kind {
                Some(PageKind::Entry(_)) => vec![],
                Some(PageKind::Term(kind)) => vec![kind],
                None => vec![TermKind::Category, TermKind::Tag],
            };
            let room = per_file - rows.len();
            let (terms, whole) = builder.term_rows(&requested, &kinds, query, room).await?;
            if whole {
                rows.sort_by_key(|row| row.0);
                return builder.urlset(rows, terms, &requested).await;
            }
        }
        let kinds = query.kind.map_or(PageKind::ALL.to_vec(), |kind| vec![kind]);
        builder.index(&requested, &kinds, (per_file / 2).max(1)).await
    }
}

/// `canonical` (đã qua `redirects_check::check_target` lúc lưu: `/…` hay `http(s)://…`, ASCII) có chỉ về chính mục ở
/// `path` (địa chỉ đầy đủ trong site), ngôn ngữ `locale` không. Trống là chính nó. Đường dẫn `/…` hiểu như trình duyệt
/// hiểu nó trong `href`: tính từ gốc tên miền, nên phải gồm cả đường dẫn gốc của `site_url` và tiền tố ngôn ngữ
/// (`/iphone` ở bản `en` là trỏ sang bản ngôn ngữ mặc định). Bỏ qua mảnh, `/` cuối, cách mã hoá và cổng mặc định; khác
/// host, scheme, đường dẫn hay có query là trỏ nơi khác.
pub(crate) fn canonical_is_self(
    canonical: &str,
    urls: &UrlBuilder,
    locale: &str,
    path: &str,
) -> bool {
    if canonical.is_empty() {
        return true;
    }
    let own = urls.page(locale, path);
    let (own_origin, own_tail) = split_url(&own);
    let (origin, tail) = split_url(canonical);
    let without_fragment = tail.split('#').next().unwrap_or_default();
    if without_fragment.split_once('?').is_some_and(|(_, query)| !query.is_empty()) {
        return false;
    }
    // `https://example.com` (không đường dẫn) là trang chủ.
    let Some(found) = normalize_path(if tail.starts_with('/') { tail } else { "/" }) else {
        return false;
    };
    (origin.is_none() || origin == own_origin)
        && normalize_path(own_tail).is_some_and(|own| own == found)
}

/// `https://example.com:443/a` → (`https://example.com`, `/a`); đường dẫn `/a` → (`None`, `/a`). Cổng mặc định bỏ.
pub(crate) fn split_url(url: &str) -> (Option<String>, &str) {
    let Some((scheme, rest)) = url.split_once("://").filter(|_| !url.starts_with('/')) else {
        return (None, url);
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let default_port = if scheme == "https" { ":443" } else { ":80" };
    let authority = authority.strip_suffix(default_port).unwrap_or(authority);
    (Some(format!("{scheme}://{authority}")), tail)
}

/// Phần đọc kèm của một tệp sitemap.
#[derive(Default)]
struct Related {
    /// Id mục → (ngôn ngữ, URL) của mọi bản dịch được liệt kê, sắp theo ngôn ngữ.
    alternates: HashMap<Uuid, Vec<(String, String)>>,
    /// Mục của tệp có canonical trỏ nơi khác.
    elsewhere: HashSet<Uuid>,
}

struct Builder<'a> {
    read: &'a TenantRead<'a>,
    urls: &'a UrlBuilder,
    /// Website của request: chỉ mục của nút nó và các nút trên; `None`: cả khách.
    site: Option<&'a Site>,
}

impl Builder<'_> {
    /// Điều kiện chung: bản đã đăng ở `locales`, không có SEO `noindex` (bản đã đăng). `NOT EXISTS` tương quan trên
    /// unique `(tenant_id, entry_id, stage)` của `content_seo`: chỉ tra các dòng đọc ra.
    fn indexable(&self, locales: &[String]) -> Cond<PublishedListing> {
        let noindex = self
            .read
            .sub(SeoRow::ID)
            .filter(SeoRow::STAGE.eq(STAGE_PUBLISHED.to_owned()))
            .filter(SeoRow::NOINDEX.eq(true));
        let condition = Cond::all()
            .with(PublishedListing::LOCALE.is_in(locales.to_vec()))
            .with(shown())
            .with(!PublishedListing::ENTRY_ID.exists_in(noindex, SeoRow::ENTRY_ID));
        match sites::chain(self.site) {
            // Nút của website và các nút trên: `org_id` ở cuối index sitemap (m0013).
            Some(chain) => condition.with(PublishedListing::ORG_ID.is_in(chain)),
            None => condition,
        }
    }

    /// Các mục của một tệp, tối đa `limit`; `ordered`: theo id tăng dần (khoảng keyset của một tệp con).
    async fn rows(
        &self,
        locales: &[String],
        query: &SitemapQuery,
        limit: usize,
        ordered: bool,
    ) -> Result<Vec<Row>, Error> {
        let mut condition = self.indexable(locales);
        if let Some(PageKind::Entry(kind)) = query.kind {
            condition = condition.with(PublishedListing::KIND.eq(kind.as_str().to_owned()));
        }
        if let Some(after) = query.after {
            condition = condition.with(PublishedListing::ENTRY_ID.gt(after));
        }
        if let Some(to) = query.to {
            condition = condition.with(PublishedListing::ENTRY_ID.lte(to));
        }
        let mut select = self.read.find::<PublishedListing>().filter(condition).select((
            PublishedListing::ENTRY_ID,
            PublishedListing::KIND,
            PublishedListing::LOCALE,
            PublishedListing::PATH,
            PublishedListing::UPDATED_AT,
        ));
        if ordered {
            select = select.order_asc(PublishedListing::ENTRY_ID);
        }
        select.limit(limit as u64).all().await
    }

    fn terms(&self) -> TermPages<'_> {
        TermPages { read: self.read, urls: self.urls, site: self.site }
    }

    /// Trang chuyên mục / thẻ của các loại `kinds` ở `locales`, trong khoảng id của `query`, tối đa `limit`; `false` khi còn
    /// nữa.
    async fn term_rows(
        &self,
        locales: &[String],
        kinds: &[TermKind],
        query: &SitemapQuery,
        limit: usize,
    ) -> Result<(Vec<TermRow>, bool), Error> {
        let pages = self.terms();
        let mut found: Vec<TermRow> = Vec::new();
        for locale in locales {
            for kind in kinds {
                let live = pages.live(locale, *kind).await?;
                let room = limit - found.len() + 1;
                found.extend(pages.rows(&live, query.after, query.to, room).await?);
                if found.len() > limit {
                    found.truncate(limit);
                    return Ok((found, false));
                }
            }
        }
        Ok((found, true))
    }

    /// `urlset` của các mục `rows` và các trang chuyên mục / thẻ `terms` (đã đọc ở các ngôn ngữ `locales`), kèm hreflang. Ba câu thêm cho cả tệp: nhóm bản dịch của mọi thành viên các nhóm
    /// có mặt, `canonical_url` của chúng, rồi bản đã đăng (ngôn ngữ còn bật, không `noindex`) của các thành viên đó.
    async fn urlset(
        &self,
        rows: Vec<Row>,
        terms: Vec<TermRow>,
        locales: &[String],
    ) -> Result<String, Error> {
        let Related { alternates, elsewhere } = self.related(&rows).await?;
        let mut out = String::from(DECLARATION);
        out.push_str(
            "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" \
             xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">\n",
        );
        for (id, kind, locale, path, updated_at) in rows {
            if elsewhere.contains(&id) {
                continue;
            }
            let loc = self.urls.entry(&locale, &kind, &path);
            if loc.len() > URL_MAX_BYTES {
                continue;
            }
            let links = alternates.get(&id).map(Vec::as_slice).unwrap_or_default();
            push_url(&mut out, &loc, Some(updated_at), links);
        }
        for page in self.terms().urls(terms, locales).await? {
            push_url(&mut out, &page.loc, None, &page.alternates);
        }
        out.push_str("</urlset>\n");
        Ok(out)
    }

    /// Bản dịch đã đăng của mỗi mục `rows` (gồm chính nó) và các mục có canonical trỏ nơi khác.
    async fn related(&self, rows: &[Row]) -> Result<Related, Error> {
        if rows.is_empty() {
            return Ok(Related::default());
        }
        let ids: Vec<Uuid> = rows.iter().map(|row| row.0).collect();
        // Nhóm của các mục trong tệp, rồi mọi thành viên của các nhóm đó (một câu; mỗi nhóm tối đa một mục mỗi ngôn
        // ngữ). `is_in` dài gửi thành một tham số nên không chạm trần số tham số.
        let groups_of_rows = self
            .read
            .sub(EntryGroup::TRANSLATION_GROUP_ID)
            .filter(EntryGroup::ID.is_in(ids.clone()));
        let members = self
            .read
            .find::<EntryGroup>()
            .filter(EntryGroup::TRANSLATION_GROUP_ID.in_sub(groups_of_rows))
            .all()
            .await?;
        let group_of: HashMap<Uuid, Uuid> =
            members.iter().map(|member| (member.id, member.translation_group_id)).collect();
        // `members` gồm mọi mục của `rows`: một câu cho canonical của cả tệp lẫn bản dịch.
        let canonicals: HashMap<Uuid, String> = self
            .read
            .find::<SeoRow>()
            .filter(SeoRow::STAGE.eq(STAGE_PUBLISHED.to_owned()))
            .filter(SeoRow::ENTRY_ID.is_in(members.iter().map(|member| member.id)))
            .filter(SeoRow::CANONICAL_URL.ne(String::new()))
            .select((SeoRow::ENTRY_ID, SeoRow::CANONICAL_URL))
            .all()
            .await?
            .into_iter()
            .collect();
        let is_self = |id: &Uuid, kind: &str, locale: &str, path: &str| {
            canonicals.get(id).is_none_or(|canonical| {
                let path = self.urls.prefixes().entry(kind, path);
                canonical_is_self(canonical, self.urls, locale, &path)
            })
        };
        let elsewhere: HashSet<Uuid> = rows
            .iter()
            .filter(|(id, kind, locale, path, _)| !is_self(id, kind, locale, path))
            .map(|row| row.0)
            .collect();
        // Nhóm chỉ có một mục: không có bản dịch, khỏi đọc thêm.
        let mut sizes: HashMap<Uuid, usize> = HashMap::new();
        for group in group_of.values() {
            *sizes.entry(*group).or_default() += 1;
        }
        let others: Vec<Uuid> = members
            .iter()
            .filter(|member| sizes.get(&member.translation_group_id).is_some_and(|n| *n > 1))
            .map(|member| member.id)
            .collect();
        if others.is_empty() {
            return Ok(Related { alternates: HashMap::new(), elsewhere });
        }
        let condition = self
            .indexable(self.urls.locales().list())
            .with(PublishedListing::ENTRY_ID.is_in(others));
        let published: Vec<(Uuid, String, String, String)> = self
            .read
            .find::<PublishedListing>()
            .filter(condition)
            .select((
                PublishedListing::ENTRY_ID,
                PublishedListing::KIND,
                PublishedListing::LOCALE,
                PublishedListing::PATH,
            ))
            .all()
            .await?;
        let mut by_group: HashMap<Uuid, Vec<(String, String)>> = HashMap::new();
        for (id, kind, locale, path) in published {
            if !is_self(&id, &kind, &locale, &path) {
                continue;
            }
            let Some(group) = group_of.get(&id) else {
                continue;
            };
            let href = self.urls.entry(&locale, &kind, &path);
            if href.len() <= URL_MAX_BYTES {
                by_group.entry(*group).or_default().push((locale, href));
            }
        }
        for links in by_group.values_mut() {
            links.sort();
        }
        let alternates = ids
            .into_iter()
            .filter_map(|id| {
                let links = by_group.get(group_of.get(&id)?)?;
                Some((id, links.clone()))
            })
            .collect();
        Ok(Related { alternates, elsewhere })
    }

    /// `sitemapindex`: với mỗi (ngôn ngữ, loại), đọc id theo khối `per_file` mục để lấy biên các tệp con. Tệp cuối
    /// không có `to`.
    async fn index(
        &self,
        locales: &[String],
        kinds: &[PageKind],
        chunk: usize,
    ) -> Result<String, Error> {
        let mut out = String::from(DECLARATION);
        out.push_str("<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
        for locale in locales {
            for kind in kinds.iter().copied() {
                for (after, to) in self.chunks(locale, kind, chunk).await? {
                    // Khối đầu cũng mang `after` (UUID rỗng, nhỏ hơn mọi id): link nào của index cũng là tệp con,
                    // không bao giờ là gốc — gốc có thể trả một index khác, mà index không được lồng index.
                    let after = after.unwrap_or(Uuid::nil());
                    // Website: tệp con cũng của website đó (khoá chỉ gồm `a-z0-9-`, không phải mã hoá).
                    let site = self.site.and_then(|site| site.key.as_deref());
                    let site = site.map(|key| format!("site={key}&")).unwrap_or_default();
                    let mut query =
                        format!("{site}locale={locale}&kind={}&after={after}", kind.as_str());
                    if let Some(to) = to {
                        query.push_str(&format!("&to={to}"));
                    }
                    out.push_str("<sitemap>");
                    // Không `lastmod` (tuỳ chọn trong chuẩn): đọc `updated_at` sẽ phải tra bảng từng dòng thay vì chỉ
                    // đi trong index.
                    xml::push_element(&mut out, "loc", &self.urls.file("/sitemap.xml", &query));
                    out.push_str("</sitemap>\n");
                }
            }
        }
        out.push_str("</sitemapindex>\n");
        Ok(out)
    }

    /// Các khối `(after, to)` của một (ngôn ngữ, loại), mỗi khối `chunk` mục lúc dựng; khối cuối không có `to`. Không
    /// có mục nào thì không khối nào.
    async fn chunks(
        &self,
        locale: &str,
        kind: PageKind,
        chunk: usize,
    ) -> Result<Vec<(Option<Uuid>, Option<Uuid>)>, Error> {
        let live = match kind {
            PageKind::Entry(_) => None,
            // Đọc một lần cho mọi khối.
            PageKind::Term(kind) => Some(self.terms().live(locale, kind).await?),
        };
        let mut chunks: Vec<(Option<Uuid>, Option<Uuid>)> = Vec::new();
        let mut after: Option<Uuid> = None;
        loop {
            let keys: Vec<Uuid> = match &live {
                None => self.entry_ids(locale, kind, after, chunk).await?,
                Some(live) => {
                    let rows = self.terms().rows(live, after, None, chunk).await?;
                    rows.into_iter().map(|row| row.0).collect()
                }
            };
            let Some(last) = keys.last().copied() else {
                // Hết mục: khối trước (nếu có) thành khối cuối, không `to`.
                if let Some(previous) = chunks.last_mut() {
                    previous.1 = None;
                }
                break;
            };
            chunks.push((after, Some(last)));
            if keys.len() < chunk {
                // Khối chưa đầy là khối cuối: không `to`.
                if let Some(current) = chunks.last_mut() {
                    current.1 = None;
                }
                break;
            }
            after = Some(last);
        }
        Ok(chunks)
    }

    /// Id của tối đa `limit` mục loại `kind` ở `locale` sau `after`, tăng dần.
    async fn entry_ids(
        &self,
        locale: &str,
        kind: PageKind,
        after: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<Uuid>, Error> {
        let mut condition = self
            .indexable(&[locale.to_owned()])
            .with(PublishedListing::KIND.eq(kind.as_str().to_owned()));
        if let Some(after) = after {
            condition = condition.with(PublishedListing::ENTRY_ID.gt(after));
        }
        let keys: Vec<(Uuid,)> = self
            .read
            .find::<PublishedListing>()
            .filter(condition)
            .select((PublishedListing::ENTRY_ID,))
            .order_asc(PublishedListing::ENTRY_ID)
            .limit(limit as u64)
            .all()
            .await?;
        Ok(keys.into_iter().map(|(id,)| id).collect())
    }
}

/// Một `<url>`; `links`: hreflang, chỉ ghi khi có từ hai bản.
fn push_url(
    out: &mut String,
    loc: &str,
    updated_at: Option<Timestamp>,
    links: &[(String, String)],
) {
    out.push_str("<url>");
    xml::push_element(out, "loc", loc);
    if let Some(at) = updated_at {
        xml::push_element(out, "lastmod", &w3c_datetime(at));
    }
    for (hreflang, href) in links.iter().filter(|_| links.len() > 1) {
        out.push_str("<xhtml:link rel=\"alternate\"");
        xml::push_attribute(out, "hreflang", hreflang);
        xml::push_attribute(out, "href", href);
        out.push_str("/>");
    }
    out.push_str("</url>\n");
}

/// Ngày giờ dạng W3C (`2026-12-21T10:00:00Z`), UTC, tới giây — dạng của `lastmod` (sitemap) và ngày của Atom.
pub(crate) fn w3c_datetime(at: Timestamp) -> String {
    at.format("%Y-%m-%dT%H:%M:%SZ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addresses::Address;

    #[test]
    fn canonical_tro_chinh_muc_hay_noi_khac() {
        let urls = UrlBuilder::new("https://example.com", Address::default());
        let own = |canonical: &str, locale: &str| {
            canonical_is_self(canonical, &urls, locale, "/bai-viet/a")
        };
        for canonical in [
            "",
            "/bai-viet/a",
            "/bai-viet/a/",
            "/bai-viet/a#dau",
            "/bai-viet/%61",
            "https://example.com/bai-viet/a",
            "https://example.com:443/bai-viet/a/",
            "https://example.com/bai-viet/a?",
        ] {
            assert!(own(canonical, "vi"), "{canonical}");
        }
        for canonical in [
            "/bai-viet/b",
            "/en/bai-viet/a",
            "/bai-viet/a?trang=2",
            "https://example.com",
            "https://example.com/bai-viet/b",
            "https://example.com:8443/bai-viet/a",
            "http://example.com/bai-viet/a",
            "https://other.example.com/bai-viet/a",
            "https://example.com/en/bai-viet/a",
        ] {
            assert!(!own(canonical, "vi"), "{canonical}");
        }
        assert!(own("/en/bai-viet/a", "en"));
        assert!(!own("/bai-viet/a", "en"), "trỏ sang bản ngôn ngữ mặc định");
        assert!(own("https://example.com/en/bai-viet/a", "en"));
        assert!(
            !own("https://example.com/bai-viet/a", "en"),
            "bản ngôn ngữ mặc định là địa chỉ khác"
        );
        let based = UrlBuilder::new("https://example.com/vn", Address::default());
        assert!(canonical_is_self("/vn/bai-viet/a", &based, "vi", "/bai-viet/a"));
        assert!(
            !canonical_is_self("/bai-viet/a", &based, "vi", "/bai-viet/a"),
            "ngoài đường dẫn gốc"
        );
        assert!(canonical_is_self(
            "https://example.com/vn/bai-viet/a",
            &based,
            "vi",
            "/bai-viet/a"
        ));
        assert!(!canonical_is_self("https://example.com/bai-viet/a", &based, "vi", "/bai-viet/a"));
    }

    #[test]
    fn so_muc_moi_tep_vua_tran_cua_chuan() {
        // Ít ngôn ngữ: trần riêng 10 000; 50 ngôn ngữ (tối đa của cài đặt): tệp xấu nhất vẫn dưới 50 MB.
        assert_eq!(per_file(1), PER_FILE_MAX);
        assert_eq!(per_file(2), 7_691);
        let worst = per_file(50);
        assert!(worst >= 400, "{worst}");
        assert!(worst * 51 * (URL_MAX_BYTES + TAG_OVERHEAD_BYTES) <= FILE_MAX_BYTES);
        assert_eq!(w3c_datetime(Timestamp::UNIX_EPOCH), "1970-01-01T00:00:00Z");
    }
}
