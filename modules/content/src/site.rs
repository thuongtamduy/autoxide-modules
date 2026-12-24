//! Địa chỉ tuyệt đối của website cho sitemap và feed (`sitemap.rs`, `feed.rs`): cài đặt theo khách và quy ước ghép.
//!
//! Sitemap và feed phải chứa URL tuyệt đối, còn `path` của API là địa chỉ trong site không có tên miền và không có
//! tiền tố ngôn ngữ: URL = địa chỉ website + `href` theo quy ước ở `addresses.rs`.
//!
//! Hai tầng như mọi cấu hình của module: biến môi trường là giá trị chung (`APP_CONTENT_SITE_URL`…), khách đặt riêng
//! qua cài đặt theo khách (`content.site_url`…). Chưa có địa chỉ website thì sitemap / feed trả 404
//! `content.public_site_url_missing`.

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};

use crate::addresses::{Address, Prefixes};
use crate::config::Locales;

/// Độ dài tối đa của địa chỉ website (byte): URL trong sitemap phải dưới 2048 ký tự, phần lớn dành cho địa chỉ trang.
const SITE_URL_MAX_BYTES: usize = 200;
/// Độ dài tối đa của tên website (ký tự).
const SITE_NAME_MAX_CHARS: usize = 100;
/// Số bài của feed: mặc định và khoảng cho phép.
pub(crate) const FEED_SIZE_DEFAULT: u32 = 20;
const FEED_SIZE_MAX: u32 = 100;

pub(crate) const SITE_URL: Setting = Setting::new(
    "APP_CONTENT_SITE_URL",
    "Address of the website, for the absolute addresses of the sitemap and the feed: `https://` or `http://`, a \
     host, an optional port and path, without a query or a trailing `/`, e.g. `https://example.com`. A tenant can \
     set its own in the tenant setting `content.site_url`. Unset: the sitemap and the feed answer 404.",
);

pub(crate) const SITE_NAME: Setting = Setting::new(
    "APP_CONTENT_SITE_NAME",
    "Name of the website, the title of its feed (plain text, at most 100 characters). A tenant can set its own in \
     the tenant setting `content.site_name`. Unset: the host of the website's address.",
);

pub(crate) const FEED_SIZE: Setting = Setting::new(
    "APP_CONTENT_FEED_SIZE",
    "How many of the newest posts the feed shows: 1 to 100. A tenant can set its own in the tenant setting \
     `content.feed_size`.",
)
.with_default("20");

pub(crate) const TENANT_SITE_URL: TenantSetting = TenantSetting::new(
    "content.site_url",
    "Address of this website, for the absolute addresses of its sitemap and feed: `https://` or `http://`, a host, \
     an optional port and path, without a query or a trailing `/`, e.g. `https://example.com`. Posts and pages in \
     the default language are at this address followed by their path; other languages add `/<language code>` \
     (`https://example.com/en/bai-viet/hello`). When unset, the server's value is used.",
)
.checked(check_site_url);

pub(crate) const TENANT_SITE_NAME: TenantSetting = TenantSetting::new(
    "content.site_name",
    "Name of this website, the title of its feed: plain text, at most 100 characters. When unset, the server's \
     value is used, or else the host of the website's address.",
)
.checked(check_site_name);

pub(crate) const TENANT_FEED_SIZE: TenantSetting = TenantSetting::new(
    "content.feed_size",
    "How many of the newest posts this website's feed shows: 1 to 100. When unset, the server's value is used.",
)
.checked(check_feed_size);

pub(crate) fn tenant_settings() -> [TenantSetting; 3] {
    [TENANT_SITE_URL, TENANT_SITE_NAME, TENANT_FEED_SIZE]
}

// ---- phân tích ------------------------------------------------------------------------------------------------------

