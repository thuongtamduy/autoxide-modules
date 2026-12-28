//! Quy ước địa chỉ công khai, MỘT chỗ cho cả module (`resolve`, `href`, sitemap, feed, canonical, chuyển hướng, menu).
//!
//! Trong site: trang `/<slug>` (trang con theo cây), bài viết, chuyên mục, thẻ dưới tiền tố riêng của từng loại
//! (`/bai-viet`, `/chuyen-muc`, `/the`). Ngôn ngữ mặc định không có tiền tố ngôn ngữ, ngôn ngữ khác thêm `/<mã>` đứng
//! trước ([`Address::href`]).
//!
//! Ba tầng cho mỗi tiền tố: website (`content.sites`), không đặt thì khách (`content.post_prefix`…), không đặt thì cấu hình
//! chung (`APP_CONTENT_POST_PREFIX`…). Bộ ba sai luật ([`Prefixes::problem`]) thì BỎ cả tầng đó, dùng tầng trên — như mọi giá trị
//! cài đặt sai: website không bao giờ hỏng vì cài đặt. Lúc lưu thì `setting_guard.rs` từ chối bộ sai; bộ sai vì lý do khác được báo ở `GET /addresses`,
//! và thử trước được bằng `POST /addresses/check` (`addresses_view.rs`).
//!
//! Database không lưu tiền tố: bài, chuyên mục, thẻ và chuyển hướng của chúng ghi địa chỉ SAU tiền tố (`/<slug>`) kèm phạm vi
//! (`redirects::POSTS`…), nên đổi tiền tố không phải viết lại dòng nào. Địa chỉ dưới tiền tố cũ: `prefix_history.rs`.

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};
use uuid::Uuid;

use crate::api::SiteAddresses;
use crate::config::{LocaleResolver, Locales, OwnLocales};
use crate::redirects::{CATEGORIES, POSTS, SITE, TAGS};
use crate::scope;
use crate::service::EntryKind;
use crate::sites::{self, Site, SiteEntry};

/// Độ dài tối đa của một tiền tố (byte).
const PREFIX_MAX_BYTES: usize = 100;

pub(crate) const POST_PREFIX: Setting = Setting::new(
    "APP_CONTENT_POST_PREFIX",
    "Where the website puts its posts: the path in front of every post's address, e.g. `/bai-viet` (a post `hello` is \
     read at `/bai-viet/hello`), or `/` for none. Lowercase letters, digits and `-`, segments separated by `/`, at most \
     100 characters. A tenant can set its own in the tenant setting `content.post_prefix`, a website in \
     `content.sites`. Changing this server-wide value redirects the old addresses only for the tenants that published \
     something while it was in use.",
)
.with_default("/bai-viet");

pub(crate) const CATEGORY_PREFIX: Setting = Setting::new(
    "APP_CONTENT_CATEGORY_PREFIX",
    "Where the website puts its categories: the path in front of a category's slug, e.g. `/chuyen-muc`. Same rules as \
     `APP_CONTENT_POST_PREFIX`, except that `/` is not allowed. A tenant can set its own in the tenant setting \
     `content.category_prefix`, a website in `content.sites`.",
)
.with_default("/chuyen-muc");

pub(crate) const TAG_PREFIX: Setting = Setting::new(
    "APP_CONTENT_TAG_PREFIX",
    "Where the website puts its tags: the path in front of a tag's slug, e.g. `/the`. Same rules as \
     `APP_CONTENT_CATEGORY_PREFIX`. A tenant can set its own in the tenant setting `content.tag_prefix`, a website in \
     `content.sites`.",
)
.with_default("/the");

pub(crate) const TENANT_POST_PREFIX: TenantSetting = TenantSetting::new(
    "content.post_prefix",
    "Where this tenant's websites put their posts: the path in front of every post's address, e.g. `/bai-viet`, or `/` \
     for none. Lowercase letters, digits and `-`, segments separated by `/`, at most 100 characters. A website can \
     have its own in `content.sites`. When unset, the server's value is used. Must differ from the prefixes of \
     categories and tags, from the languages of the website and from its pages: try it first with \
     `POST /api/v1/content/addresses/check`; prefixes that clash are refused. After a change, the old addresses \
     redirect to the new ones.",
)
.checked(check_post_prefix);

