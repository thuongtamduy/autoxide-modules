//! Quy ước địa chỉ công khai của sản phẩm, danh mục, thương hiệu, bộ sưu tập. MỘT chỗ dựng; cùng luật với `content` (`docs/DECISIONS.md`).
//!
//! `<tiền tố>/<slug>`; ngôn ngữ mặc định của website không có tiền tố ngôn ngữ, ngôn ngữ khác thêm `/<mã>` đứng trước. Ba tầng
//! cho mỗi tiền tố: website (`catalog.sites`, theo khoá của `content.sites`) → khách (`catalog.product_prefix`…) → chương trình
//! (`APP_CATALOG_PRODUCT_PREFIX`…). Bộ ghép ra sai luật ([`Prefixes::problem`]) thì bỏ cả tầng đó, dùng tầng trên: website
//! không hỏng vì cài đặt. Lúc lưu thì `seo/setting_guard.rs` từ chối bộ sai; bộ sai vì lý do khác được báo ở `GET /addresses`.
//!
//! Database không lưu tiền tố: đổi tiền tố không viết lại dòng nào, địa chỉ cũ chuyển hướng nhờ `seo/prefixes.rs`.

use std::collections::BTreeMap;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::error::FieldError;
use autoxide_kernel::tenancy::TenantSetting;
use content::api::{SiteAddresses, prefixes_clash};
use serde::{Deserialize, Serialize};

const PREFIX_MAX_BYTES: usize = 100;
const SITES_MAX: usize = 20;

pub(crate) const PRODUCT_PREFIX: Setting = Setting::new(
    "APP_CATALOG_PRODUCT_PREFIX",
    "Where the website puts its products: the path in front of a product's slug, e.g. `/san-pham`. Lowercase letters, \
     digits and `-`, segments separated by `/`, at most 100 characters. A tenant can set its own in the tenant setting \
     `catalog.product_prefix`, a website in `catalog.sites`.",
)
.with_default("/san-pham");

pub(crate) const CATEGORY_PREFIX: Setting = Setting::new(
    "APP_CATALOG_CATEGORY_PREFIX",
    "Where the website puts its product categories, e.g. `/danh-muc`. Same rules as `APP_CATALOG_PRODUCT_PREFIX`; a \
     tenant can set its own in `catalog.category_prefix`, a website in `catalog.sites`.",
)
.with_default("/danh-muc");

pub(crate) const BRAND_PREFIX: Setting = Setting::new(
    "APP_CATALOG_BRAND_PREFIX",
    "Where the website puts its brands, e.g. `/thuong-hieu`. Same rules as `APP_CATALOG_PRODUCT_PREFIX`; a tenant can \
     set its own in `catalog.brand_prefix`, a website in `catalog.sites`.",
)
.with_default("/thuong-hieu");

pub(crate) const COLLECTION_PREFIX: Setting = Setting::new(
    "APP_CATALOG_COLLECTION_PREFIX",
    "Where the website puts its collections of products, e.g. `/bo-suu-tap`. Same rules as `APP_CATALOG_PRODUCT_PREFIX`; a \
     tenant can set its own in `catalog.collection_prefix`, a website in `catalog.sites`.",
)
.with_default("/bo-suu-tap");

pub(crate) const TENANT_PRODUCT_PREFIX: TenantSetting = TenantSetting::new(
    "catalog.product_prefix",
    "Where this tenant's websites put their products: the path in front of a product's slug, e.g. `/san-pham`. \
     Lowercase letters, digits and `-`, segments separated by `/`, at most 100 characters. A website can have its own \
     in `catalog.sites`. When unset, the server's value is used. Must differ from the prefixes of categories, \
     brands and collections, from those of `content` and from the languages: try it first with `POST /api/v1/catalog/addresses/check`; \
     prefixes that clash are refused. After a change, the old addresses redirect to the new ones.",
)
.checked(|raw| prefix_value(raw).map(drop));

pub(crate) const TENANT_CATEGORY_PREFIX: TenantSetting = TenantSetting::new(
    "catalog.category_prefix",
    "Where this tenant's websites put their product categories, e.g. `/danh-muc`. Same rules as \
     `catalog.product_prefix`.",
)
.checked(|raw| prefix_value(raw).map(drop));

pub(crate) const TENANT_BRAND_PREFIX: TenantSetting = TenantSetting::new(
    "catalog.brand_prefix",
    "Where this tenant's websites put their brands, e.g. `/thuong-hieu`. Same rules as `catalog.product_prefix`.",
)
.checked(|raw| prefix_value(raw).map(drop));

