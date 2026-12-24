//! Sitemap của hàng hoá (`GET /public/sitemap.xml`), cùng cách chia tệp với `content/src/sitemap.rs`: gốc trả thẳng `urlset` khi vừa một
//! tệp, nhiều hơn thì `sitemapindex` mà mỗi tệp con là một khoảng id `(after, to]` của một (loại, ngôn ngữ). Tệp con ở
//! `<website>/catalog-sitemap.xml?…`: `/sitemap.xml` của website là của `content`.
//!
//! Chỉ trang người đọc mở được VÀ muốn được tìm thấy: sản phẩm đang bán (không có hàng ngừng bán), danh mục đang hiện, thương hiệu;
//! bỏ trang `noindex` và trang có canonical trỏ nơi khác, ở cả `loc` lẫn hreflang.
//!
//! Index chia khối ở nửa số mục mỗi tệp, tệp con đọc tới đủ: chừa chỗ cho hàng mở bán giữa lúc index và tệp con được tải. Lọc canonical
//! làm trong ứng dụng nên tệp con có thể ít mục hơn khối của nó. Mốc `after` / `to` của index là ID ai cũng đọc được, nên chỉ lấy từ thứ
//! có trang: danh mục nằm dưới danh mục ẩn bị bỏ ngay lúc chọn ID ([`open_categories`]).

use std::collections::HashMap;
use std::time::Duration;

use autoxide_kernel::db::{Cond, Queries as _, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use content::api::SiteChoice;
use uuid::Uuid;

use super::meta::{self, HasSeo as _, Seo};
use crate::addresses::Page;
use crate::categories::texts_of;
use crate::collections::{self, Collection, CollectionText};
use crate::entity::{Brand, Category, CategoryText, Product, ProductText};
use crate::public::{PublicService, View};
use crate::public_list::Deadline;
use crate::tree;

/// Số mục mỗi tệp. Địa chỉ dài tối đa khoảng 520 byte (website 200, tiền tố 100, slug 200), 20 ngôn ngữ mỗi mục một link, thẻ dưới 120
/// byte: tệp xấu nhất dưới 27 MB, trần của chuẩn là 50 MB và 50 000 địa chỉ.
pub(crate) const PER_FILE: usize = 2_000;

/// Cả tệp phải xong trong chừng này: đường này không cần đăng nhập và đọc cả cửa hàng.
const TIME_LIMIT: Duration = Duration::from_secs(8);

/// Phần của sitemap được hỏi; mặc định: gốc.
#[derive(Debug, Clone, Default)]
pub(crate) struct SitemapQuery {
    pub locale: Option<String>,
    pub page: Option<Page>,
    pub after: Option<Uuid>,
    pub to: Option<Uuid>,
}

/// Một `<url>`.
struct Url {
    loc: String,
    updated_at: Option<Timestamp>,
    /// (ngôn ngữ, URL), gồm chính nó, sắp theo ngôn ngữ.
    alternates: Vec<(String, String)>,
}

/// Một đoạn id của một (loại, ngôn ngữ).
#[derive(Clone, Copy)]
struct Range {
    deadline: Deadline,
    after: Option<Uuid>,
    to: Option<Uuid>,
    limit: usize,
}

impl PublicService {
    pub(crate) async fn sitemap(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        query: &SitemapQuery,
        per_file: usize,
    ) -> Result<String, Error> {
        let view = self.view_at(tenant, site, query.locale.as_deref()).await?;
        let Some(url) = self.website_url(tenant, &view).await? else { return Err(url_missing()) };
        let locales = match query.locale {
            Some(_) => vec![view.locale.clone()],
            None => view.locales.clone(),
        };
        let pages = query.page.map_or(Page::ALL.to_vec(), |page| vec![page]);
        let read = tenant.db().read();
        let deadline = Deadline::new(TIME_LIMIT);
        let sections: Vec<(Page, View)> = locales
            .iter()
            .flat_map(|locale| pages.iter().map(|page| (*page, view.in_locale(locale))))
            .collect();
        let child = query.after.is_some() || query.to.is_some();
        let mut found: Vec<(&View, Page, Vec<Uuid>)> = Vec::new();
        let mut room = per_file;
        for (page, view) in &sections {
            // Gốc đọc dư một mục để biết còn vừa một tệp không.
            let limit = if child { room } else { room + 1 };
            let range = Range { deadline, after: query.after, to: query.to, limit };
            let ids = ids(&read, view, *page, range).await?;
            if ids.len() > room {
                let chunk = (per_file / 2).max(1);
                return index(&read, &sections, &url, chunk, deadline).await;
            }
            room -= ids.len();
            found.push((view, *page, ids));
        }
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" \
             xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">\n",
        );
        for (view, page, ids) in found {
            for one in urls(&read, view, page, ids, &url, deadline).await? {
                push(&mut out, &one);
            }
        }
        out.push_str("</urlset>\n");
        Ok(out)
    }
}

