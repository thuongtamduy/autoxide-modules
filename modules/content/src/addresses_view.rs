//! Xem quy ước địa chỉ của các website và thử trước khi đổi (`GET /addresses`, `POST /addresses/check`, tool MCP).
//!
//! Vì sao cần: tiền tố là cài đặt của khách, mà core chỉ cho kiểm TỪNG giá trị lúc lưu. Trùng nhau giữa hai cài đặt, trùng ngôn
//! ngữ, trùng một trang đã có thì lúc lưu không thấy được — tiền tố trùng nhau hay trùng ngôn ngữ bị bỏ qua lúc chạy, trang có
//! sẵn thì thắng bài viết ở cùng địa chỉ. Ở đây nói rõ chỗ nào sai; giao diện gọi `check` trước khi lưu. Core cho module kiểm
//! cài đặt với dữ liệu của khách thì bỏ được bước này (đã ghi `docs/CORE-REQUESTS.md`).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::addresses::{
    self, Address, AddressBook, OwnPrefixes, PREFIXED, PrefixProblem, Prefixes, parse_prefix,
    parse_term_prefix,
};
use crate::config::{Locales, OwnLocales};
use crate::entity::EntryListing;
use crate::neighbours::{self, Neighbours};
use crate::permissions::CONTENT_READ;
use crate::prefix_history::{self, UsedPrefix};
use crate::public::PublishedListing;
use crate::redirects::{CATEGORIES, POSTS};
use crate::scope;
use crate::service::EntryKind;

/// Quy ước của một website, như người quản trị xem.
#[derive(Debug)]
pub(crate) struct AddressView {
    /// Khoá trong `content.sites`; `None`: chung của khách.
    pub site: Option<String>,
    pub org: Uuid,
    pub address: Address,
    /// (phạm vi, tiền tố) từng dùng, nay chuyển hướng tới tiền tố hiện tại.
    pub former: Vec<(String, String)>,
    pub problems: Vec<Error>,
}

/// Tiền tố muốn thử, chưa kiểm; `None`: như đang đặt.
#[derive(Debug, Clone, Default)]
pub(crate) struct Wanted {
    /// Khoá website; `None`: cài đặt chung của khách.
    pub site: Option<String>,
    pub post: Option<String>,
    pub category: Option<String>,
    pub tag: Option<String>,
    /// Ngôn ngữ của website; chỉ đi cùng `site`.
    pub locales: Option<Vec<String>>,
    pub default_locale: Option<String>,
}

pub(crate) struct AddressViews {
    book: AddressBook,
    neighbours: Neighbours,
}

impl AddressViews {
    pub(crate) fn new(book: AddressBook, neighbours: Neighbours) -> Self {
        AddressViews { book, neighbours }
    }