pub(crate) const TENANT_COLLECTION_PREFIX: TenantSetting = TenantSetting::new(
    "catalog.collection_prefix",
    "Where this tenant's websites put their collections of products, e.g. `/bo-suu-tap`. Same rules as \
     `catalog.product_prefix`.",
)
.checked(|raw| prefix_value(raw).map(drop));

pub(crate) const TENANT_SITES: TenantSetting = TenantSetting::new(
    "catalog.sites",
    "Address prefixes of single websites: a JSON object whose keys are the website keys of the tenant setting \
     `content.sites` and whose values are `{\"product_prefix\": \"/p\", \"category_prefix\": \"/c\", \"brand_prefix\": \
     \"/b\", \"collection_prefix\": \"/k\"}` (each optional: left out, the one of the tenant applies). Same rules as `catalog.product_prefix`. At most \
     20 websites.",
)
.checked(|raw| sites_value(raw).map(drop));

pub(crate) fn tenant_settings() -> [TenantSetting; 5] {
    [
        TENANT_PRODUCT_PREFIX,
        TENANT_CATEGORY_PREFIX,
        TENANT_BRAND_PREFIX,
        TENANT_COLLECTION_PREFIX,
        TENANT_SITES,
    ]
}

/// Loại trang; chữ của nó cũng là loại ghi trong database và trả trong API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Page {
    Product,
    Category,
    Brand,
    Collection,
}

impl Page {
    /// Thứ tự `resolve` xét.
    pub(crate) const ALL: [Page; 4] =
        [Page::Product, Page::Category, Page::Brand, Page::Collection];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Page::Product => "product",
            Page::Category => "category",
            Page::Brand => "brand",
            Page::Collection => "collection",
        }
    }

    pub(crate) fn parse(kind: &str) -> Option<Page> {
        Page::ALL.into_iter().find(|page| page.as_str() == kind)
    }

    /// Tên trường tiền tố của loại này, như trong cài đặt và thân request.
    pub(crate) fn field(self) -> &'static str {
        match self {
            Page::Product => "product_prefix",
            Page::Category => "category_prefix",
            Page::Brand => "brand_prefix",
            Page::Collection => "collection_prefix",
        }
    }
}

/// `/san-pham`: các đoạn chữ thường ASCII, chữ số, `-`; không `/` cuối, không rỗng.
pub(crate) fn parse_prefix(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let known = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    let valid = raw.len() <= PREFIX_MAX_BYTES
        && raw
            .strip_prefix('/')?
            .split('/')
            .all(|segment| !segment.is_empty() && segment.bytes().all(known));
    valid.then(|| raw.to_owned())
}

pub(crate) fn prefix_value(raw: &str) -> Result<String, FieldError> {
    parse_prefix(raw).ok_or_else(|| {
        FieldError::new(
            "value",
            "invalid",
            "must be a path such as `/san-pham`: lowercase letters, digits and `-`, at most 100 characters",
        )
    })
}

/// Phần tự đặt của một tầng (khách hay website); trường `None`: theo tầng trên.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct OwnPrefixes {
    #[serde(rename = "product_prefix")]
    pub product: Option<String>,
    #[serde(rename = "category_prefix")]
    pub category: Option<String>,
    #[serde(rename = "brand_prefix")]
    pub brand: Option<String>,
    #[serde(rename = "collection_prefix")]
    pub collection: Option<String>,
}

impl OwnPrefixes {
    /// Phần này với những gì `newer` đặt đè lên.
    pub(crate) fn over(&self, newer: &OwnPrefixes) -> OwnPrefixes {
        let pick =
            |newer: &Option<String>, old: &Option<String>| newer.as_ref().or(old.as_ref()).cloned();
        OwnPrefixes {
            product: pick(&newer.product, &self.product),
            category: pick(&newer.category, &self.category),
            brand: pick(&newer.brand, &self.brand),
            collection: pick(&newer.collection, &self.collection),
        }
    }
}

