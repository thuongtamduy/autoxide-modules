//! The contract of `content` for other modules: only what is here may be used from outside (`content::api::…`).
//! Another module takes the trait when it starts — `context.require::<dyn content::api::Content>()?` — and is
//! registered after this one.

use std::sync::Arc;

use autoxide_files::api::{PublicFile, PublicThumbnail};
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::{OrgId, RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// Luật chung của việc ẩn trang công khai vì lý do pháp lý, cho mọi module có trang công khai (`catalog`): một luật, một chỗ.
mod takedown;
mod takedown_law;
pub use takedown::{
    Takedown, TakedownRequest, check_erase_reason, check_lift, ensure_lift_basis, is_invisible,
    restriction_text_kept_since, restrictions_kept_since,
};
pub use takedown_law::{RESTRICTION_MONTHS, RESTRICTION_TEXT_MONTHS, Source as TakedownSource};

/// A public picture and the smaller versions of it, enough to write a `srcset`: each of `sizes` as `<url> <width>w`, then the
/// picture itself the same way when its `width` is known. Ask again for each page instead of storing it: smaller versions are
/// made in the background, moments after the upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
pub struct PublicImage {
    /// Address of the picture itself, open to everyone; relative to this API when the server has no public address
    /// configured.
    pub url: String,
    /// Width in pixels, as shown; `null` (always with `height`) when it is not known: a picture not processed yet, uploaded
    /// before the server kept sizes, or of a type that has none.
    #[schema(example = 2400)]
    pub width: Option<u32>,
    /// Height in pixels, as shown; `null` together with `width`.
    #[schema(example = 1600)]
    pub height: Option<u32>,
    /// The smaller versions that exist now, narrowest first; empty for a small or animated picture. Do not guess other
    /// addresses.
    pub sizes: Vec<PublicImageSize>,
}

/// A smaller version of a public picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
pub struct PublicImageSize {
    /// Its address: opens and closes together with the picture's own.
    pub url: String,
    /// Width in pixels.
    #[schema(example = 640)]
    pub width: u32,
    /// Height in pixels.
    #[schema(example = 427)]
    pub height: u32,
}

impl From<PublicFile> for PublicImage {
    fn from(file: PublicFile) -> Self {
        PublicImage {
            url: file.url,
            width: file.width,
            height: file.height,
            sizes: file.thumbnails.into_iter().map(PublicImageSize::from).collect(),
        }
    }
}

impl From<PublicThumbnail> for PublicImageSize {
    fn from(thumbnail: PublicThumbnail) -> Self {
        PublicImageSize { url: thumbnail.url, width: thumbnail.width, height: thumbnail.height }
    }
}

/// What other modules may ask of `content` (for example a menu item that points to an entry).
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Content: Send + Sync {
    /// Whether entry `id` exists in `tenant`, in any status.
    async fn entry_exists(&self, tenant: &TenantContext, id: Uuid) -> Result<bool, Error>;

    /// The unit of the organization tree (website) of entry `id`, in any status; `None` when it does not exist. Read
    /// from the primary database: fine to check before a write.
    async fn entry_unit(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<Uuid>, Error>;

    /// The website a public request asks for (`site`). [`SiteScope::Unknown`] when the tenant setting `content.sites` does
    /// not name its key, its unit no longer exists, or the key is not a website key. At most one indexed query on the
    /// organization tree.
    async fn site(&self, tenant: &TenantContext, site: SiteChoice<'_>) -> Result<SiteScope, Error>;

    /// The websites of the tenant: first what applies to the whole tenant (no key), then each one of the tenant setting
    /// `content.sites`, by key. Read from the settings: call it outside a transaction. A unit named there may no longer
    /// exist.
    // Có thân mặc định: bản giả của module khác trong test không phải viết thêm.
    async fn websites(&self, _tenant: &TenantContext) -> Result<Vec<Website>, Error> {
        Ok(Vec::new())
    }

    /// The published version of each entry of `ids` that readers can see now, ordered by id. Entries that are drafts,
    /// archived, deleted, hidden for legal reasons, of another tenant or in a language the tenant has turned off
    /// (`content.locales`) are left out, so what comes back is safe to show on the website. Repeated ids count once. Two
    /// database queries for up to 500 ids. Reads may come from a replica a moment behind: fine for showing; do not use it
    /// to check something before a write.
    async fn published_entries(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<PublishedEntry>, Error>;

    /// The categories and tags of `ids` that have a name in `locale` (compared without regard to case), ordered by
    /// id. Ids that do not exist, belong to another tenant, or have no text in `locale` are left out; in a language the
    /// tenant has not enabled (`content.locales`), nothing is found. Repeated ids count once. Terms have no draft state: a term made ahead for a draft
    /// is returned too, though its own public page answers 404 until a published post carries it. One query for the terms and one for
    /// their texts, per 500 ids. Reads may come from a replica a moment behind: fine for showing; do not use it to
    /// check something before a write (use [`Content::terms`] only for display, and fail closed on a miss).
    async fn terms(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        locale: &str,
    ) -> Result<Vec<TermInfo>, Error>;

    /// The direct sub-categories of the categories in `parent_ids` that a website can show in `locale`: those with a
    /// name in it and at least one post published in it, in the sub-category itself or anywhere below it. A category
    /// made ahead for a draft is left out, so its name does not leak. Oldest first, at most `limit_per_parent` for each
    /// parent (clamped to 1–50), counted after that selection: an empty category never takes the place of one with
    /// posts. Parents that are not categories or have nothing to show simply return nothing, and so does a language the
    /// tenant has not enabled. The number of database queries depends only on the depth of the tree (at most six), not on
    /// the number of parents or categories. At most 10,000 categories with posts of their own are considered, oldest
    /// first. Reads may come from a replica a moment behind: fine for showing.
    async fn children_of_categories(
        &self,
        tenant: &TenantContext,
        parent_ids: &[Uuid],
        locale: &str,
        limit_per_parent: u32,
    ) -> Result<Vec<TermInfo>, Error> {
        self.children_of_categories_in(tenant, parent_ids, locale, limit_per_parent, None).await
    }

    /// Like [`Content::children_of_categories`], for one website: only the sub-categories and the posts of the
    /// organization units in `units` (the units a website shows, [`SiteUnits::units`]) count, so a category whose posts
    /// are all on other websites is left out and takes no place in `limit_per_parent`. `None`: every unit; an empty
    /// list: nothing. The parents themselves are not filtered.
    async fn children_of_categories_in(
        &self,
        tenant: &TenantContext,
        parent_ids: &[Uuid],
        locale: &str,
        limit_per_parent: u32,
        units: Option<&[Uuid]>,
    ) -> Result<Vec<TermInfo>, Error>;

    /// Keeps pages and posts off the addresses of another module: from now on the addresses `owner` names are refused where
    /// `content` chooses one (slug of a page, its move, its publication, its own prefixes). Call it once, when the module starts.
    // `content` không biết module nào đứng sau: bên giữ địa chỉ tự đăng ký, nên hai module không phụ thuộc vòng.
    fn keep_addresses(&self, _owner: Arc<dyn AddressOwner>) {}

    /// The pages of the tenant exactly at one of `paths` (full paths without language, such as `/shop`), in any language: a page
    /// there, with the pages under it, hides what another module puts under the same prefix. Only what readers can see, perhaps a
    /// moment behind; with `drafts_of`, also the pages not published that this caller may read (`content.read`), all of it read from the
    /// primary database. Never tell the caller about a draft in another way.
    async fn pages_at(
        &self,
        _tenant: &TenantContext,
        _paths: &[String],
        _drafts_of: Option<&Principal>,
    ) -> Result<Vec<PageAt>, Error> {
        Ok(Vec::new())
    }
}

/// Another module that puts public pages of its own on the websites, under prefixes ([`Content::keep_addresses`]).
#[autoxide_kernel::async_trait]
pub trait AddressOwner: Send + Sync {
    /// Name of the module, for the messages.
    fn module(&self) -> &'static str;

    /// The prefixes in use now at each website of [`Content::websites`]. Read from the settings: never called in a transaction.
    async fn prefixes(&self, tenant: &TenantContext) -> Result<Vec<OwnedPrefix>, Error>;

    /// The languages its pages are written in: like those of `content`, no page may be at the address of one (`/en`).
    async fn locales(&self, tenant: &TenantContext) -> Result<Vec<String>, Error>;
}

/// A prefix another module uses at a website.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedPrefix {
    /// Key of the website; `None`: the whole tenant.
    pub site: Option<String>,
    /// Such as `/shop`.
    pub prefix: String,
}

/// A page that is exactly at an address asked for ([`Content::pages_at`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PageAt {
    pub path: String,
    /// The unit of the organization tree (website) of the page.
    pub org_id: Uuid,
}

/// Whether two prefixes of different modules cannot stand on one website: the same, or one under the other (a category
/// `/a/<slug>` could then be exactly where the other starts). An empty prefix is not compared: slugs at the root of a website are
/// checked one by one.
pub fn prefixes_clash(one: &str, other: &str) -> bool {
    let under = |inner: &str, outer: &str| {
        inner.strip_prefix(outer).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    !one.is_empty() && !other.is_empty() && (under(one, other) || under(other, one))
}

/// A website of a tenant (tenant setting `content.sites`) and the units whose content it shows.
// `#[non_exhaustive]`: như `PublishedEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SiteUnits {
    /// Its key in `content.sites`; `None` for a website known only by a domain attached to its unit.
    pub key: Option<String>,
    /// Its address, without a `/` at the end, such as `https://example.com`: its own, else the one of the domain asked for,
    /// else the one of the tenant (`content.site_url`). `None`: not set.
    pub url: Option<String>,
    /// The unit of the website.
    pub org_id: Uuid,
    /// The units whose content the website shows: its own, then the units above it, the tenant's root last.
    pub units: Vec<Uuid>,
    /// How this website builds its addresses.
    pub addresses: SiteAddresses,
}

/// A website of the tenant as its settings name it ([`Content::websites`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Website {
    /// Its key in the tenant setting `content.sites`; `None`: what applies to the whole tenant.
    pub key: Option<String>,
    /// Its unit of the organization tree; the tenant's root for the whole tenant.
    pub org_id: Uuid,
    /// Its address, without a `/` at the end; a website without its own has the one of the tenant. `None`: not set.
    pub url: Option<String>,
    /// How it builds its addresses.
    pub addresses: SiteAddresses,
}

/// How a website builds the addresses of its content: a post at `/bai-viet/<slug>`, a category at `/chuyen-muc/<slug>`, a
/// tag at `/the/<slug>` (each prefix as set for the website, or else for the tenant), a page at its own path; the default
/// language without a prefix, every other one under `/<language>`. Two values are equal when they build the same
/// addresses. The default value is the one of a server without settings.
// `#[non_exhaustive]`: như `PublishedEntry`. `content` điền từ quy ước của website (`addresses.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SiteAddresses {
    /// What stands before the slug of a post, such as `/bai-viet`; empty: nothing.
    pub post_prefix: String,
    /// What stands before the slug of a category, such as `/chuyen-muc`.
    pub category_prefix: String,
    /// What stands before the slug of a tag, such as `/the`.
    pub tag_prefix: String,
    /// The language without a prefix, the default one of the website.
    pub default_locale: String,
    /// The languages the tenant has enabled that this website does not have (`locales` in `content.sites`): it shows
    /// nothing in them. Empty for a website that has them all.
    pub hidden_locales: Vec<String>,
    /// Every language the tenant has enabled for `content`, those of `hidden_locales` included: none may start a prefix.
    pub enabled_locales: Vec<String>,
    /// Whether the website says its own languages in `content.sites`, instead of having those of the tenant.
    pub own_locales: bool,
}