pub(crate) const TENANT_CATEGORY_PREFIX: TenantSetting = TenantSetting::new(
    "content.category_prefix",
    "Where this tenant's websites put their categories, e.g. `/chuyen-muc`. Same rules as `content.post_prefix`, \
     except that `/` is not allowed.",
)
.checked(check_term_prefix);

pub(crate) const TENANT_TAG_PREFIX: TenantSetting = TenantSetting::new(
    "content.tag_prefix",
    "Where this tenant's websites put their tags, e.g. `/the`. Same rules as `content.category_prefix`.",
)
.checked(check_term_prefix);

pub(crate) fn tenant_settings() -> [TenantSetting; 3] {
    [TENANT_POST_PREFIX, TENANT_CATEGORY_PREFIX, TENANT_TAG_PREFIX]
}

// ---- phân tích ------------------------------------------------------------------------------------------------------

/// `/bai-viet` → `/bai-viet`; `/` → `""` (không có tiền tố). Đoạn chỉ gồm chữ thường ASCII, chữ số, `-`; không `/` cuối.
pub(crate) fn parse_prefix(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw == "/" {
        return Some(String::new());
    }
    let rest = raw.strip_prefix('/')?;
    let valid = raw.len() <= PREFIX_MAX_BYTES
        && rest.split('/').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    valid.then(|| raw.to_owned())
}

/// Tiền tố chuyên mục / thẻ: bắt buộc có. Không có thì `/<slug>` của chúng lẫn với địa chỉ của trang.
pub(crate) fn parse_term_prefix(raw: &str) -> Option<String> {
    parse_prefix(raw).filter(|prefix| !prefix.is_empty())
}

pub(crate) fn post_prefix_value(raw: &str) -> Result<String, FieldError> {
    parse_prefix(raw).ok_or_else(|| {
        FieldError::new(
            "value",
            "invalid",
            "must be `/` or a path such as `/bai-viet`: lowercase letters, digits and `-`, at most 100 characters",
        )
    })
}

pub(crate) fn term_prefix_value(raw: &str) -> Result<String, FieldError> {
    parse_term_prefix(raw).ok_or_else(|| {
        FieldError::new(
            "value",
            "invalid",
            "must be a path such as `/chuyen-muc`: lowercase letters, digits and `-`, at most 100 characters",
        )
    })
}

fn check_post_prefix(raw: &str) -> Result<(), FieldError> {
    post_prefix_value(raw).map(drop)
}

fn check_term_prefix(raw: &str) -> Result<(), FieldError> {
    term_prefix_value(raw).map(drop)
}

// ---- ba tiền tố của một website -------------------------------------------------------------------------------------

/// Ba tiền tố đang hiệu lực ở một website, đã chuẩn (`post` có thể là `""`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prefixes {
    pub post: String,
    pub category: String,
    pub tag: String,
}

impl Default for Prefixes {
    fn default() -> Self {
        Prefixes {
            post: "/bai-viet".to_owned(),
            category: "/chuyen-muc".to_owned(),
            tag: "/the".to_owned(),
        }
    }
}

/// Phần tự đặt của một tầng (khách hay website); `None`: theo tầng trên.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OwnPrefixes {
    pub post: Option<String>,
    pub category: Option<String>,
    pub tag: Option<String>,
}

/// Vì sao một bộ ba tiền tố không dùng được.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrefixProblem {
    /// Hai loại cùng một tiền tố.
    Duplicate { prefix: String },
    /// Đoạn đầu là mã một ngôn ngữ của khách, chỗ của tiền tố ngôn ngữ.
    Locale { prefix: String, locale: String },
}

/// Các phạm vi có tiền tố, theo thứ tự `resolve` xét.
pub(crate) const PREFIXED: [&str; 3] = [POSTS, CATEGORIES, TAGS];