/// Giá trị của `catalog.sites`: khoá website → tiền tố riêng.
pub(crate) fn sites_value(raw: &str) -> Result<BTreeMap<String, OwnPrefixes>, FieldError> {
    let malformed = || {
        FieldError::new(
            "value",
            "invalid",
            "must be a JSON object of at most 20 websites (keys of `content.sites`) whose values have `product_prefix`, \
             `category_prefix`, `brand_prefix` and `collection_prefix`, each optional: different paths such as `/san-pham` (lowercase \
             letters, digits and `-`, at most 100 characters)",
        )
    };
    let given: BTreeMap<String, OwnPrefixes> =
        serde_json::from_str(raw).map_err(|_| malformed())?;
    if given.len() > SITES_MAX {
        return Err(malformed());
    }
    let mut sites = BTreeMap::new();
    for (key, own) in given {
        let mut seen: Vec<String> = Vec::new();
        let mut checked = |raw: Option<String>| -> Result<Option<String>, FieldError> {
            let Some(raw) = raw else { return Ok(None) };
            let prefix = parse_prefix(&raw).ok_or_else(malformed)?;
            if seen.contains(&prefix) {
                return Err(malformed());
            }
            seen.push(prefix.clone());
            Ok(Some(prefix))
        };
        let own = OwnPrefixes {
            product: checked(own.product)?,
            category: checked(own.category)?,
            brand: checked(own.brand)?,
            collection: checked(own.collection)?,
        };
        sites.insert(key, own);
    }
    Ok(sites)
}

/// Các tiền tố đang hiệu lực ở một website.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prefixes {
    pub product: String,
    pub category: String,
    pub brand: String,
    pub collection: String,
}

impl Default for Prefixes {
    fn default() -> Self {
        Prefixes {
            product: "/san-pham".to_owned(),
            category: "/danh-muc".to_owned(),
            brand: "/thuong-hieu".to_owned(),
            collection: "/bo-suu-tap".to_owned(),
        }
    }
}

/// Vì sao một bộ tiền tố không dùng được.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrefixProblem {
    /// Hai loại cùng một tiền tố.
    Duplicate { prefix: String },
    /// Đoạn đầu là mã một ngôn ngữ của khách, chỗ của tiền tố ngôn ngữ.
    Locale { prefix: String, locale: String },
    /// `content` đã đặt bài viết, chuyên mục hay thẻ ở tiền tố này, trên hay dưới nó.
    Content { prefix: String },
    /// Một trang của `content` ở đúng địa chỉ này: nó và trang con sẽ che các trang ở đây.
    Page { prefix: String },
}

impl Prefixes {
    /// Đọc các biến của chương trình; bộ tiền tố sai luật thì khởi động báo.
    pub(crate) fn read(
        reader: &mut ConfigReader<'_>,
        locales: &[String],
    ) -> Result<Prefixes, Invalid> {
        let one = |raw: &str| {
            let prefix = parse_prefix(raw).ok_or_else(|| {
                "must be a path such as `/san-pham` (lowercase letters, digits and `-`, at most 100 characters)"
                    .to_owned()
            })?;
            match locale_at(&prefix, locales) {
                Some(locale) => {
                    Err(format!("starts with the language code {locale} of APP_CATALOG_LOCALES"))
                }
                None => Ok(prefix),
            }
        };
        let product = reader.get_with(&PRODUCT_PREFIX, one)?;
        let category = reader.get_with(&CATEGORY_PREFIX, |raw| {
            let category = one(raw)?;
            if category == product {
                return Err(format!("must differ from APP_CATALOG_PRODUCT_PREFIX ({product})"));
            }
            Ok(category)
        })?;
        let brand = reader.get_with(&BRAND_PREFIX, |raw| {
            let brand = one(raw)?;
            if brand == product || brand == category {
                return Err(format!(
                    "must differ from the prefixes of products and categories ({brand})"
                ));
            }
            Ok(brand)
        })?;
        let collection = reader.get_with(&COLLECTION_PREFIX, |raw| {
            let collection = one(raw)?;
            if [&product, &category, &brand].contains(&&collection) {
                return Err(format!(
                    "must differ from the prefixes of products, categories and brands ({collection})"
                ));
            }
            Ok(collection)
        })?;
        Ok(Prefixes { product, category, brand, collection })
    }

    pub(crate) fn of(&self, page: Page) -> &str {
        match page {
            Page::Product => &self.product,
            Page::Category => &self.category,
            Page::Brand => &self.brand,
            Page::Collection => &self.collection,
        }
    }

    pub(crate) fn with(&self, own: &OwnPrefixes) -> Prefixes {
        let pick = |own: &Option<String>, base: &String| own.as_ref().unwrap_or(base).clone();
        Prefixes {
            product: pick(&own.product, &self.product),
            category: pick(&own.category, &self.category),
            brand: pick(&own.brand, &self.brand),
            collection: pick(&own.collection, &self.collection),
        }
    }