/// `https://example.com/` → `https://example.com`. Chỉ `http(s)`, host chữ thường ASCII (nhãn `a-z0-9-` ngăn bằng
/// `.`), cổng tuỳ chọn, đường dẫn tuỳ chọn gồm `A-Za-z0-9-._~`; không `user@`, query, mảnh, `%`, khoảng trắng. Một
/// `/` cuối bị bỏ. Giá trị trả về là ASCII an toàn trong XML và URL, không phải thoát thêm.
pub(crate) fn parse_site_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = raw.strip_suffix('/').unwrap_or(raw);
    // Chỉ bỏ MỘT `/` cuối: `https://example.com//` còn `/` thì từ chối (mọi URL sẽ có `//`).
    if raw.len() > SITE_URL_MAX_BYTES || raw.ends_with('/') {
        return None;
    }
    let rest = raw.strip_prefix("https://").or_else(|| raw.strip_prefix("http://"))?;
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    let (host, port) = authority.split_once(':').map_or((authority, None), |(h, p)| (h, Some(p)));
    let host_ok = !host.is_empty()
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    let port_ok = port.is_none_or(|port| {
        (1..=5).contains(&port.len())
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|port| port > 0)
    });
    let path_ok = path.is_empty()
        || path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        });
    (host_ok && port_ok && path_ok).then(|| raw.to_owned())
}

/// Tên website: bỏ khoảng trắng đầu cuối, 1–100 ký tự, không ký tự điều khiển (kể cả xuống dòng).
pub(crate) fn parse_site_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let ok = !name.is_empty()
        && name.chars().count() <= SITE_NAME_MAX_CHARS
        && !name.chars().any(char::is_control);
    ok.then(|| name.to_owned())
}

fn parse_feed_size(raw: &str) -> Option<u32> {
    raw.trim().parse::<u32>().ok().filter(|size| (1..=FEED_SIZE_MAX).contains(size))
}

// Câu của `FieldError` phải là chuỗi literal để dịch được, nên mỗi hàm một câu riêng.

fn site_url_value(raw: &str) -> Result<String, FieldError> {
    parse_site_url(raw).ok_or_else(|| {
        FieldError::new(
            "value",
            "invalid",
            "must be an address such as `https://example.com`: `http(s)://`, a lowercase host, an optional port \
             and path, without a query, at most 200 characters",
        )
    })
}

fn site_name_value(raw: &str) -> Result<String, FieldError> {
    parse_site_name(raw).ok_or_else(|| {
        FieldError::new(
            "value",
            "invalid",
            "must be plain text of 1 to 100 characters, without line breaks or control characters",
        )
    })
}

fn feed_size_value(raw: &str) -> Result<u32, FieldError> {
    parse_feed_size(raw)
        .ok_or_else(|| FieldError::new("value", "invalid", "must be a whole number from 1 to 100"))
}

fn check_site_url(raw: &str) -> Result<(), FieldError> {
    site_url_value(raw).map(drop)
}

fn check_site_name(raw: &str) -> Result<(), FieldError> {
    site_name_value(raw).map(drop)
}

fn check_feed_size(raw: &str) -> Result<(), FieldError> {
    feed_size_value(raw).map(drop)
}

// ---- cấu hình ------------------------------------------------------------------------------------------------------

/// Giá trị chung của chương trình, đọc ở `Module::configure`.
#[derive(Debug, Clone)]
pub(crate) struct SiteConfig {
    url: Option<String>,
    name: Option<String>,
    feed_size: u32,
}

impl Default for SiteConfig {
    fn default() -> Self {
        SiteConfig { url: None, name: None, feed_size: FEED_SIZE_DEFAULT }
    }
}

impl SiteConfig {
    /// Đọc ba biến; sai thì khởi động báo nêu tên biến.
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<SiteConfig, Invalid> {
        let url = reader.optional_with(&SITE_URL, |raw| {
            parse_site_url(raw).ok_or_else(|| {
                "must be an address such as `https://example.com` (lowercase host, no query, at most 200 \
                 characters)"
                    .to_owned()
            })
        })?;
        let name = reader.optional_with(&SITE_NAME, |raw| {
            parse_site_name(raw)
                .ok_or_else(|| "must be plain text of 1 to 100 characters".to_owned())
        })?;
        let feed_size = reader.get_with(&FEED_SIZE, |raw| {
            parse_feed_size(raw).ok_or_else(|| "must be a whole number from 1 to 100".to_owned())
        })?;
        Ok(SiteConfig { url, name, feed_size })
    }
}