impl Prefixes {
    /// Đọc ba biến của chương trình (ở `Module::configure`); bộ ba sai luật thì khởi động báo.
    pub(crate) fn read(
        reader: &mut ConfigReader<'_>,
        locales: &Locales,
    ) -> Result<Prefixes, Invalid> {
        const TERM: &str = "must be a path such as `/chuyen-muc` (lowercase letters, digits and `-`, at most 100 \
                            characters)";
        let post = reader.get_with(&POST_PREFIX, |raw| {
            parse_prefix(raw).ok_or_else(|| {
                "must be `/` or a path such as `/bai-viet` (lowercase letters, digits and `-`, at most 100 characters)"
                    .to_owned()
            })
        })?;
        let category = reader.get_with(&CATEGORY_PREFIX, |raw| {
            let prefix = parse_term_prefix(raw).ok_or_else(|| TERM.to_owned())?;
            if prefix == post {
                return Err(format!("must differ from APP_CONTENT_POST_PREFIX ({post})"));
            }
            Ok(prefix)
        })?;
        reader
            .get_with(&TAG_PREFIX, |raw| {
                let tag = parse_term_prefix(raw).ok_or_else(|| TERM.to_owned())?;
                let all = Prefixes { post: post.clone(), category: category.clone(), tag };
                match all.problem(locales) {
                    None => Ok(all),
                    Some(PrefixProblem::Duplicate { prefix }) => {
                        Err(format!("must differ from the prefixes of posts and categories ({prefix})"))
                    }
                    Some(PrefixProblem::Locale { prefix, locale }) => Err(format!(
                        "the prefix {prefix} starts with the language code {locale} of APP_CONTENT_LOCALES"
                    )),
                }
            })
    }

    /// Bộ này với phần tự đặt `own` đè lên.
    pub(crate) fn with(&self, own: &OwnPrefixes) -> Prefixes {
        let pick = |own: &Option<String>, base: &String| own.as_ref().unwrap_or(base).clone();
        Prefixes {
            post: pick(&own.post, &self.post),
            category: pick(&own.category, &self.category),
            tag: pick(&own.tag, &self.tag),
        }
    }

    /// Ba tiền tố phải khác nhau, và đoạn đầu không là mã ngôn ngữ của khách (`/en/…` là bản tiếng Anh).
    pub(crate) fn problem(&self, locales: &Locales) -> Option<PrefixProblem> {
        let all = [&self.post, &self.category, &self.tag];
        for (index, prefix) in all.iter().enumerate() {
            if all[..index].contains(prefix) {
                return Some(PrefixProblem::Duplicate { prefix: (*prefix).clone() });
            }
            let head = prefix.split('/').nth(1).unwrap_or_default();
            if let Some(locale) = locales.matching(head).pop() {
                return Some(PrefixProblem::Locale { prefix: (*prefix).clone(), locale });
            }
        }
        None
    }

    /// Tiền tố của phạm vi `scope` (`""` với địa chỉ của website).
    pub(crate) fn of(&self, scope: &str) -> &str {
        match scope {
            POSTS => &self.post,
            CATEGORIES => &self.category,
            TAGS => &self.tag,
            _ => "",
        }
    }

    /// Địa chỉ đầy đủ trong site của `path` ghi ở phạm vi `scope`.
    pub(crate) fn full(&self, scope: &str, path: &str) -> String {
        under(self.of(scope), path)
    }

    /// Địa chỉ đầy đủ trong site của thứ loại `kind` (`post`, `page`, `category`, `tag`): trang giữ nguyên, thứ khác thêm tiền tố.
    pub(crate) fn entry(&self, kind: &str, path: &str) -> String {
        self.full(scope_of(kind), path)
    }
}

/// Phạm vi địa chỉ của loại `kind`: `post`, `page`, `category` hay `tag`.
pub(crate) fn scope_of(kind: &str) -> &'static str {
    match kind {
        kind if kind == EntryKind::Post.as_str() => POSTS,
        "category" => CATEGORIES,
        "tag" => TAGS,
        _ => SITE,
    }
}

