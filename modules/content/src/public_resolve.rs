//! Tra một địa chỉ của website (`GET /public/resolve`): bài / trang đang đăng, chuyên mục / thẻ đang hiện, hay chuyển hướng.
//!
//! Thứ tự: thứ ĐANG HIỆN ở đúng địa chỉ (trang, rồi bài viết, chuyên mục, thẻ ở phần sau tiền tố của chúng); rồi chuyển hướng
//! phạm vi `site` ở đúng địa chỉ đầy đủ (chuyển hướng tay của người quản trị thắng); rồi chuyển hướng của phần sau tiền tố
//! (`post`, `category`, `tag`; đích `/…` ghép lại tiền tố); rồi, địa chỉ nằm dưới một tiền tố website từng dùng
//! (`prefix_history.rs`), 301 tới địa chỉ hiện tại. Chuyển hướng 410 → lỗi 410 `content.public_gone`; không có gì → 404
//! `content.public_not_found`. Mục đang bị ẩn vì lý do pháp lý (`restrictions.rs`): 451 `content.public_restricted` ở mọi địa
//! chỉ của nó, cả dưới tiền tố cũ. Chuyên mục / thẻ đứng trước nó ở địa chỉ đó cũng nhường: chúng tự hiện khi có bài đầu tiên, nên không
//! thì 451 mất lúc nào không ai biết (`restrictions_view.rs` tính cùng luật).
//!
//! Chuyên mục / thẻ chưa có bài đang đăng báo như không có, ở địa chỉ hiện tại lẫn địa chỉ cũ.

use autoxide_kernel::db::{Queries as _, TenantRead};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::tenancy::TenantContext;

use crate::addresses::{self, Address, PREFIXED, Place};
use crate::api::SiteChoice;
use crate::entity::EntryListing;
use crate::prefix_history;
use crate::public::{
    PublicEntry, PublicService, RESTRICTED, TermKey, TermView, checked_locale, live_term,
    restricted,
};
use crate::public_load;
use crate::publish::Published;
use crate::redirects::{self, AUTO, GONE, Redirect};
use crate::redirects_check::{self, URL_MAX_BYTES};
use crate::restrictions::Restriction;
use crate::service::EntryKind;
use crate::sites::{self, Site};

/// Mã của địa chỉ dưới tiền tố cũ: đã chuyển hẳn.
const MOVED: i32 = 301;

/// Kết quả tra một địa chỉ (404 / 410 là lỗi).
#[derive(Debug, Clone)]
pub(crate) enum Resolved {
    Entry(Box<PublicEntry>),
    Term(Box<TermView>),
    Redirect(Moved),
}

/// Chuyển hướng: mã (301 / 302 / 307 / 308) và đích (ASCII, đã ghép tiền tố khi cần).
#[derive(Debug, Clone)]
pub(crate) struct Moved {
    pub status: i32,
    /// Như `path` của mục: không tiền tố ngôn ngữ.
    pub location: String,
    /// Kèm tiền tố ngôn ngữ.
    pub href: String,
}

/// Thứ đang hiện ở một địa chỉ.
enum Live {
    Entry(Box<Published>),
    Term(Box<TermView>),
}

/// Một lần tra: ngữ cảnh chung của mọi bước.
struct Lookup<'a> {
    service: &'a PublicService,
    tenant: &'a TenantContext,
    read: &'a TenantRead<'a>,
    site: Option<&'a Site>,
    address: &'a Address,
    locale: &'a str,
    /// Địa chỉ được hỏi, để báo lỗi.
    path: &'a str,
}

