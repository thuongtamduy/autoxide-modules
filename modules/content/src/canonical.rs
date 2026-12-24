//! `canonical_url` trỏ CHÍNH mục đi theo địa chỉ của mục (`docs/DECISIONS.md`).
//!
//! Biên tập viên ghi canonical là địa chỉ của bài (đường dẫn hay URL đầy đủ); bài đổi địa chỉ mà canonical còn địa chỉ cũ
//! thì máy tìm kiếm được chỉ sang một địa chỉ chuyển hướng, và sitemap coi là "trỏ nơi khác" nên bỏ bài. Vì vậy:
//! - Địa chỉ nháp / đã đăng của mục đổi thì canonical khớp đúng địa chỉ CŨ được viết lại, cùng transaction ([`follow`]).
//! - Lưu SEO (cả khi khôi phục phiên bản) với canonical là một địa chỉ cũ của chính mục, đang chuyển hướng về nó, thì
//!   lưu địa chỉ hiện tại ([`Websites::current`]).
//!
//! Không đổi canonical thành rỗng ("chính nó"): mục hiện trên nhiều website thì "địa chỉ ở website A" khác "chính nó" ở
//! website B, xoá đi là mất ý của biên tập viên. Khớp nghĩa là như sitemap hiểu (`sitemap::canonical_is_self`): đúng tên
//! miền của một website thấy mục, đúng tiền tố ngôn ngữ, không query. Website nhận diện theo tên miền mà không khai trong
//! `content.sites` thì module không biết địa chỉ của nó: canonical tuyệt đối tới đó không được viết lại.

use std::collections::HashMap;