/// `path` (bắt đầu bằng `/`) dưới `prefix`; `/` là chính tiền tố.
fn under(prefix: &str, path: &str) -> String {
    if path == "/" && !prefix.is_empty() { prefix.to_owned() } else { format!("{prefix}{path}") }
}

/// Phần sau `prefix` của địa chỉ `path` (`/bai-viet/a` → `/a`); không có tiền tố thì cả `path`. `None`: địa chỉ không nằm
/// dưới tiền tố (kể cả đúng bằng tiền tố — đó là trang danh sách của website).
pub(crate) fn part(prefix: &str, path: &str) -> Option<String> {
    if prefix.is_empty() {
        return Some(path.to_owned());
    }
    let rest = path.strip_prefix(prefix)?;
    (rest.starts_with('/') && rest.len() > 1).then(|| rest.to_owned())
}

/// Mọi tiền tố đang dùng ở các website của khách. Kiểm lúc GHI (chuyển hướng, địa chỉ của mục đang bị ẩn, slug của trang) xét
/// hết các website một lần: địa chỉ là chung cả khách, và người ghi thường không biết website nào sẽ hỏi.
#[derive(Debug, Clone, Default)]
pub(crate) struct Mounts {
    /// Mỗi bộ tiền tố một lần.
    all: Vec<Prefixes>,
    websites: Vec<Mounted>,
}

/// Quy ước địa chỉ của một website, hay của cả khách khi không nêu website nào (`key`, `org` đều `None`).
#[derive(Debug, Clone)]
pub(crate) struct Mounted {
    pub key: Option<String>,
    pub org: Option<Uuid>,
    pub address: Address,
}

impl Mounts {
    /// Cả khách trước, rồi từng website khai trong `content.sites`.
    pub(crate) fn websites(&self) -> &[Mounted] {
        &self.websites
    }

    /// Các tiền tố của phạm vi `scope`, mỗi cái một lần. Địa chỉ của website không có tiền tố.
    fn of<'a>(&'a self, scope: &str) -> Vec<&'a str> {
        if !PREFIXED.contains(&scope) {
            return vec![""];
        }
        let mut found: Vec<&str> = Vec::new();
        for prefixes in &self.all {
            let prefix = prefixes.of(scope);
            if !found.contains(&prefix) {
                found.push(prefix);
            }
        }
        found
    }

    /// Các địa chỉ đầy đủ mà `path` của phạm vi `scope` có ở các website (thường một).
    pub(crate) fn full(&self, scope: &str, path: &str) -> Vec<String> {
        self.of(scope).into_iter().map(|prefix| under(prefix, path)).collect()
    }

    /// Các đường dẫn như ghi trong bảng (ở phạm vi nào đó) của địa chỉ đầy đủ `address`.
    pub(crate) fn stored(&self, address: &str) -> Vec<String> {
        let mut stored = vec![address.to_owned()];
        for prefix in PREFIXED.iter().flat_map(|scope| self.of(scope)) {
            if address == prefix {
                stored.push("/".to_owned());
            }
            stored.extend(part(prefix, address));
        }
        stored
    }

    /// Mọi tiền tố khác rỗng, mỗi cái một lần.
    pub(crate) fn prefixes(&self) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for prefix in PREFIXED.iter().flat_map(|scope| self.of(scope)) {
            if !prefix.is_empty() && !found.iter().any(|known| known == prefix) {
                found.push(prefix.to_owned());
            }
        }
        found
    }

    /// Các đường dẫn (như ghi trong bảng) của bài viết mà website nào đó đọc ở địa chỉ đầy đủ `address`.
    pub(crate) fn posts_at(&self, address: &str) -> Vec<String> {
        self.of(POSTS).into_iter().filter_map(|prefix| part(prefix, address)).collect()
    }

    /// Có website nào đặt bài viết ngay ở gốc không.
    pub(crate) fn posts_at_root(&self) -> bool {
        self.all.iter().any(|prefixes| prefixes.post.is_empty())
    }
}