    fn set(&mut self, page: Page, prefix: String) {
        match page {
            Page::Product => self.product = prefix,
            Page::Category => self.category = prefix,
            Page::Brand => self.brand = prefix,
            Page::Collection => self.collection = prefix,
        }
    }

    pub(crate) fn all(&self) -> [&str; 4] {
        Page::ALL.map(|page| self.of(page))
    }

    /// Các tiền tố phải khác nhau, đoạn đầu không là mã ngôn ngữ, và không đụng gì của `content` trên cùng website.
    pub(crate) fn problem(&self, around: &Around<'_>) -> Option<PrefixProblem> {
        Page::ALL.into_iter().find_map(|page| self.problem_at(page, around))
    }

    fn problem_at(&self, page: Page, around: &Around<'_>) -> Option<PrefixProblem> {
        let prefix = self.of(page);
        let own = || prefix.to_owned();
        if Page::ALL.iter().any(|other| *other != page && self.of(*other) == prefix) {
            return Some(PrefixProblem::Duplicate { prefix: own() });
        }
        let content = around.content;
        let locale = locale_at(prefix, around.locales);
        if let Some(locale) = locale.or_else(|| locale_at(prefix, &content.enabled_locales)) {
            return Some(PrefixProblem::Locale { prefix: own(), locale: locale.to_owned() });
        }
        let theirs = [&content.post_prefix, &content.category_prefix, &content.tag_prefix];
        if theirs.iter().any(|other| prefixes_clash(other, prefix)) {
            return Some(PrefixProblem::Content { prefix: own() });
        }
        around
            .pages
            .iter()
            .any(|path| path == prefix)
            .then(|| PrefixProblem::Page { prefix: own() })
    }

    /// Bộ của chương trình không có tầng nào ở trên để lùi về: tiền tố đụng `content` thì thêm `-2`, `-3`… Kèm các chỗ đã phải sửa.
    fn repaired(&self, around: &Around<'_>) -> (Prefixes, Vec<(Page, PrefixProblem)>) {
        let mut fixed = self.clone();
        let mut problems = Vec::new();
        for page in Page::ALL {
            let Some(problem) = fixed.problem_at(page, around) else { continue };
            problems.push((page, problem));
            let free = (2..=SUFFIX_MAX).find_map(|n| {
                let mut wanted = fixed.clone();
                wanted.set(page, suffixed(self.of(page), n));
                wanted.problem_at(page, around).is_none().then_some(wanted)
            });
            // Hết số: một địa chỉ mà `content` không bao giờ có được, vì slug và tiền tố của nó không nhận `_`.
            fixed = free.unwrap_or_else(|| {
                let mut last = fixed.clone();
                last.set(page, format!("/_{}", page.as_str()));
                last
            });
        }
        (fixed, problems)
    }
}

/// Số lớn nhất thêm vào một tiền tố của chương trình đang bị chiếm.
const SUFFIX_MAX: usize = 5;

/// `/san-pham` → `/san-pham-2`; `/tin/hang` → `/tin-hang-2`: một đoạn, để không còn nằm dưới tiền tố hay mã ngôn ngữ đang chiếm chỗ.
fn suffixed(prefix: &str, n: usize) -> String {
    format!("/{}-{n}", prefix.trim_start_matches('/').replace('/', "-"))
}

/// Những thứ khác đã có địa chỉ ở một website.
pub(crate) struct Around<'a> {
    pub locales: &'a [String],
    pub content: &'a SiteAddresses,
    /// Địa chỉ của các trang của `content` nằm đúng ở một tiền tố.
    pub pages: &'a [String],
}

fn locale_at<'a>(prefix: &str, locales: &'a [String]) -> Option<&'a String> {
    let head = prefix.split('/').nth(1).unwrap_or_default();
    locales.iter().find(|locale| locale.eq_ignore_ascii_case(head))
}

/// Bộ tiền tố của một tầng: đang hiệu lực, và vì sao phần tự đặt bị bỏ (nếu bị).
#[derive(Debug, Clone)]
pub(crate) struct Settled {
    pub prefixes: Prefixes,
    pub problem: Option<PrefixProblem>,
    /// Bộ đã đặt, chưa xét chỗ đụng.
    pub wanted: Prefixes,
}

/// Các tầng tiền tố đã đọc cho một website, chưa xét chỗ đụng.
#[derive(Debug, Clone)]
pub(crate) struct Layers {
    pub server: Prefixes,
    pub tenant: OwnPrefixes,
    /// `None`: website không đặt riêng gì, hay đang xét cả khách.
    pub site: Option<OwnPrefixes>,
    pub locales: Vec<String>,
}