/// Id của tối đa `limit` trang loại `page` trong khoảng, tăng dần.
async fn ids(
    read: &TenantRead<'_>,
    view: &View,
    page: Page,
    range: Range,
) -> Result<Vec<Uuid>, Error> {
    let limit = range.limit as u64;
    let rows: Vec<(Uuid,)> = match page {
        Page::Product => {
            let hidden = read
                .sub(ProductText::ID)
                .filter(ProductText::LOCALE.eq(view.locale.clone()))
                .filter(ProductText::NOINDEX.eq(true));
            let mut shown = view
                .on_sale(read, None, &[])
                .with(!Product::ID.exists_in(hidden, ProductText::PRODUCT_ID));
            if let Some(after) = range.after {
                shown = shown.with(Product::ID.gt(after));
            }
            if let Some(to) = range.to {
                shown = shown.with(Product::ID.lte(to));
            }
            let find = read
                .find::<Product>()
                .filter(shown)
                .within(range.deadline.left())
                .select((Product::ID,));
            find.order_asc(Product::ID).limit(limit).all().await?
        }
        Page::Category => return open_categories(read, view, range).await,
        Page::Brand => {
            let mut shown = Cond::all();
            if let Some(units) = &view.units {
                shown = shown.with(Brand::ORG_ID.is_in(units.clone()));
            }
            if let Some(after) = range.after {
                shown = shown.with(Brand::ID.gt(after));
            }
            if let Some(to) = range.to {
                shown = shown.with(Brand::ID.lte(to));
            }
            let find = read
                .find::<Brand>()
                .filter(shown)
                .within(range.deadline.left())
                .select((Brand::ID,));
            find.order_asc(Brand::ID).limit(limit).all().await?
        }
        Page::Collection => {
            let named = read
                .sub(CollectionText::ID)
                .filter(CollectionText::LOCALE.eq(view.locale.clone()))
                .filter(CollectionText::NOINDEX.eq(false));
            let mut shown = collections::live(view, Timestamp::now())
                .with(Collection::ID.exists_in(named, CollectionText::COLLECTION_ID));
            if let Some(after) = range.after {
                shown = shown.with(Collection::ID.gt(after));
            }
            if let Some(to) = range.to {
                shown = shown.with(Collection::ID.lte(to));
            }
            let find = read
                .find::<Collection>()
                .filter(shown)
                .within(range.deadline.left())
                .select((Collection::ID,));
            find.order_asc(Collection::ID).limit(limit).all().await?
        }
    };
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// Danh mục có trang ở ngôn ngữ đang xem: mọi danh mục trên nó cũng phải hiện và có tên. Điều kiện đó xét trong ứng dụng, nên đọc tiếp tới khi
/// đủ `limit` hay hết: số lượt đọc theo số danh mục bị bỏ, không theo số trang.
async fn open_categories(
    read: &TenantRead<'_>,
    view: &View,
    range: Range,
) -> Result<Vec<Uuid>, Error> {
    let mut open: Vec<Uuid> = Vec::new();
    let mut after = range.after;
    loop {
        let named = read
            .sub(CategoryText::ID)
            .filter(CategoryText::LOCALE.eq(view.locale.clone()))
            .filter(CategoryText::NOINDEX.eq(false));
        let mut shown = Cond::all()
            .with(Category::VISIBLE.eq(true))
            .with(Category::ID.exists_in(named, CategoryText::CATEGORY_ID));
        if let Some(units) = &view.units {
            shown = shown.with(Category::ORG_ID.is_in(units.clone()));
        }
        if let Some(open) = view.hidden.open_categories() {
            shown = shown.with(open);
        }
        if let Some(after) = after {
            shown = shown.with(Category::ID.gt(after));
        }
        if let Some(to) = range.to {
            shown = shown.with(Category::ID.lte(to));
        }
        let find = read
            .find::<Category>()
            .filter(shown)
            .within(range.deadline.left())
            .select((Category::ID,));
        let rows = find.order_asc(Category::ID).limit(range.limit as u64).all().await?;
        let batch: Vec<Uuid> = rows.into_iter().map(|(id,)| id).collect();
        let known = tree::with_ancestors(read, batch.iter().copied()).await?;
        let names = texts_of(read, known.keys().copied()).await?;
        let has_page = |id: &&Uuid| has_page(view, &known, &names, **id, &view.locale);
        open.extend(batch.iter().filter(has_page));
        after = batch.last().copied();
        if batch.len() < range.limit || open.len() >= range.limit {
            open.truncate(range.limit);
            return Ok(open);
        }
    }
}

/// Danh mục `id` có trang ở `locale`: nó và mọi danh mục trên nó đang hiện, website thấy được, và có tên ở ngôn ngữ đó.
fn has_page(
    view: &View,
    known: &HashMap<Uuid, Category>,
    names: &HashMap<Uuid, Vec<CategoryText>>,
    id: Uuid,
    locale: &str,
) -> bool {
    let Some(path) = tree::path(known, id) else { return false };
    path.iter().all(|row| {
        row.visible
            && view.sees(row.org_id)
            && !view.hidden.category(row.id)
            && names.get(&row.id).is_some_and(|own| own.iter().any(|text| text.locale == locale))
    })
}

/// Một trang trong một ngôn ngữ: ngôn ngữ, slug, SEO.
type Text = (String, String, Seo);

/// `<url>` của các trang `ids`, theo thứ tự đó. Số câu truy vấn không theo số trang.
async fn urls(
    read: &TenantRead<'_>,
    view: &View,
    page: Page,
    ids: Vec<Uuid>,
    url: &str,
    deadline: Deadline,
) -> Result<Vec<Url>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut texts: HashMap<Uuid, Vec<Text>> = HashMap::new();
    let mut updated: HashMap<Uuid, Timestamp> = HashMap::new();
    match page {
        Page::Product => {
            let find = read.find::<Product>().filter(Product::ID.is_in(ids.clone()));
            let rows = find.select((Product::ID, Product::UPDATED_AT)).all().await?;
            updated.extend(rows);
            let find =
                read.find::<ProductText>().filter(ProductText::PRODUCT_ID.is_in(ids.clone()));
            let columns = (
                ProductText::PRODUCT_ID,
                ProductText::LOCALE,
                ProductText::SLUG,
                ProductText::CANONICAL_URL,
                ProductText::NOINDEX,
            );
            for (id, locale, slug, canonical, noindex) in
                find.within(deadline.left()).select(columns).all().await?
            {
                let seo = meta::of_columns(&canonical, noindex, &slug);
                texts.entry(id).or_default().push((locale, slug, seo));
            }
        }
        Page::Category => {
            let known = tree::with_ancestors(read, ids.iter().copied()).await?;
            let names = texts_of(read, known.keys().copied()).await?;
            for id in &ids {
                let Some(own) = names.get(id) else { continue };
                let own =
                    own.iter().filter(|text| has_page(view, &known, &names, *id, &text.locale));
                let own = own.map(|text| (text.locale.clone(), text.slug.clone(), text.seo()));
                texts.insert(*id, own.collect());
            }
        }
        Page::Brand => {
            let find = read.find::<Brand>().filter(Brand::ID.is_in(ids.clone()));
            for (id, slug) in
                find.within(deadline.left()).select((Brand::ID, Brand::SLUG)).all().await?
            {
                // Một slug, mở được ở mọi ngôn ngữ của website.
                let all = view.locales.iter();
                let all = all.map(|locale| (locale.clone(), slug.clone(), Seo::default()));
                texts.insert(id, all.collect());
            }
        }
        Page::Collection => {
            for (id, own) in collections::texts_of(read, ids.iter().copied()).await? {
                let own = own.into_iter().map(|text| {
                    let seo = Seo { noindex: text.noindex, ..Seo::default() };
                    (text.locale, text.slug, seo)
                });
                texts.insert(id, own.collect());
            }
        }
    }
    let urls = ids.into_iter().filter_map(|id| {
        let mut alternates: Vec<(String, String)> = texts
            .remove(&id)?
            .into_iter()
            .filter(|(locale, slug, seo)| {
                let own = &seo.canonical_url;
                view.locales.contains(locale)
                    && !seo.noindex
                    && meta::is_self(own, &view.address, url, page, locale, slug)
            })
            .map(|(locale, slug, _)| {
                let href = view.place(page, &slug, &locale).href;
                (locale, format!("{url}{href}"))
            })
            .collect();
        alternates.sort();
        let (_, loc) = alternates.iter().find(|(locale, _)| *locale == view.locale)?;
        Some(Url { loc: loc.clone(), updated_at: updated.get(&id).copied(), alternates })
    });
    Ok(urls.collect())
}