impl Default for SiteAddresses {
    fn default() -> Self {
        SiteAddresses {
            post_prefix: "/bai-viet".to_owned(),
            category_prefix: "/chuyen-muc".to_owned(),
            tag_prefix: "/the".to_owned(),
            default_locale: "vi".to_owned(),
            hidden_locales: Vec::new(),
            enabled_locales: vec!["vi".to_owned(), "en".to_owned()],
            own_locales: false,
        }
    }
}

impl SiteAddresses {
    /// The address of `entry` on the website, for an `href`: from the root of the site, language prefix included.
    pub fn entry(&self, entry: &PublishedEntry) -> String {
        let prefix = if entry.kind == "post" { self.post_prefix.as_str() } else { "" };
        format!("{}{prefix}{}", self.language_prefix(&entry.locale), entry.path)
    }

    /// The address of the page of the category or tag `term` in the language of `term`, like [`SiteAddresses::entry`].
    pub fn term(&self, term: &TermInfo) -> String {
        let prefix = if term.kind == "tag" { &self.tag_prefix } else { &self.category_prefix };
        format!("{}{prefix}/{}", self.language_prefix(&term.locale), term.slug)
    }

    /// Whether the website has the language `locale` (compared without regard to case), as far as `content` knows: `false`
    /// only for one that the tenant has enabled and this website leaves out.
    pub fn serves(&self, locale: &str) -> bool {
        !self.hidden_locales.iter().any(|hidden| hidden.eq_ignore_ascii_case(locale))
    }