impl Layers {
    /// Mọi tiền tố có thể được dùng, để hỏi `content` trang nào đang ở đó.
    pub(crate) fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = Vec::new();
        for prefix in self.server.all() {
            paths.push(prefix.to_owned());
            paths.extend((2..=SUFFIX_MAX).map(|n| suffixed(prefix, n)));
        }
        for own in [Some(&self.tenant), self.site.as_ref()].into_iter().flatten() {
            let own = [&own.product, &own.category, &own.brand, &own.collection];
            paths.extend(own.into_iter().flatten().cloned());
        }
        paths
    }

    /// Bộ đang hiệu lực: tầng nào ghép ra sai luật thì bỏ cả tầng đó, dùng tầng trên.
    ///
    /// Hàm thuần của cài đặt và các trang đang đăng, tính lại mỗi lần đọc: `content` thắng, nên cài đặt và trang ghi cùng lúc theo thứ tự
    /// nào thì cũng không hai thứ nào cùng hiện ở một địa chỉ (`docs/DECISIONS.md`).
    pub(crate) fn settle(&self, content: &SiteAddresses, pages: &[String]) -> Settled {
        let around = Around { locales: &self.locales, content, pages };
        let (server, broken) = self.server.repaired(&around);
        let asked = self.server.with(&self.tenant);
        let asked = self.site.as_ref().map_or(asked.clone(), |own| asked.with(own));
        let over = |base: &Prefixes, own: &OwnPrefixes| {
            let wanted = base.with(own);
            match wanted.problem(&around) {
                // Tầng này không đặt lại tiền tố đã phải thêm số: vẫn báo.
                None => {
                    let mut left = broken.iter();
                    let left = left.find(|(page, _)| wanted.of(*page) == server.of(*page));
                    let problem = left.map(|(_, problem)| problem.clone());
                    Settled { prefixes: wanted, problem, wanted: asked.clone() }
                }
                Some(problem) => Settled {
                    prefixes: base.clone(),
                    problem: Some(problem),
                    wanted: asked.clone(),
                },
            }
        };
        let tenant = over(&server, &self.tenant);
        match &self.site {
            Some(own) => over(&tenant.prefixes, own),
            None => tenant,
        }
    }
}

/// Địa chỉ trong website: `path` không có tiền tố ngôn ngữ, `href` có, đặt thẳng vào link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub path: String,
    pub href: String,
}

/// Quy ước địa chỉ đang hiệu lực ở một website.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Address {
    pub prefixes: Prefixes,
    /// Ngôn ngữ không có tiền tố.
    pub default_locale: String,
}

impl Address {
    pub(crate) fn place(&self, page: Page, slug: &str, locale: &str) -> Place {
        let path = format!("{}/{slug}", self.prefixes.of(page));
        let href =
            if locale == self.default_locale { path.clone() } else { format!("/{locale}{path}") };
        Place { path, href }
    }

    /// Địa chỉ người đọc gõ, tách thành (ngôn ngữ, phần sau tiền tố ngôn ngữ); không có tiền tố thì là ngôn ngữ mặc định.
    pub(crate) fn split<'a>(&'a self, path: &'a str, locales: &'a [String]) -> (&'a str, &'a str) {
        let head = path.split('/').nth(1).unwrap_or_default();
        match locales.iter().find(|known| *known == head && *known != &self.default_locale) {
            Some(locale) => match &path[head.len() + 1..] {
                "" => (locale, "/"),
                rest => (locale, rest),
            },
            None => (&self.default_locale, path),
        }
    }
}