/// Cài đặt website đang hiệu lực cho một khách.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SiteSettings {
    /// Địa chỉ website, đã chuẩn (không `/` cuối).
    pub url: String,
    /// Tên website (mặc định: host của địa chỉ).
    pub name: String,
    pub feed_size: u32,
}

/// Tra cài đặt website của một khách: cài đặt của khách, không có thì cấu hình chung.
pub(crate) struct SiteResolver {
    config: SiteConfig,
    settings: Option<Arc<dyn TenantSettings>>,
}

impl SiteResolver {
    pub(crate) fn new(config: SiteConfig, settings: Option<Arc<dyn TenantSettings>>) -> Self {
        SiteResolver { config, settings }
    }

    /// Địa chỉ website của cả khách; `None`: chưa đặt.
    pub(crate) async fn url(&self, tenant: &TenantContext) -> Result<Option<String>, Error> {
        let own = match &self.settings {
            Some(settings) => {
                parsed_setting(settings.as_ref(), tenant, &TENANT_SITE_URL, site_url_value).await?
            }
            None => None,
        };
        Ok(own.or_else(|| self.config.url.clone()))
    }

    /// Cài đặt website của khách; chưa có địa chỉ website: 404 `content.public_site_url_missing`. Như cài đặt của khách, với địa chỉ / tên riêng của website `site` (khai trong `content.sites`, C16) khi có.
    /// Website có địa chỉ riêng mà không có tên riêng: tên là host của địa chỉ đó.
    pub(crate) async fn for_site(
        &self,
        tenant: &TenantContext,
        site: Option<&crate::sites::Site>,
    ) -> Result<SiteSettings, Error> {
        let mut url = self.url(tenant).await?;
        let (mut name, mut feed_size) = (self.config.name.clone(), self.config.feed_size);
        // Core giữ cache cài đặt theo khách: không thêm truy vấn mỗi request.
        if let Some(settings) = &self.settings {
            let settings = settings.as_ref();
            if let Some(own) =
                parsed_setting(settings, tenant, &TENANT_SITE_NAME, site_name_value).await?
            {
                name = Some(own);
            }
            if let Some(own) =
                parsed_setting(settings, tenant, &TENANT_FEED_SIZE, feed_size_value).await?
            {
                feed_size = own;
            }
        }
        if let Some(own) = site.and_then(|site| site.url.clone()) {
            name = None;
            url = Some(own);
        }
        if let Some(own) = site.and_then(|site| site.name.clone()) {
            name = Some(own);
        }
        let url = url.ok_or_else(site_url_missing)?;
        let name = name.unwrap_or_else(|| host_of(&url).to_owned());
        Ok(SiteSettings { url, name, feed_size })
    }
}

/// Host (kèm cổng) của địa chỉ đã chuẩn: `https://example.com:8080/a` → `example.com:8080`.
pub(crate) fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

/// Ghép URL tuyệt đối của một địa chỉ trong site theo quy ước của website (`addresses.rs`).
#[derive(Debug, Clone)]
pub(crate) struct UrlBuilder {
    /// Địa chỉ website, không `/` cuối.
    site_url: String,
    address: Address,
}

impl UrlBuilder {
    pub(crate) fn new(site_url: &str, address: Address) -> Self {
        UrlBuilder { site_url: site_url.to_owned(), address }
    }

    pub(crate) fn prefixes(&self) -> &Prefixes {
        &self.address.prefixes
    }

    pub(crate) fn locales(&self) -> &Locales {
        &self.address.locales
    }

    /// URL của địa chỉ đầy đủ trong site `path` (bắt đầu bằng `/`) ở ngôn ngữ `locale`.
    pub(crate) fn page(&self, locale: &str, path: &str) -> String {
        format!("{}{}", self.site_url, self.address.href(locale, path))
    }