impl PublicService {
    /// Tra địa chỉ `path` trong ngôn ngữ `locale`: `path` khi đó không có tiền tố ngôn ngữ. Không nêu `locale` thì `path` là
    /// đúng địa chỉ người đọc gõ, ngôn ngữ lấy từ tiền tố của nó.
    /// Có `site`: chỉ nội dung và chuyển hướng của nút website đó và các nút trên; của nhánh khác báo như không có.
    pub(crate) async fn resolve(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: Option<&str>,
        path: &str,
    ) -> Result<Resolved, Error> {
        let path = checked_path(path)?;
        let site = self.site(tenant, site).await?;
        let address = self.address(tenant, site.as_ref()).await?;
        let (locale, path) = match locale {
            Some(locale) => (checked_locale(&address, locale)?, path.as_str()),
            None => {
                let (locale, path) = address.split(&path);
                (locale.to_owned(), path)
            }
        };
        let read = tenant.db().read();
        let lookup = Lookup {
            service: self,
            tenant,
            read: &read,
            site: site.as_ref(),
            address: &address,
            locale: &locale,
            path,
        };
        let (found, by_term) = lookup.steps(true).await?;
        if by_term && lookup.any_restricted().await? {
            // Không kể chuyên mục / thẻ mà là 451 thì 451 thắng.
            match lookup.steps(false).await {
                Err(error) if error.code() == RESTRICTED => return Err(error),
                _ => {}
            }
        }
        Ok(found)
    }
}