/// Slug của địa chỉ `path` dưới tiền tố `prefix`: `/san-pham/chao` → `chao`. `None`: không nằm ngay dưới tiền tố.
pub(crate) fn slug_under<'a>(prefix: &str, path: &'a str) -> Option<&'a str> {
    let slug = path.strip_prefix(prefix)?.strip_prefix('/')?;
    (!slug.is_empty() && !slug.contains('/')).then_some(slug)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locales() -> Vec<String> {
        vec!["vi".to_owned(), "en".to_owned()]
    }

    #[test]
    fn dia_chi() {
        let address = Address { prefixes: Prefixes::default(), default_locale: "vi".to_owned() };
        let vi = address.place(Page::Product, "chao", "vi");
        assert_eq!((vi.path.as_str(), vi.href.as_str()), ("/san-pham/chao", "/san-pham/chao"));
        let en = address.place(Page::Category, "pans", "en");
        assert_eq!((en.path.as_str(), en.href.as_str()), ("/danh-muc/pans", "/en/danh-muc/pans"));
        let locales = locales();
        assert_eq!(address.split("/en/san-pham/a", &locales), ("en", "/san-pham/a"));
        assert_eq!(address.split("/en", &locales), ("en", "/"));
        for plain in ["/", "/end/a", "/vi/a", "/fr/a"] {
            assert_eq!(address.split(plain, &locales), ("vi", plain), "{plain}");
        }
        assert_eq!(slug_under("/san-pham", "/san-pham/a"), Some("a"));
        for outside in ["/san-pham", "/san-pham/", "/san-phama/b", "/san-pham/a/b"] {
            assert_eq!(slug_under("/san-pham", outside), None, "{outside}");
        }
    }

    #[test]
    fn tien_to_dung_dang() {
        assert_eq!(parse_prefix(" /shop/p-1 ").as_deref(), Some("/shop/p-1"));
        for wrong in [
            "",
            "/",
            "shop",
            "/shop/",
            "/Shop",
            "//shop",
            "/bán",
            "/a?b",
            &format!("/{}", "a".repeat(100)),
        ] {
            assert_eq!(parse_prefix(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn bo_ba_phai_khac_nhau_khac_ngon_ngu_khac_content() {
        let content = SiteAddresses::default();
        let settle = |base: &Prefixes, own: &OwnPrefixes, pages: &[&str]| {
            let (server, tenant) = (base.clone(), own.clone());
            let layers = Layers { server, tenant, site: None, locales: locales() };
            let pages: Vec<String> = pages.iter().map(|path| (*path).to_owned()).collect();
            layers.settle(&content, &pages)
        };
        let own = |product: &str, brand: Option<&str>| OwnPrefixes {
            product: Some(product.to_owned()),
            category: None,
            brand: brand.map(str::to_owned),
            collection: None,
        };
        let base = Prefixes::default();
        let settled = settle(&base, &own("/p", None), &[]);
        assert_eq!((settled.prefixes.product.as_str(), settled.problem), ("/p", None));
        for (own, problem) in [
            (own("/danh-muc", None), PrefixProblem::Duplicate { prefix: "/danh-muc".to_owned() }),
            (
                own("/a", Some("/EN".to_lowercase().as_str())),
                PrefixProblem::Locale { prefix: "/en".to_owned(), locale: "en".to_owned() },
            ),
            (own("/bai-viet", None), PrefixProblem::Content { prefix: "/bai-viet".to_owned() }),
            // `/chuyen-muc/hang` cũng là địa chỉ của chuyên mục có slug `hang`.
            (
                own("/chuyen-muc/hang", None),
                PrefixProblem::Content { prefix: "/chuyen-muc/hang".to_owned() },
            ),
            (own("/trang", None), PrefixProblem::Page { prefix: "/trang".to_owned() }),
        ] {
            let settled = settle(&base, &own, &["/trang"]);
            assert_eq!(settled.prefixes, base, "sai thì bỏ cả phần tự đặt");
            assert_eq!(settled.problem, Some(problem));
        }
        // Tiền tố của chương trình cũng bị chiếm: thêm số, vẫn báo; khách đặt riêng tiền tố khác thì hết chuyện.
        let taken = ["/san-pham", "/san-pham-2"];
        let settled = settle(&base, &OwnPrefixes::default(), &taken);
        assert_eq!(settled.prefixes.product, "/san-pham-3");
        assert_eq!(settled.problem, Some(PrefixProblem::Page { prefix: "/san-pham".to_owned() }));
        let settled = settle(&base, &own("/p", None), &taken);
        assert_eq!((settled.prefixes.product.as_str(), settled.problem), ("/p", None));
    }

    #[test]
    fn cai_dat_theo_website() {
        let sites = sites_value(r#"{"a": {"product_prefix": " /p "}, "b": {}}"#).unwrap();
        assert_eq!(sites["a"].product.as_deref(), Some("/p"));
        assert_eq!(sites["b"], OwnPrefixes::default());
        for wrong in [
            "[]",
            r#"{"a": {"product_prefix": "/"}}"#,
            r#"{"a": {"product_prefix": "/p", "brand_prefix": "/p"}}"#,
            r#"{"a": {"post_prefix": "/p"}}"#,
        ] {
            assert!(sites_value(wrong).is_err(), "{wrong}");
        }
    }
}