// ---- địa chỉ của một website ----------------------------------------------------------------------------------------

/// Quy ước địa chỉ đang hiệu lực của một website (hay của cả khách).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Address {
    pub prefixes: Prefixes,
    pub locales: Locales,
}

/// Quy ước đưa cho module khác (`content::api` tự đứng riêng, không dùng kiểu nội bộ).
impl From<Address> for SiteAddresses {
    fn from(Address { prefixes, locales }: Address) -> Self {
        SiteAddresses {
            post_prefix: prefixes.post,
            category_prefix: prefixes.category,
            tag_prefix: prefixes.tag,
            default_locale: locales.default_locale().to_owned(),
            hidden_locales: locales.elsewhere().to_vec(),
            enabled_locales: locales.list().iter().chain(locales.elsewhere()).cloned().collect(),
            own_locales: locales.is_own(),
        }
    }
}

/// Địa chỉ của một thứ trên website: `path` như `resolve` nhận (không tiền tố ngôn ngữ), `href` để đặt vào link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub path: String,
    pub href: String,
}

impl Address {
    /// Địa chỉ của `path` (của phạm vi `scope`) ở ngôn ngữ `locale`.
    pub(crate) fn place(&self, locale: &str, scope: &str, path: &str) -> Place {
        let path = self.prefixes.full(scope, path);
        Place { href: self.href(locale, &path), path }
    }

    /// Địa chỉ người đọc gõ, tách thành (ngôn ngữ, phần sau tiền tố ngôn ngữ); không có tiền tố thì là ngôn ngữ mặc định.
    pub(crate) fn split<'a>(&'a self, path: &'a str) -> (&'a str, &'a str) {
        let head = path.split('/').nth(1).unwrap_or_default();
        let default = self.locales.default_locale();
        match self.locales.list().iter().find(|known| *known == head && *known != default) {
            Some(locale) => match &path[head.len() + 1..] {
                "" => (locale, "/"),
                rest => (locale, rest),
            },
            None => (default, path),
        }
    }

    /// `path` (địa chỉ đầy đủ trong site) kèm tiền tố của ngôn ngữ `locale`: đúng địa chỉ để đặt vào `href`.
    pub(crate) fn href(&self, locale: &str, path: &str) -> String {
        format!("{}{path}", self.locales.prefix(locale))
    }

    /// Địa chỉ của đích `target` (đầy đủ trong site) của một chuyển hướng ở ngôn ngữ `locale`: URL `http(s)` giữ nguyên, và tiền tố
    /// ngôn ngữ người quản trị đã gõ sẵn thì không thêm lần nữa.
    pub(crate) fn target(&self, locale: &str, target: &str) -> Place {
        if !target.starts_with('/') {
            return Place { path: target.to_owned(), href: target.to_owned() };
        }
        let path = without_language(locale, target);
        Place { href: self.href(locale, &path), path }
    }
}

/// `target` (địa chỉ đầy đủ trong site, có thể kèm `?…`, `#…`) bỏ tiền tố của chính ngôn ngữ `locale`: `/en/a` ở bản tiếng Anh là
/// `/a`. Đúng ở mọi website của khách, dù ngôn ngữ nào là mặc định: slug ở cấp đầu không bao giờ là mã ngôn ngữ. Tiền tố của ngôn
/// ngữ KHÁC giữ nguyên.
pub(crate) fn without_language(locale: &str, target: &str) -> String {
    let rest = target.strip_prefix('/').and_then(|rest| rest.strip_prefix(locale));
    match rest.filter(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#'])) {
        // Một `/` thôi: `/en//a` mà cắt thành `//a` thì trình duyệt đi sang site `a`.
        Some(rest) => format!("/{}", rest.trim_start_matches('/')),
        None => target.to_owned(),
    }
}