impl Lookup<'_> {
    /// Đi hết các bước. `terms`: có kể chuyên mục / thẻ không. Kèm kết quả: nó là trang của một chuyên mục / thẻ hay dẫn tới đó.
    async fn steps(&self, terms: bool) -> Result<(Resolved, bool), Error> {
        let Lookup { address, path, .. } = *self;
        // 1. Đang hiện: trang ở đúng địa chỉ, rồi thứ ở phần sau từng tiền tố.
        if let Some(live) = self.live(redirects::SITE, path, terms).await? {
            return self.show(live).await;
        }
        let parts: Vec<(&str, String)> = PREFIXED
            .into_iter()
            .filter_map(|scope| Some((scope, addresses::part(address.prefixes.of(scope), path)?)))
            .collect();
        for (scope, part) in &parts {
            if let Some(live) = self.live(scope, part, terms).await? {
                return self.show(live).await;
            }
        }

        // 2. Chuyển hướng `site` ở đúng địa chỉ đầy đủ (người quản trị thắng). Riêng 410 TỰ ĐỘNG (một trang cũ từng ở địa chỉ
        //    này) nhường các bước sau: một bài viết sau đó dùng lại địa chỉ rồi đổi slug thì địa chỉ này dẫn tới bài viết,
        //    không phải "đã gỡ".
        let mut taken_down = false;
        if let Some(redirect) = self.redirect(redirects::SITE, path).await? {
            self.ensure_not_restricted(&redirect).await?;
            if redirect.source == AUTO && redirect.status_code == GONE {
                taken_down = true;
            } else {
                return Ok((self.follow(redirect)?, false));
            }
        }

        // 3. Chuyển hướng của phần sau tiền tố.
        for (scope, part) in &parts {
            if let Some(found) = self.moved(scope, part, terms).await? {
                return Ok(found);
            }
        }

        // 4. Địa chỉ dưới tiền tố website từng dùng.
        let units = match self.site {
            Some(site) => site.chain.clone(),
            None => vec![addresses::tenant_unit(self.tenant)],
        };
        for old in prefix_history::of_units(self.read, units).await? {
            let scope = old.scope.as_str();
            if address.prefixes.of(scope) == old.prefix {
                continue;
            }
            let Some(part) = addresses::part(&old.prefix, path) else { continue };
            if let Some(live) = self.live(scope, &part, terms).await? {
                return self.point_to(live);
            }
            if let Some(found) = self.moved(scope, &part, terms).await? {
                return Ok(found);
            }
        }
        Err(if taken_down { gone(path) } else { not_found(path) })
    }

    /// Có mục nào của ngôn ngữ này đang bị ẩn. Đi trong index một phần của lệnh chưa gỡ, thường không dòng nào.
    async fn any_restricted(&self) -> Result<bool, Error> {
        self.read
            .find::<Restriction>()
            .filter(Restriction::LIFTED_AT.is_null())
            .filter(Restriction::LOCALE.eq(self.locale.to_owned()))
            .exists()
            .await
    }

    /// Thứ đang hiện ở `path` của phạm vi `scope`. Của nhánh khác (website không thấy) coi như không có. Mục tra một dòng
    /// qua unique `(tenant_id, kind, locale, path)`; mục đang bị ẩn vẫn trả ra (người gọi báo 451).
    async fn live(&self, scope: &str, path: &str, terms: bool) -> Result<Option<Live>, Error> {
        let kind = match scope {
            redirects::SITE => EntryKind::Page,
            redirects::POSTS => EntryKind::Post,
            kind => {
                // Slug là một đoạn: `/a/b` dưới tiền tố không phải địa chỉ của chuyên mục nào.
                let slug = &path[1..];
                if !terms || slug.is_empty() || slug.contains('/') {
                    return Ok(None);
                }
                return self.term(kind, TermKey::Slug(slug)).await;
            }
        };
        let found = self
            .read
            .find::<Published>()
            .filter(Published::KIND.eq(kind.as_str().to_owned()))
            .filter(Published::LOCALE.eq(self.locale.to_owned()))
            .filter(Published::PATH.eq(path.to_owned()))
            .one()
            .await?
            .filter(|found| sites::visible(self.site, found.org_id));
        Ok(found.map(|found| Live::Entry(Box::new(found))))
    }

    async fn term(&self, kind: &str, key: TermKey<'_>) -> Result<Option<Live>, Error> {
        let found = live_term(self.read, self.site, self.address, self.locale, kind, key).await?;
        Ok(found.map(|(term, _)| Live::Term(Box::new(term))))
    }

    /// Trả thứ đang hiện `live` cho người đọc.
    async fn show(&self, live: Live) -> Result<(Resolved, bool), Error> {
        match live {
            Live::Entry(entry) if entry.restricted => Err(restricted()),
            Live::Entry(entry) => {
                let entry =
                    self.service.decorate_entry(self.read, self.site, *entry, self.address).await?;
                Ok((Resolved::Entry(Box::new(entry)), false))
            }
            Live::Term(term) => Ok((Resolved::Term(term), true)),
        }
    }

    /// 301 tới địa chỉ hiện tại của `live`.
    fn point_to(&self, live: Live) -> Result<(Resolved, bool), Error> {
        let by_term = matches!(live, Live::Term(_));
        let place = match live {
            Live::Entry(entry) if entry.restricted => return Err(restricted()),
            Live::Entry(entry) => {
                let scope = addresses::scope_of(&entry.kind);
                self.address.place(self.locale, scope, &entry.path)
            }
            Live::Term(term) => term.place,
        };
        let moved = Moved { status: MOVED, location: place.path, href: place.href };
        Ok((Resolved::Redirect(moved), by_term))
    }

    /// Chuyển hướng website thấy được ở nguồn `path` của phạm vi `scope`.
    async fn redirect(&self, scope: &str, path: &str) -> Result<Option<Redirect>, Error> {
        let redirects = self.service.redirects();
        let found = redirects.lookup(self.tenant, scope, self.locale, path).await?;
        Ok(found.filter(|found| sites::visible(self.site, found.org_id)))
    }

    /// Chuyển hướng ở `path` của phạm vi `scope` (có tiền tố). Chuyển hướng tự động của chuyên mục / thẻ chỉ có tác dụng khi
    /// trang đích đang hiện, và luôn tới địa chỉ hiện tại của nó.
    async fn moved(
        &self,
        scope: &str,
        path: &str,
        terms: bool,
    ) -> Result<Option<(Resolved, bool)>, Error> {
        let Some(redirect) = self.redirect(scope, path).await? else { return Ok(None) };
        self.ensure_not_restricted(&redirect).await?;
        let term = redirect.term_id.filter(|_| redirect.source == AUTO);
        match term {
            Some(_) if redirect.status_code != GONE && !terms => Ok(None),
            Some(term) if redirect.status_code != GONE => {
                let live = self.term(scope, TermKey::Id(term)).await?;
                live.map(|live| self.point_to(live)).transpose()
            }
            _ => Ok(Some((self.follow(redirect)?, false))),
        }
    }

    /// Chuyển hướng tìm được → kết quả. 410 → lỗi `content.public_gone`. Đích `/…` được ghép tiền tố của phạm vi; URL
    /// `http(s)` giữ nguyên.
    fn follow(&self, redirect: Redirect) -> Result<Resolved, Error> {
        match redirect.to_url {
            Some(url) if redirect.status_code != GONE => {
                let location = match url.starts_with('/') {
                    true => self.address.prefixes.full(&redirect.scope, &url),
                    false => url,
                };
                let Place { path: location, href } = self.address.target(self.locale, &location);
                Ok(Resolved::Redirect(Moved { status: redirect.status_code, location, href }))
            }
            _ => Err(gone(self.path)),
        }
    }

    /// Chuyển hướng tự động là địa chỉ cũ của một mục: mục đang bị ẩn thì địa chỉ cũ cũng trả 451, không dẫn (301) tới địa
    /// chỉ hiện tại và không nói "đã gỡ" (410) khi mục được gỡ trong lúc ẩn.
    async fn ensure_not_restricted(&self, redirect: &Redirect) -> Result<(), Error> {
        let Some(entry_id) = redirect.entry_id.filter(|_| redirect.source == AUTO) else {
            return Ok(());
        };
        let hidden = self
            .read
            .find::<EntryListing>()
            .filter(EntryListing::ID.eq(entry_id))
            .filter(EntryListing::RESTRICTED.eq(true))
            .exists()
            .await?;
        if hidden { Err(restricted()) } else { Ok(()) }
    }
}