use autoxide_kernel::db::{Executor, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::addresses::{self, AddressBook, Mounts, scope_of};
use crate::entity::Entry;
use crate::neighbours::{Neighbours, Taken};
use crate::prefix_history;
use crate::public::PublishedListing;
use crate::redirects::{AUTO, Redirect};
use crate::redirects_check::{URL_MAX_BYTES, normalize_path};
use crate::scope;
use crate::seo::{STAGE_DRAFT, SeoRow};
use crate::site::{SiteConfig, SiteResolver, UrlBuilder};
use crate::sitemap::split_url;
use crate::terms_model::Term;
use crate::terms_seo::TermSeoRow;
use crate::tree::PathChange;

/// Địa chỉ các website của khách, theo cài đặt (`content.site_url`, `content.sites`, tiền tố, ngôn ngữ).
pub(crate) struct Websites {
    book: AddressBook,
    site: SiteResolver,
    neighbours: Neighbours,
}

/// Một website: cách ghép URL và nút của nó (`None`: website của cả khách).
struct Website {
    urls: UrlBuilder,
    org: Option<Uuid>,
}

/// [`Websites`] đã đọc cho một khách, để dùng trong transaction.
pub(crate) struct Addresses {
    websites: Vec<Website>,
    mounts: Mounts,
    used: Vec<prefix_history::Used>,
    taken: Vec<Taken>,
}

impl Websites {
    pub(crate) fn new(book: AddressBook, site: SiteResolver) -> Self {
        Websites { book, site, neighbours: Neighbours::default() }
    }

    /// Các module khác có địa chỉ riêng trên cùng website.
    pub(crate) fn neighbours(&self) -> &Neighbours {
        &self.neighbours
    }

    /// Chưa đặt gì: tiền tố mặc định, không địa chỉ website (service dựng ngoài chương trình, test).
    pub(crate) fn unset(book: AddressBook) -> Self {
        Websites::new(book, SiteResolver::new(SiteConfig::default(), None))
    }

    /// Đọc cài đặt của khách: gọi NGOÀI transaction.
    pub(crate) async fn load(&self, tenant: &TenantContext) -> Result<Addresses, Error> {
        let base = self.book.tenant(tenant).await?;
        let declared = self.book.declared(tenant, &base).await?;
        let mounts = addresses::mounts_of(&base, &declared);
        let used = prefix_history::in_use(&self.book, tenant).await?;
        // Chưa đặt địa chỉ website: chỉ nhận ra canonical dạng đường dẫn `/…`.
        let main = self.site.url(tenant).await?.unwrap_or_default();
        let mut websites = Vec::with_capacity(declared.len() + 1);
        for site in declared {
            // Không địa chỉ riêng, không tiền tố riêng: như website của cả khách.
            if site.entry.url.is_none() && site.address == base {
                continue;
            }
            let url = site.entry.url.as_deref().unwrap_or(&main);
            let urls = UrlBuilder::new(url, site.address);
            websites.push(Website { urls, org: Some(site.entry.org_id) });
        }
        websites.insert(0, Website { urls: UrlBuilder::new(&main, base), org: None });
        let taken = self.neighbours.taken(tenant).await?;
        Ok(Addresses { websites, mounts, used, taken })
    }

    /// Địa chỉ website của cả khách; `None`: chưa đặt.
    pub(crate) async fn main_url(&self, tenant: &TenantContext) -> Result<Option<String>, Error> {
        self.site.url(tenant).await
    }

    /// Các website như module khác thấy (`content::api::Content::websites`).
    pub(crate) async fn listed(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<crate::api::Website>, Error> {
        let base = self.book.tenant(tenant).await?;
        let main = self.site.url(tenant).await?;
        let declared = self.book.declared(tenant, &base).await?;
        let whole = crate::api::Website {
            key: None,
            org_id: addresses::tenant_unit(tenant),
            url: main.clone(),
            addresses: base.into(),
        };
        let others = declared.into_iter().map(|site| crate::api::Website {
            key: Some(site.key),
            org_id: site.entry.org_id,
            url: site.entry.url.or_else(|| main.clone()),
            addresses: site.address.into(),
        });
        Ok(std::iter::once(whole).chain(others).collect())
    }

    /// `canonical` (đã kiểm) sắp lưu cho mục `entry`: nếu là địa chỉ CŨ của chính nó (chuyển hướng tự động ở đó trỏ về nó)
    /// thì trả địa chỉ hiện tại, không thì trả nguyên. Địa chỉ cũ mà mục khác đã dùng lại không còn chuyển hướng tự động
    /// của mục này, nên canonical trỏ sang mục đó được giữ.
    pub(crate) async fn current(
        &self,
        tenant: &TenantContext,
        entry: &Entry,
        canonical: String,
    ) -> Result<String, Error> {
        if canonical.is_empty() {
            return Ok(canonical);
        }
        let addresses = self.load(tenant).await?;
        let read = tenant.db().read_latest();
        let published: Option<(String,)> = read
            .find::<PublishedListing>()
            .filter(PublishedListing::ENTRY_ID.eq(entry.id))
            .select((PublishedListing::PATH,))
            .all()
            .await?
            .into_iter()
            .next();
        let current = published.map_or_else(|| entry.path.clone(), |(path,)| path);
        let mut visible = Visible::default();
        let of = Owned::entry(entry);
        for website in &addresses.websites {
            let Some(path) = Addresses::local(website, &canonical, &of) else { continue };
            if path == entry.path || path == current {
                return Ok(canonical);
            }
            if !visible.check(&read, tenant, website, entry.org_id).await? {
                continue;
            }
            let former = read
                .find::<Redirect>()
                .filter(Redirect::LOCALE.eq(entry.locale.clone()))
                .filter(Redirect::SCOPE.eq(scope_of(&entry.kind).to_owned()))
                .filter(Redirect::FROM_PATH.eq(path))
                .filter(Redirect::SOURCE.eq(AUTO.to_owned()))
                .filter(Redirect::ENTRY_ID.eq(Some(entry.id)))
                .exists()
                .await?;
            if former {
                return Ok(Addresses::rewritten(website, &canonical, &of, &current));
            }
        }
        Ok(canonical)
    }
}

/// Thứ có địa chỉ mà canonical trỏ tới: ngôn ngữ, loại (`post`, `page`, `category`, `tag`) và nút.
struct Owned<'a> {
    locale: &'a str,
    kind: &'a str,
    org: Uuid,
}

impl<'a> Owned<'a> {
    fn entry(entry: &'a Entry) -> Self {
        Owned { locale: &entry.locale, kind: &entry.kind, org: entry.org_id }
    }
}

impl Addresses {
    /// Mọi tiền tố đang dùng ở các website của khách.
    pub(crate) fn mounts(&self) -> &Mounts {
        &self.mounts
    }

    /// Tiền tố của các module khác.
    pub(crate) fn taken(&self) -> &[Taken] {
        &self.taken
    }

    /// Các tiền tố đang dùng, để ghi vào sổ (`prefix_history.rs`).
    pub(crate) fn used(&self) -> &[prefix_history::Used] {
        &self.used
    }

    /// Địa chỉ trong ngôn ngữ và loại của `of` (như cột `path`) mà `canonical` trỏ tới trên `website`; `None`: nơi khác.
    fn local(website: &Website, canonical: &str, of: &Owned<'_>) -> Option<String> {
        // Website không phục vụ ngôn ngữ này thì không có địa chỉ nào của nó.
        if website.urls.locales().is_elsewhere(of.locale) {
            return None;
        }
        let root = website.urls.page(of.locale, "");
        let (own_origin, own_root) = split_url(&root);
        let (origin, tail) = split_url(canonical);
        if origin.is_some() && origin != own_origin {
            return None;
        }
        let without_fragment = tail.split('#').next().unwrap_or_default();
        if without_fragment.split_once('?').is_some_and(|(_, query)| !query.is_empty()) {
            return None;
        }
        let path = normalize_path(if tail.starts_with('/') { tail } else { "/" })?;
        let path = addresses::part(own_root, &path)?;
        addresses::part(website.urls.prefixes().of(scope_of(of.kind)), &path)
    }

    /// `canonical` với địa chỉ mới `path`, giữ dạng (đường dẫn hay URL đầy đủ). Dài quá mức cho phép thì giữ nguyên.
    fn rewritten(website: &Website, canonical: &str, of: &Owned<'_>, path: &str) -> String {
        let url = website.urls.entry(of.locale, of.kind, path);
        let url = if canonical.starts_with('/') { split_url(&url).1.to_owned() } else { url };
        if url.len() > URL_MAX_BYTES { canonical.to_owned() } else { url }
    }
}

/// Website nào thấy mục ở một nút: hỏi cây tổ chức một lần cho mỗi website, chỉ khi có canonical khớp.
#[derive(Default)]
struct Visible(HashMap<Uuid, bool>);

impl Visible {
    async fn check<D: Executor>(
        &mut self,
        db: &D,
        tenant: &TenantContext,
        website: &Website,
        org: Uuid,
    ) -> Result<bool, Error> {
        let Some(site) = website.org else { return Ok(true) };
        if let Some(known) = self.0.get(&site) {
            return Ok(*known);
        }
        let sees = scope::chain(db, tenant, site).await?.contains(&org);
        self.0.insert(site, sees);
        Ok(sees)
    }
}

/// Địa chỉ của `entry` và các trang con vừa đổi (trong `transaction` của việc đổi): viết lại canonical khớp đúng địa chỉ
/// cũ. Bản nháp theo cả địa chỉ nháp (`drafts`) lẫn địa chỉ đã đăng (`published`: dữ liệu ghi trước khi có luật này), bản
/// đã đăng chỉ theo địa chỉ đã đăng. Trang con cùng loại, ngôn ngữ, nút với `entry`.
///
/// Không ghi event SEO riêng: canonical là hệ quả của địa chỉ, và event của việc đổi địa chỉ đã nêu mọi mục.
pub(crate) async fn follow(
    transaction: &TenantTx,
    tenant: &TenantContext,
    addresses: &Addresses,
    entry: &Entry,
    drafts: &[PathChange],
    published: &[PathChange],
) -> Result<(), Error> {
    let by_entry = |changes: &[PathChange]| -> HashMap<Uuid, (String, String)> {
        changes
            .iter()
            .filter(|change| change.old_path != change.path)
            .map(|change| (change.entry_id, (change.old_path.clone(), change.path.clone())))
            .collect()
    };
    let (drafts, published) = (by_entry(drafts), by_entry(published));
    if drafts.is_empty() && published.is_empty() {
        return Ok(());
    }
    // Phần lớn mục không đặt canonical: một câu, thường không dòng nào.
    let rows: Vec<(Uuid, Uuid, String, String)> = transaction
        .find::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.is_in(drafts.keys().chain(published.keys()).copied()))
        .filter(SeoRow::CANONICAL_URL.ne(String::new()))
        .select((SeoRow::ID, SeoRow::ENTRY_ID, SeoRow::STAGE, SeoRow::CANONICAL_URL))
        .all()
        .await?;
    let now = Timestamp::now();
    let mut visible = Visible::default();
    let of = Owned::entry(entry);
    for (id, entry_id, stage, canonical) in rows {
        let draft = drafts.get(&entry_id).filter(|_| stage == STAGE_DRAFT);
        let changes: Vec<&(String, String)> =
            draft.into_iter().chain(published.get(&entry_id)).collect();
        for website in &addresses.websites {
            let Some(path) = Addresses::local(website, &canonical, &of) else { continue };
            let Some((_, new)) = changes.iter().find(|(old, _)| *old == path) else { continue };
            if !visible.check(transaction, tenant, website, of.org).await? {
                continue;
            }
            transaction
                .update::<SeoRow>()
                .set(SeoRow::CANONICAL_URL, Addresses::rewritten(website, &canonical, &of, new))
                .set(SeoRow::UPDATED_AT, now)
                .filter(SeoRow::ID.eq(id))
                .exec()
                .await?;
            break;
        }
    }
    Ok(())
}