/// Tra quy ước địa chỉ: cài đặt website → cài đặt khách → cấu hình chung. Core giữ cache cài đặt theo khách nên không thêm truy
/// vấn mỗi request.
#[derive(Clone)]
pub(crate) struct AddressBook {
    locales: LocaleResolver,
    server: Prefixes,
    settings: Option<Arc<dyn TenantSettings>>,
}

/// Bộ tiền tố của một tầng: đang hiệu lực, và vì sao phần tự đặt bị bỏ (nếu bị).
pub(crate) struct Settled {
    pub prefixes: Prefixes,
    pub problem: Option<PrefixProblem>,
}

impl AddressBook {
    pub(crate) fn new(
        locales: LocaleResolver,
        server: Prefixes,
        settings: Option<Arc<dyn TenantSettings>>,
    ) -> Self {
        AddressBook { locales, server, settings }
    }

    /// Với cấu hình mặc định của module, cho test dựng service thẳng.
    #[cfg(test)]
    pub(crate) fn plain(settings: Option<Arc<dyn TenantSettings>>) -> Self {
        let locales = LocaleResolver::new(crate::config::Config::default(), settings.clone());
        AddressBook::new(locales, Prefixes::default(), settings)
    }

    pub(crate) fn locales(&self) -> &LocaleResolver {
        &self.locales
    }

    /// Ba tiền tố của khách; bộ khách đặt mà sai luật thì dùng của chương trình.
    pub(crate) async fn tenant_prefixes(
        &self,
        tenant: &TenantContext,
        locales: &Locales,
    ) -> Result<Settled, Error> {
        let Some(settings) = self.settings.as_deref() else {
            return Ok(Settled { prefixes: self.server.clone(), problem: None });
        };
        let own = OwnPrefixes {
            post: parsed_setting(settings, tenant, &TENANT_POST_PREFIX, post_prefix_value).await?,
            category: parsed_setting(settings, tenant, &TENANT_CATEGORY_PREFIX, term_prefix_value)
                .await?,
            tag: parsed_setting(settings, tenant, &TENANT_TAG_PREFIX, term_prefix_value).await?,
        };
        Ok(settle(&self.server, &own, locales))
    }

    /// Quy ước của cả khách (request không nêu website nào).
    pub(crate) async fn tenant(&self, tenant: &TenantContext) -> Result<Address, Error> {
        let locales = self.locales.for_tenant(tenant).await?;
        let prefixes = self.tenant_prefixes(tenant, &locales).await?.prefixes;
        Ok(Address { prefixes, locales })
    }

    /// Quy ước của website `site`; `None`: của cả khách.
    pub(crate) async fn site(
        &self,
        tenant: &TenantContext,
        site: Option<&Site>,
    ) -> Result<Address, Error> {
        let base = self.tenant(tenant).await?;
        Ok(match site {
            Some(site) => of_site(&base, &site.prefixes, &site.locales).0,
            None => base,
        })
    }

    /// Các website khai trong `content.sites` với quy ước của từng cái.
    pub(crate) async fn declared(
        &self,
        tenant: &TenantContext,
        base: &Address,
    ) -> Result<Vec<Declared>, Error> {
        let sites = sites::declared(self.settings.as_deref(), tenant).await?;
        Ok(sites
            .into_iter()
            .map(|(key, entry)| {
                let (address, problem) = of_site(base, &entry.prefixes(), &entry.locales());
                Declared { key, entry, address, problem }
            })
            .collect())
    }

    /// Mọi tiền tố đang dùng ở các website của khách. Đọc cài đặt: gọi ngoài transaction.
    pub(crate) async fn mounts(&self, tenant: &TenantContext) -> Result<Mounts, Error> {
        let base = self.tenant(tenant).await?;
        let declared = self.declared(tenant, &base).await?;
        Ok(mounts_of(&base, &declared))
    }
}

/// Một website khai trong `content.sites`.
pub(crate) struct Declared {
    pub key: String,
    pub entry: SiteEntry,
    pub address: Address,
    pub problem: Option<PrefixProblem>,
}