impl PublicService {
    async fn decorate_entry(
        &self,
        read: &TenantRead<'_>,
        site: Option<&Site>,
        published: Published,
        address: &Address,
    ) -> Result<PublicEntry, Error> {
        let ids = [published.entry_id];
        let mut decorations =
            public_load::decorations(read, site, address, &ids, &published.locale).await?;
        let seo = public_load::published_seo(read, published.entry_id).await?;
        let translations = public_load::translations(read, published.entry_id)
            .await?
            .into_iter()
            .filter(|other| address.locales.allows(&other.locale))
            .filter(|other| sites::visible(site, other.org_id))
            .map(|other| {
                let scope = addresses::scope_of(&other.kind);
                let place = address.place(&other.locale, scope, &other.path);
                (other.locale, place)
            })
            .collect();
        let scope = addresses::scope_of(&published.kind);
        Ok(PublicEntry {
            terms: decorations.terms.remove(&published.entry_id).unwrap_or_default(),
            authors: decorations.authors.remove(&published.entry_id).unwrap_or_default(),
            place: address.place(&published.locale, scope, &published.path),
            seo,
            translations,
            published,
        })
    }
}

/// Địa chỉ hỏi: chuẩn hoá như nguồn chuyển hướng (bỏ query / mảnh, gộp `//`, bỏ `/` cuối, giải `%XX` an toàn). Sai
/// dạng hay quá dài: 400 `content.public_path_invalid`.
fn checked_path(raw: &str) -> Result<String, Error> {
    if raw.len() > URL_MAX_BYTES {
        return Err(path_invalid());
    }
    redirects_check::normalize_path(raw).ok_or_else(path_invalid)
}

// `code` là hợp đồng với client và là i18n key; bản tiếng Việt ở `locales/vi.json`, mô tả ở `ERRORS.md`.

fn path_invalid() -> Error {
    Error::bad_request(
        "content.public_path_invalid",
        "The address must be a path of this website starting with `/`, at most 2048 bytes, without control \
         characters, `\\`, broken `%` escapes or `.` / `..` segments.",
    )
}

fn not_found(path: &str) -> Error {
    Error::not_found(
        "content.public_not_found",
        "Nothing is published at `{path}` in this language.",
    )
    .with_param("path", path)
}

fn gone(path: &str) -> Error {
    Error::new(
        ErrorKind::Gone,
        "content.public_gone",
        "The content at `{path}` was taken down and will not come back.",
    )
    .with_param("path", path)
}