    /// Quy ước chung của khách rồi của từng website người gọi đọc được. Ba câu cho mọi website, cộng một lần kiểm quyền mỗi nút.
    pub(crate) async fn all(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Vec<AddressView>, Error> {
        let locales = self.book.locales().for_tenant(tenant).await?;
        let settled = self.book.tenant_prefixes(tenant, &locales).await?;
        let base = Address { prefixes: settled.prefixes, locales };
        let root = addresses::tenant_unit(tenant);
        let mut found: Vec<(_, Uuid, _, Vec<Error>)> = Vec::new();
        found.push((None, root, base.clone(), settled.problem.iter().map(problem_error).collect()));
        for site in self.book.declared(tenant, &base).await? {
            let mut problems: Vec<Error> = site.problem.iter().map(problem_error).collect();
            problems.extend(not_enabled(&site.entry.locales(), &base.locales));
            found.push((Some(site.key), site.entry.org_id, site.address, problems));
        }
        let read = tenant.db().read();
        // Website cùng nút hỏi quyền một lần.
        let mut readable: Vec<(Uuid, bool)> = Vec::new();
        for (_, org, ..) in &found {
            if !readable.iter().any(|(known, _)| known == org) {
                readable.push((*org, scope::allows(principal, &read, &CONTENT_READ, *org).await?));
            }
        }
        found.retain(|(_, org, ..)| readable.contains(&(*org, true)));
        let mut units: Vec<Uuid> = found.iter().map(|(_, org, ..)| *org).collect();
        units.push(root);
        let used = prefix_history::of_units(&read, units).await?;
        let prefixes = found.iter().flat_map(|(_, _, address, _)| all_of(&address.prefixes));
        let pages = pages_at(tenant, prefixes.collect()).await?;
        // Mỗi website chỉ nói tới trang nó thấy: người đọc một chi nhánh không biết trang của chi nhánh khác.
        let mut here = Vec::with_capacity(found.len());
        for (site, org, ..) in &found {
            here.push(on_site(tenant, principal, site.is_some(), *org, &pages).await?);
        }
        Ok(found
            .into_iter()
            .zip(here)
            .map(|((site, org, address, mut problems), pages)| {
                let own = all_of(&address.prefixes);
                problems.extend(
                    pages
                        .iter()
                        .filter(|(path, _)| own.contains(path))
                        .map(|(path, id)| page_there(path, *id)),
                );
                let former = former_of(&used, &[org, root], &address.prefixes);
                AddressView { site, org, address, former, problems }
            })
            .collect())
    }

    /// Quy ước sẽ có khi đặt `wanted`, hay lỗi nói vì sao không được: tiền tố sai dạng, trùng nhau, trùng ngôn ngữ (422), trùng
    /// trang đã có (409). Không ghi gì.
    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        wanted: Wanted,
    ) -> Result<AddressView, Error> {
        let base = self.book.tenant(tenant).await?;
        let (org, current, set) = match wanted.site.as_deref().map(str::trim) {
            None => (addresses::tenant_unit(tenant), base.clone(), OwnLocales::default()),
            Some(key) => {
                let mut declared = self.book.declared(tenant, &base).await?.into_iter();
                let site = declared.find(|site| site.key == key);
                let site = site.ok_or_else(|| crate::sites::site_not_found(key))?;
                (site.entry.org_id, site.address, site.entry.locales())
            }
        };
        let read = tenant.db().read_latest();
        principal.require_at(&read, &CONTENT_READ, scope::target(org)).await?;
        let mut problems = Vec::new();
        let asked = (wanted.locales.as_deref(), wanted.default_locale.as_deref());
        let languages = match asked {
            (None, None) => None,
            _ if wanted.site.is_none() => {
                // Của cả khách là hai cài đặt `content.locales`, `content.default_locale`, core kiểm lúc lưu.
                problems.push(FieldError::new(
                    "locales",
                    "not_allowed",
                    "only for a website: the languages of the tenant are the setting `content.locales`",
                ));
                None
            }
            (list, default) => {
                // Trường không gửi giữ như đang đặt.
                let (list, default) =
                    (list.or(set.list.as_deref()), default.or(set.default.as_deref()));
                let own = OwnLocales::parse(list, default);
                if own.is_none() {
                    problems.push(FieldError::new(
                        "locales",
                        "invalid",
                        "must be language codes such as `vi` or `en-US`, with the default language among them",
                    ));
                }
                own
            }
        };
        let mut parsed = |field: &'static str,
                          raw: Option<String>,
                          parse: fn(&str) -> Option<String>| {
            let raw = raw?;
            let prefix = parse(&raw);
            if prefix.is_none() {
                problems.push(FieldError::new(
                    field,
                    "invalid",
                    "must be a path such as `/bai-viet`: lowercase letters, digits and `-`, at most 100 characters (only the one of posts may be `/`)",
                ));
            }
            prefix
        };
        let own = OwnPrefixes {
            post: parsed("post_prefix", wanted.post, parse_prefix),
            category: parsed("category_prefix", wanted.category, parse_term_prefix),
            tag: parsed("tag_prefix", wanted.tag, parse_term_prefix),
        };
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        if let Some(problem) =
            languages.as_ref().and_then(|languages| not_enabled(languages, &base.locales))
        {
            return Err(problem);
        }
        let prefixes = current.prefixes.with(&own);
        if let Some(problem) = prefixes.problem(&base.locales) {
            return Err(problem_error(&problem));
        }
        let taken = self.neighbours.taken(tenant).await?;
        neighbours::check_prefixes(
            &taken,
            wanted.site.as_deref().map(str::trim),
            &all_of(&prefixes),
        )?;
        if wanted.site.is_none() {
            // Đổi chung cho cả khách là đổi luôn ở website không đặt riêng.
            let base = Address { prefixes: prefixes.clone(), locales: base.locales.clone() };
            for site in self.book.declared(tenant, &base).await? {
                let own = all_of(&site.address.prefixes);
                neighbours::check_prefixes(&taken, Some(&site.key), &own)?;
            }
        }
        let pages = pages_at(tenant, all_of(&prefixes)).await?;
        let pages = on_site(tenant, principal, wanted.site.is_some(), org, &pages).await?;
        if let Some((path, id)) = pages.into_iter().next() {
            return Err(page_there(&path, id));
        }
        let root = addresses::tenant_unit(tenant);
        let used = prefix_history::of_units(&tenant.db().read(), vec![org, root]).await?;
        let mut former = former_of(&used, &[org, root], &prefixes);
        // Tiền tố đang dùng sẽ thành tiền tố cũ.
        for scope in PREFIXED {
            let now = (scope.to_owned(), current.prefixes.of(scope).to_owned());
            if now.1 != prefixes.of(scope) && !former.contains(&now) {
                former.push(now);
            }
        }
        let locales = languages.map_or(current.locales, |own| base.locales.narrowed(&own));
        let address = Address { prefixes, locales };
        Ok(AddressView { site: wanted.site, org, address, former, problems: Vec::new() })
    }
}