pub(crate) fn mounts_of(base: &Address, declared: &[Declared]) -> Mounts {
    let mut all = vec![base.prefixes.clone()];
    for site in declared {
        if !all.contains(&site.address.prefixes) {
            all.push(site.address.prefixes.clone());
        }
    }
    let whole = Mounted { key: None, org: None, address: base.clone() };
    let declared = declared.iter().map(|site| Mounted {
        key: Some(site.key.clone()),
        org: Some(site.entry.org_id),
        address: site.address.clone(),
    });
    Mounts { all, websites: std::iter::once(whole).chain(declared).collect() }
}

/// Quy ước của một website đặt riêng `own` và `languages`, trên quy ước `base` của khách. Tiền tố xét với mọi ngôn ngữ của
/// khách: website bật thêm ngôn ngữ sau này thì tiền tố vẫn dùng được.
fn of_site(
    base: &Address,
    own: &OwnPrefixes,
    languages: &OwnLocales,
) -> (Address, Option<PrefixProblem>) {
    let Settled { prefixes, problem } = settle(&base.prefixes, own, &base.locales);
    (Address { prefixes, locales: base.locales.narrowed(languages) }, problem)
}

/// `own` đè lên `base`; bộ ba ghép ra sai luật thì giữ `base`.
pub(crate) fn settle(base: &Prefixes, own: &OwnPrefixes, locales: &Locales) -> Settled {
    if *own == OwnPrefixes::default() {
        return Settled { prefixes: base.clone(), problem: None };
    }
    let wanted = base.with(own);
    match wanted.problem(locales) {
        None => Settled { prefixes: wanted, problem: None },
        Some(problem) => {
            tracing::warn!(?problem, "the address prefixes of a website clash; they are not used");
            Settled { prefixes: base.clone(), problem: Some(problem) }
        }
    }
}