/// Như [`follow`] cho chuyên mục / thẻ `term` vừa đổi slug ở ngôn ngữ `locale` từ `old` sang `new` (đường dẫn `/<slug>`). SEO của
/// chuyên mục không có bản nháp nên chỉ một dòng.
pub(crate) async fn follow_term(
    transaction: &TenantTx,
    tenant: &TenantContext,
    addresses: &Addresses,
    term: &Term,
    locale: &str,
    (old, new): (&str, &str),
) -> Result<(), Error> {
    let row = transaction
        .find::<TermSeoRow>()
        .filter(TermSeoRow::TERM_ID.eq(term.id))
        .filter(TermSeoRow::LOCALE.eq(locale.to_owned()))
        .filter(TermSeoRow::CANONICAL_URL.ne(String::new()))
        .one()
        .await?;
    let Some(row) = row else { return Ok(()) };
    let of = Owned { locale, kind: &term.kind, org: term.org_id };
    let mut visible = Visible::default();
    for website in &addresses.websites {
        if Addresses::local(website, &row.canonical_url, &of).as_deref() != Some(old)
            || !visible.check(transaction, tenant, website, of.org).await?
        {
            continue;
        }
        let url = Addresses::rewritten(website, &row.canonical_url, &of, new);
        transaction
            .update::<TermSeoRow>()
            .set(TermSeoRow::CANONICAL_URL, url)
            .filter(TermSeoRow::ID.eq(row.id))
            .exec()
            .await?;
        break;
    }
    Ok(())
}