    /// URL của mục loại `kind` có địa chỉ `path` (như cột `path`) ở ngôn ngữ `locale`.
    pub(crate) fn entry(&self, locale: &str, kind: &str, path: &str) -> String {
        self.page(locale, &self.prefixes().entry(kind, path))
    }

    /// Trang chủ của ngôn ngữ `locale` (`https://example.com/`, `https://example.com/en/`).
    pub(crate) fn home(&self, locale: &str) -> String {
        self.page(locale, "/")
    }

    /// URL của tệp `file` (`/sitemap.xml`, `/feed.xml`) ở gốc website, với query đã mã hoá sẵn (`a=1&b=2`; rỗng: không).
    pub(crate) fn file(&self, file: &str, query: &str) -> String {
        if query.is_empty() {
            format!("{}{file}", self.site_url)
        } else {
            format!("{}{file}?{query}", self.site_url)
        }
    }
}

fn site_url_missing() -> Error {
    Error::not_found(
        "content.public_site_url_missing",
        "The website's address is not set, so there is no sitemap or feed: set the tenant setting \
         `content.site_url`.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dia_chi_website_dung_dang() {
        for (raw, expected) in [
            ("https://example.com", "https://example.com"),
            (" https://example.com/ ", "https://example.com"),
            ("http://localhost:8080", "http://localhost:8080"),
            ("https://www.example.com/vn", "https://www.example.com/vn"),
            ("https://example.com/a/b-c_d.e~f", "https://example.com/a/b-c_d.e~f"),
        ] {
            assert_eq!(parse_site_url(raw).as_deref(), Some(expected), "{raw}");
        }
        for wrong in [
            "",
            "example.com",
            "ftp://example.com",
            "javascript:alert(1)",
            "https://",
            "https://Example.com",
            "https://user@example.com",
            "https://example.com?a=1",
            "https://example.com/#x",
            "https://example.com//a",
            "https://example.com//",
            "https://example.com/a//",
            "https://example.com/a b",
            "https://example.com/%2e",
            "https://example.com/../a",
            "https://-a.com",
            "https://a..com",
            "https://example.com:0",
            "https://example.com:99999",
            "https://example.com:",
            "https://exa\"mple.com",
            "https://example.com/<script>",
            &format!("https://{}.com", "a".repeat(64)),
            &format!("https://example.com/{}", "a".repeat(200)),
        ] {
            assert_eq!(parse_site_url(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn ten_website_va_so_bai_feed() {
        assert_eq!(parse_site_name("  Báo Ví Dụ ").as_deref(), Some("Báo Ví Dụ"));
        assert_eq!(parse_site_name(""), None);
        assert_eq!(parse_site_name("a\nb"), None);
        assert_eq!(parse_site_name(&"a".repeat(101)), None);
        assert_eq!(parse_feed_size("20"), Some(20));
        assert_eq!(parse_feed_size("0"), None);
        assert_eq!(parse_feed_size("101"), None);
        assert_eq!(parse_feed_size("-1"), None);
        assert_eq!(host_of("https://example.com:8080/a"), "example.com:8080");
    }

    #[test]
    fn ghep_url_theo_quy_uoc_ngon_ngu() {
        let urls = UrlBuilder::new("https://example.com", Address::default());
        assert_eq!(urls.page("vi", "/bai-viet/a"), "https://example.com/bai-viet/a");
        assert_eq!(urls.page("en", "/bai-viet/a"), "https://example.com/en/bai-viet/a");
        assert_eq!(urls.page("en-US", "/gioi-thieu"), "https://example.com/en-US/gioi-thieu");
        assert_eq!(urls.entry("en", "post", "/a"), "https://example.com/en/bai-viet/a");
        assert_eq!(urls.home("vi"), "https://example.com/");
        assert_eq!(urls.home("en"), "https://example.com/en/");
        assert_eq!(urls.file("/sitemap.xml", ""), "https://example.com/sitemap.xml");
        assert_eq!(urls.file("/feed.xml", "locale=en"), "https://example.com/feed.xml?locale=en");
    }
}