/// Nút mang cài đặt chung của khách trong sổ tiền tố đã dùng.
pub(crate) fn tenant_unit(tenant: &TenantContext) -> Uuid {
    scope::root(tenant)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locales() -> Locales {
        Locales::default()
    }

    #[test]
    fn tien_to_dung_dang() {
        assert_eq!(parse_prefix("/blog").as_deref(), Some("/blog"));
        assert_eq!(parse_prefix(" /tin-tuc/bai-2 ").as_deref(), Some("/tin-tuc/bai-2"));
        assert_eq!(parse_prefix("/").as_deref(), Some(""));
        assert_eq!(parse_term_prefix("/"), None, "chuyên mục / thẻ phải có tiền tố");
        for wrong in [
            "",
            "blog",
            "/blog/",
            "/Blog",
            "//blog",
            "/tin tức",
            "/a?b",
            &format!("/{}", "a".repeat(100)),
        ] {
            assert_eq!(parse_prefix(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn ghep_va_tach_dia_chi() {
        assert_eq!(part("/blog", "/blog/a").as_deref(), Some("/a"));
        assert_eq!(part("/blog", "/blog/a/b").as_deref(), Some("/a/b"));
        for outside in ["/blog", "/blogger/a", "/a"] {
            assert_eq!(part("/blog", outside), None, "{outside}");
        }
        assert_eq!(part("", "/a").as_deref(), Some("/a"));
        let prefixes = Prefixes::default();
        assert_eq!(prefixes.entry("post", "/a"), "/bai-viet/a");
        assert_eq!(prefixes.entry("page", "/a/b"), "/a/b");
        assert_eq!(prefixes.entry("category", "/a"), "/chuyen-muc/a");
        assert_eq!(prefixes.entry("tag", "/a"), "/the/a");
        assert_eq!(prefixes.full(POSTS, "/"), "/bai-viet");
    }

    #[test]
    fn bo_ba_tien_to_phai_khac_nhau_va_khac_ngon_ngu() {
        let with = |post: &str, category: &str, tag: &str| {
            Prefixes { post: post.to_owned(), category: category.to_owned(), tag: tag.to_owned() }
                .problem(&locales())
        };
        assert_eq!(with("", "/c", "/t"), None);
        assert_eq!(with("/tin", "/tin/muc", "/tin/the"), None, "lồng nhau không trùng");
        assert_eq!(
            with("/a", "/b", "/a"),
            Some(PrefixProblem::Duplicate { prefix: "/a".to_owned() })
        );
        assert_eq!(
            with("/en/blog", "/b", "/c"),
            Some(PrefixProblem::Locale { prefix: "/en/blog".to_owned(), locale: "en".to_owned() })
        );
        // Bộ ghép ra sai luật: bỏ cả phần tự đặt, không dùng nửa vời.
        let own = OwnPrefixes {
            post: Some("/tin".to_owned()),
            tag: Some("/chuyen-muc".to_owned()),
            category: None,
        };
        let settled = settle(&Prefixes::default(), &own, &locales());
        assert_eq!(settled.prefixes, Prefixes::default());
        assert!(settled.problem.is_some());
    }

    #[test]
    fn nhieu_website_nhieu_tien_to() {
        let other = Prefixes { post: String::new(), ..Prefixes::default() };
        let mounts = Mounts { all: vec![Prefixes::default(), other], websites: Vec::new() };
        assert_eq!(mounts.full(POSTS, "/a"), ["/bai-viet/a", "/a"]);
        assert_eq!(mounts.full(TAGS, "/a"), ["/the/a"]);
        assert_eq!(mounts.full(SITE, "/a"), ["/a"]);
        assert!(mounts.posts_at_root());
        assert_eq!(mounts.prefixes(), ["/bai-viet", "/chuyen-muc", "/the"]);
        let stored = mounts.stored("/bai-viet/a");
        assert!(stored.contains(&"/a".to_owned()) && stored.contains(&"/bai-viet/a".to_owned()));
        assert!(Mounts::default().full(POSTS, "/a").is_empty());
    }

    /// Giá trị mặc định của kiểu công khai đi cùng giá trị mặc định của chương trình.
    #[test]
    fn mac_dinh_cua_api_khop() {
        assert_eq!(SiteAddresses::from(Address::default()), SiteAddresses::default());
    }

    #[test]
    fn tach_ngon_ngu_khoi_dia_chi() {
        let address = Address::default();
        assert_eq!(address.split("/en/bai-viet/a"), ("en", "/bai-viet/a"));
        assert_eq!(address.split("/en"), ("en", "/"));
        for plain in ["/", "/a", "/end/a", "/vi/a", "/EN/a", "/fr/a"] {
            assert_eq!(address.split(plain), ("vi", plain), "{plain}");
        }
    }

    #[test]
    fn dich_chuyen_huong_them_tien_to_ngon_ngu_mot_lan() {
        let address = Address::default();
        assert_eq!(address.href("vi", "/a"), "/a");
        assert_eq!(address.href("en", "/a"), "/en/a");
        let href = |locale: &str, target: &str| address.target(locale, target).href;
        assert_eq!(href("en", "/a"), "/en/a");
        assert_eq!(href("en", "/en/a"), "/en/a");
        assert_eq!(href("en", "/end"), "/en/end");
        assert_eq!(href("vi", "/en/a"), "/en/a");
        assert_eq!(href("vi", "/vi/a"), "/a");
        assert_eq!(address.target("en", "/en/a?x=1").path, "/a?x=1");
        assert_eq!(href("en", "https://example.com/en/a"), "https://example.com/en/a");
    }

    #[test]
    fn bo_tien_to_ngon_ngu_cua_dich() {
        for (target, bare) in [
            ("/en", "/"),
            ("/en/", "/"),
            ("/en?x=1", "/?x=1"),
            ("/en#dau", "/#dau"),
            ("/en/a/b", "/a/b"),
            // Không thành `//evil.example`: trình duyệt hiểu đó là site khác.
            ("/en//evil.example", "/evil.example"),
            ("/a", "/a"),
            ("/end/a", "/end/a"),
            ("/a/en", "/a/en"),
        ] {
            assert_eq!(without_language("en", target), bare, "{target}");
        }
    }
}