    fn language_prefix(&self, locale: &str) -> String {
        if locale == self.default_locale { String::new() } else { format!("/{locale}") }
    }

    /// A short text that differs between two different values, for a cache key.
    pub fn cache_key(&self) -> String {
        let own =
            [&self.post_prefix, &self.category_prefix, &self.tag_prefix, &self.default_locale];
        format!("{}|{}", own.map(String::as_str).join("|"), self.hidden_locales.join(","))
    }
}

/// A category or tag in one language.
// `#[non_exhaustive]`: như `PublishedEntry`, để `content` thêm trường sau không làm hỏng module khác.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TermInfo {
    /// Id of the term.
    pub id: Uuid,
    /// `category` or `tag`.
    pub kind: String,
    /// The language of `name` and `slug`, as stored.
    pub locale: String,
    /// Name in that language.
    pub name: String,
    /// Slug in that language.
    pub slug: String,
    /// The parent category; only categories have one.
    pub parent_id: Option<Uuid>,
    /// The unit of the organization tree (website) of the term; the tenant's root for one shared by every website.
    pub org_id: Uuid,
}

/// An entry as readers see it: its published version (not the draft).
// `#[non_exhaustive]`: module khác không tự dựng được kiểu này, nên `content` thêm trường sau không làm hỏng họ.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishedEntry {
    /// Id of the entry.
    pub id: Uuid,
    /// `post` or `page`.
    pub kind: String,
    /// Language of the entry (BCP 47), as stored (lower-case language, e.g. `vi`, `en-US`).
    pub locale: String,
    /// Published title.
    pub title: String,
    /// Published slug: the last part of the entry's address.
    pub slug: String,
    /// Published address: the published slugs of the parent pages, then its own (`/about/team`). A post's is
    /// `/<slug>`, under the website's own prefix for posts: [`SiteAddresses::entry`] builds the full address.
    pub path: String,
    /// Translation group: the entries with the same content in other languages share it (one per language). To offer
    /// a language switch, show only the members published in the wanted language: there is no fallback to another one.
    pub translation_group_id: Uuid,
    /// The unit of the organization tree (website) of the entry; the tenant's root for content shared by every website.
    /// A website shows only the content of its unit and of the units above it.
    pub org_id: Uuid,
}