/// `sitemapindex`: mỗi (loại, ngôn ngữ) chia khối `chunk` mục. Khối cuối không có `to`, khối nào cũng có `after`: link của index không bao
/// giờ là gốc (gốc có thể lại là một index).
async fn index(
    read: &TenantRead<'_>,
    sections: &[(Page, View)],
    url: &str,
    chunk: usize,
    deadline: Deadline,
) -> Result<String, Error> {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sitemapindex \
         xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for (page, view) in sections {
        let mut after: Option<Uuid> = None;
        loop {
            // Dư một mục: biết khối này có phải khối cuối không.
            let range = Range { deadline, after, to: None, limit: chunk + 1 };
            let ids = ids(read, view, *page, range).await?;
            if ids.is_empty() {
                break;
            }
            let last = (ids.len() > chunk).then(|| ids[chunk - 1]);
            let site = view.site_key.as_deref().map(|key| format!("site={key}&amp;"));
            let to = last.map(|last| format!("&amp;to={last}")).unwrap_or_default();
            // Mọi phần đều là ASCII an toàn trong XML: khoá website, mã ngôn ngữ, UUID.
            out.push_str(&format!(
                "<sitemap><loc>{url}/catalog-sitemap.xml?{}locale={}&amp;kind={}&amp;after={}{to}</loc></sitemap>\n",
                site.unwrap_or_default(),
                view.locale,
                page.as_str(),
                after.unwrap_or(Uuid::nil()),
            ));
            if last.is_none() {
                break;
            }
            after = last;
        }
    }
    out.push_str("</sitemapindex>\n");
    Ok(out)
}

/// Địa chỉ chỉ gồm địa chỉ website, tiền tố, mã ngôn ngữ, slug: các bộ kiểm lúc ghi không nhận ký tự nào phải thoát trong XML.
fn push(out: &mut String, one: &Url) {
    out.push_str(&format!("<url><loc>{}</loc>", one.loc));
    if let Some(at) = one.updated_at {
        out.push_str(&format!("<lastmod>{}</lastmod>", at.format("%Y-%m-%dT%H:%M:%SZ")));
    }
    for (locale, href) in one.alternates.iter().filter(|_| one.alternates.len() > 1) {
        out.push_str(&format!(
            "<xhtml:link rel=\"alternate\" hreflang=\"{locale}\" href=\"{href}\"/>"
        ));
    }
    out.push_str("</url>\n");
}

fn url_missing() -> Error {
    Error::not_found(
        "catalog.public_site_url_missing",
        "The website's address is not set, so there is no sitemap: set the tenant setting `content.site_url`.",
    )
}