/// Các trang trong `pages` mà website ở nút `org` thấy; website của cả khách (`own` là `false`): mọi trang người gọi đọc được. Trang của nút trên mà
/// người gọi không đọc được: đang đăng thì ai cũng biết nó ở đó, nói mà không kèm ID; bản nháp thì không nói gì (nó không đăng vào đó được).
async fn on_site(
    tenant: &TenantContext,
    principal: &Principal,
    own: bool,
    org: Uuid,
    pages: &[Found],
) -> Result<Vec<(String, Option<Uuid>)>, Error> {
    let mut here = Vec::new();
    if pages.is_empty() {
        return Ok(here);
    }
    let read = tenant.db().read_latest();
    let units = scope::chain(&read, tenant, org).await?;
    for (path, id, unit, published) in pages {
        if own && !units.contains(unit) {
            continue;
        }
        let readable = scope::allows(principal, &read, &CONTENT_READ, *unit).await?;
        let one = (path.clone(), readable.then_some(*id));
        if (readable || (own && *published)) && !here.contains(&one) {
            here.push(one);
        }
    }
    Ok(here)
}

fn all_of(prefixes: &Prefixes) -> Vec<String> {
    PREFIXED.into_iter().map(|scope| prefixes.of(scope).to_owned()).collect()
}

/// Tiền tố từng dùng ở `units` mà nay không dùng, mỗi cái một lần.
fn former_of(used: &[UsedPrefix], units: &[Uuid], now: &Prefixes) -> Vec<(String, String)> {
    let mut former: Vec<(String, String)> = Vec::new();
    for row in used.iter().filter(|row| units.contains(&row.org_id)) {
        let one = (row.scope.clone(), row.prefix.clone());
        if now.of(&row.scope) != row.prefix && !former.contains(&one) {
            former.push(one);
        }
    }
    former
}

/// Địa chỉ, ID, nút, đang đăng hay không.
type Found = (String, Uuid, Uuid, bool);