/// Một luật hiển thị nhãn, có ngày hiệu lực: luật đổi thì thêm dòng mới vào `NOTICE_RULES`, không sửa dòng cũ.
struct NoticeRule {
    /// Ngày hiệu lực (RFC 3339, giờ Việt Nam).
    from: &'static str,
    /// Nhãn mà website phải thông báo rõ cho người đọc, trước hoặc cùng lúc họ xem nội dung.
    labels: &'static [&'static str],
}

/// Luật Trí tuệ nhân tạo 134/2025/QH15 (hiệu lực 01/3/2026) Điều 11 khoản 3; Nghị định 142/2026/NĐ-CP Điều 18. Luật chỉ
/// bắt thông báo khi nội dung "có khả năng gây nhầm lẫn" — module không tự đánh giá được, nên mọi mục `ai_generated`
/// đều phải thông báo (cách an toàn hơn; lý do ở `docs/DECISIONS.md`). `ai_assisted` (sửa chính tả, tóm tắt, dịch…)
/// thuộc trường hợp miễn của Điều 18 khoản 4 điểm b: website tự chọn có hiện hay không.
const NOTICE_RULES: &[NoticeRule] =
    &[NoticeRule { from: "2026-03-01T00:00:00+07:00", labels: &["ai_generated"] }];

/// Whether a website must tell readers that an AI made a text with the label `label` (`none`, `ai_assisted`, `ai_generated`; any
/// other value counts as `ai_generated`), under the rules in force at `at`. One table of rules for every module.
pub fn ai_notice_required(label: &str, at: Timestamp) -> bool {
    let label = if matches!(label, "none" | "ai_assisted") { label } else { "ai_generated" };
    NOTICE_RULES
        .iter()
        // Ngày hỏng (lỗi khi sửa bảng) coi như đã hiệu lực: thà thông báo thừa.
        .rfind(|rule| Timestamp::parse_rfc3339(rule.from).map_or(true, |from| from <= at))
        .is_some_and(|rule| rule.labels.contains(&label))
}

/// Which website of the tenant a public request asks for. A handler builds it from the `site` parameter and the
/// kernel's `RequestDomain` with [`SiteChoice::of`]. It only chooses which public content to show, never what the caller
/// may do: anyone can name any website.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteChoice<'a> {
    /// No website: the whole tenant.
    Tenant,
    /// The website with this key of the tenant setting `content.sites`.
    Key(&'a str),
    /// The website served on `domain`, a domain of the tenant attached to the unit `org`.
    Domain { org: OrgId, domain: &'a str },
}

impl<'a> SiteChoice<'a> {
    /// The website `key` when the request names one, else the one of the domain the request came through.
    pub fn of(key: Option<&'a str>, domain: &'a RequestDomain) -> Self {
        match (key, domain.org(), domain.name()) {
            (Some(key), ..) => SiteChoice::Key(key),
            (None, Some(org), Some(domain)) => SiteChoice::Domain { org, domain },
            _ => SiteChoice::Tenant,
        }
    }
}

/// What a website shows ([`Content::site`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteScope {
    /// Everything of the tenant, at the addresses set for the whole tenant.
    Tenant(SiteAddresses),
    /// Only what belongs to these units.
    Units(SiteUnits),
    /// There is no such website.
    Unknown,
}