/// Trang (nháp hay đã đăng) nằm đúng ở một địa chỉ trong `paths`: trang con của nó che bài viết, chuyên mục, thẻ ở đó. Không
/// phải tìm trang nằm dưới: trang con nào cũng có trang cha ở đúng địa chỉ. Hai câu, theo index slug và index địa chỉ.
async fn pages_at(tenant: &TenantContext, paths: Vec<String>) -> Result<Vec<Found>, Error> {
    let mut paths: Vec<String> = paths.into_iter().filter(|path| !path.is_empty()).collect();
    paths.sort_unstable();
    paths.dedup();
    let page = EntryKind::Page.as_str().to_owned();
    let read = tenant.db().read_latest();
    let slugs: Vec<String> =
        paths.iter().filter_map(|path| path.rsplit('/').next().map(str::to_owned)).collect();
    let drafts: Vec<(String, Uuid, Uuid)> = read
        .find::<EntryListing>()
        .filter(EntryListing::KIND.eq(page.clone()))
        .filter(EntryListing::SLUG.is_in(slugs))
        .filter(EntryListing::PATH.is_in(paths.clone()))
        .select((EntryListing::PATH, EntryListing::ID, EntryListing::ORG_ID))
        .all()
        .await?;
    let published: Vec<(String, Uuid, Uuid)> = read
        .find::<PublishedListing>()
        .filter(PublishedListing::KIND.eq(page))
        .filter(PublishedListing::PATH.is_in(paths))
        .select((PublishedListing::PATH, PublishedListing::ENTRY_ID, PublishedListing::ORG_ID))
        .all()
        .await?;
    let with = |published: bool| move |(path, id, unit)| (path, id, unit, published);
    let mut found: Vec<Found> = drafts.into_iter().map(with(false)).collect();
    found.extend(published.into_iter().map(with(true)));
    found.sort_unstable();
    found.dedup();
    Ok(found)
}

/// Tên trường của phạm vi `scope`, như trong cài đặt và thân request.
pub(crate) fn field_of(scope: &str) -> &'static str {
    match scope {
        POSTS => "post_prefix",
        CATEGORIES => "category_prefix",
        _ => "tag_prefix",
    }
}

fn problem_error(problem: &PrefixProblem) -> Error {
    match problem {
        PrefixProblem::Duplicate { prefix } => Error::new(
            ErrorKind::Validation,
            "content.prefix_duplicate",
            "Posts, categories and tags need three different address prefixes, but two of them are `{prefix}`.",
        )
        .with_param("prefix", if prefix.is_empty() { "/" } else { prefix }),
        PrefixProblem::Locale { prefix, locale } => Error::new(
            ErrorKind::Validation,
            "content.prefix_is_locale",
            "The address prefix `{prefix}` starts with `{locale}`, a language of this website: addresses there belong to \
             that language.",
        )
        .with_param("prefix", prefix)
        .with_param("locale", locale),
    }
}

/// Website khai một ngôn ngữ khách chưa bật: ngôn ngữ đó không được phục vụ.
fn not_enabled(own: &OwnLocales, tenant: &Locales) -> Option<Error> {
    let mut asked = own.list.iter().flatten().chain(&own.default);
    let locale = asked.find(|locale| !tenant.allows(locale))?;
    Some(
        Error::new(
            ErrorKind::Validation,
            "content.site_locale_not_enabled",
            "The website asks for the language `{locale}`, which the tenant has not enabled. Enabled languages: {allowed}.",
        )
        .with_param("locale", locale)
        .with_param("allowed", tenant.list().join(", ")),
    )
}

fn page_there(path: &str, id: Option<Uuid>) -> Error {
    let Some(id) = id else {
        return Error::conflict(
            "content.prefix_is_other_page",
            "A page of a unit above this website is at `{prefix}`: it and its subpages would hide what is under this address \
             prefix. Choose another prefix.",
        )
        .with_param("prefix", path);
    };
    Error::conflict(
        "content.prefix_is_page",
        "The page `{id}` is at `{prefix}`: it and its subpages would hide what is under this address prefix. Choose \
         another prefix, or change the slug of the page first.",
    )
    .with_param("prefix", path)
    .with_param("id", id)
}
