//! SEO của một trang (sản phẩm hay danh mục) trong một ngôn ngữ: kiểm đầu vào cùng luật với `content` (`seo.rs`), và canonical trỏ
//! CHÍNH trang đó đi theo slug.
//!
//! Canonical trỏ chính trang được lưu với [`SLUG`] thay cho slug, và điền slug hiện tại lúc đọc: đổi slug không phải viết lại gì.
//! `{` và `}` không bao giờ có trong canonical đã kiểm nên không lẫn với chữ người dùng gõ.

use autoxide_kernel::error::{Error, FieldError};
use content::api::Website;

use crate::addresses::{Address, Page};
use crate::entity::{CategoryText, ProductText};

pub(crate) const TITLE_MAX: usize = 300;
pub(crate) const DESCRIPTION_MAX: usize = 1000;
const URL_MAX_BYTES: usize = 2048;
/// Chỗ của slug hiện tại trong canonical đã lưu.
const SLUG: &str = "{slug}";

/// Các trường SEO đã kiểm; `Default`: chưa đặt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Seo {
    pub meta_title: String,
    pub meta_description: String,
    pub canonical_url: String,
    pub noindex: bool,
}

/// SEO với canonical đã điền slug, để trả ra.
pub(crate) trait HasSeo {
    fn seo(&self) -> Seo;
}

fn shown(title: &str, description: &str, canonical: &str, noindex: bool, slug: &str) -> Seo {
    Seo {
        meta_title: title.to_owned(),
        meta_description: description.to_owned(),
        canonical_url: canonical.replace(SLUG, slug),
        noindex,
    }
}

impl HasSeo for ProductText {
    fn seo(&self) -> Seo {
        let canonical = &self.canonical_url;
        shown(&self.meta_title, &self.meta_description, canonical, self.noindex, &self.slug)
    }
}

impl HasSeo for CategoryText {
    fn seo(&self) -> Seo {
        let canonical = &self.canonical_url;
        shown(&self.meta_title, &self.meta_description, canonical, self.noindex, &self.slug)
    }
}

/// Phần SEO mà sitemap cần, từ các cột đã lưu.
pub(crate) fn of_columns(canonical: &str, noindex: bool, slug: &str) -> Seo {
    shown("", "", canonical, noindex, slug)
}

pub(crate) fn check(input: Seo) -> Result<Seo, Error> {
    let mut problems = Vec::new();
    let seo = Seo {
        meta_title: words("meta_title", &input.meta_title, TITLE_MAX, &mut problems),
        meta_description: words(
            "meta_description",
            &input.meta_description,
            DESCRIPTION_MAX,
            &mut problems,
        ),
        canonical_url: canonical(&input.canonical_url, &mut problems),
        noindex: input.noindex,
    };
    crate::categories::fail_if(problems)?;
    Ok(seo)
}

/// Một dòng chữ có thể trống, tối đa `max` ký tự.
pub(crate) fn words(
    field: &'static str,
    raw: &str,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    crate::text::line(field, raw, 0, max, problems)
}

fn canonical(raw: &str, problems: &mut Vec<FieldError>) -> String {
    let raw = raw.trim();
    if raw.len() > URL_MAX_BYTES {
        let problem =
            FieldError::new("canonical_url", "length", "must be at most {max_bytes} bytes");
        problems.push(problem.with_param("max_bytes", URL_MAX_BYTES));
    } else if !raw.is_empty() && !is_address(raw) {
        problems.push(FieldError::new(
            "canonical_url",
            "format",
            "must be a path starting with a single `/` or an `http://` / `https://` address of visible ASCII characters \
             (others as `%XX`), without quotes, `<`, `>`, `\\`, `{` or `}`",
        ));
    }
    raw.to_owned()
}

/// Đường dẫn `/…` hay `http(s)://host…`, chỉ gồm ASCII nhìn thấy được mà đặt vào thuộc tính HTML không phá được nó: không ngoặc, không
/// thực thể HTML (`/&#47;evil.example` thành `//evil.example`), không `user@`.
fn is_address(raw: &str) -> bool {
    let plain = raw.bytes().all(|b| {
        b.is_ascii_graphic()
            && !matches!(b, b'"' | b'\'' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}')
    });
    let entity = raw.contains("&#") || (raw.contains('&') && raw.contains(';'));
    if !plain || entity {
        return false;
    }
    if raw.starts_with('/') {
        return !raw.starts_with("//");
    }
    let lower = raw.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = authority.split_once(':').unwrap_or((authority, "443"));
    let label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    host.split('.').all(label) && port.parse::<u16>().is_ok_and(|port| port > 0)
}

/// Hai cách viết phần đứng trước slug của trang loại `page` ở `locale` trên một website: đường dẫn, và URL đầy đủ khi biết địa chỉ website.
/// Đường dẫn tính từ gốc tên miền, gồm cả đường dẫn của địa chỉ website.
fn heads(address: &Address, url: Option<&str>, page: Page, locale: &str) -> Vec<String> {
    let inside = address.place(page, "", locale).href;
    let Some(url) = url else { return vec![inside] };
    let host = url.split_once("://").map_or(url, |(_, rest)| rest);
    let base = host.find('/').map_or("", |at| &host[at..]);
    vec![format!("{base}{inside}"), format!("{url}{inside}")]
}

/// `canonical` đã kiểm, để lưu: trỏ chính trang (một trong `slugs`, slug hiện tại hay cũ) ở một website thì giữ chỗ cho slug.
pub(crate) fn stored(
    canonical: &str,
    websites: &[(Website, Address)],
    page: Page,
    locale: &str,
    slugs: &[String],
) -> String {
    for (website, address) in websites {
        for head in heads(address, website.url.as_deref(), page, locale) {
            if let Some(slug) = canonical.strip_prefix(head.as_str())
                && slugs.iter().any(|own| own == slug)
            {
                return format!("{head}{SLUG}");
            }
        }
    }
    canonical.to_owned()
}

/// `canonical` (đã điền slug) trỏ chính trang này trên website có địa chỉ `url`; trống cũng là chính nó.
pub(crate) fn is_self(
    canonical: &str,
    address: &Address,
    url: &str,
    page: Page,
    locale: &str,
    slug: &str,
) -> bool {
    let canonical = canonical.split('#').next().unwrap_or_default();
    let canonical = canonical.strip_suffix('/').unwrap_or(canonical);
    canonical.is_empty()
        || heads(address, Some(url), page, locale)
            .iter()
            .any(|head| canonical.strip_prefix(head.as_str()) == Some(slug))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addresses::Prefixes;

    #[test]
    fn dia_chi_chuan_an_toan() {
        for good in [
            "/san-pham/a",
            "/a?b=1&c=2#d",
            "https://example.com",
            "HTTPS://Example.com:8080/a%20b",
            "http://localhost/a",
        ] {
            assert!(is_address(good), "{good}");
        }
        for bad in [
            "san-pham",
            "//evil.example",
            "/\\evil.example",
            "/&#47;evil.example",
            "/&sol;evil.example",
            "javascript:alert(1)",
            "https://",
            "https://a@evil.example",
            "https://a..b",
            "https://a:0/",
            "/a b",
            "/a\"onload=1",
            "/{slug}",
            "/bán",
        ] {
            assert!(!is_address(bad), "{bad}");
        }
    }

    #[test]
    fn canonical_cua_chinh_trang() {
        let address = Address { prefixes: Prefixes::default(), default_locale: "vi".to_owned() };
        let own = |canonical: &str, locale: &str| {
            is_self(canonical, &address, "https://example.com/vn", Page::Product, locale, "a")
        };
        for good in ["", "/vn/san-pham/a", "https://example.com/vn/san-pham/a/", "/vn/san-pham/a#x"]
        {
            assert!(own(good, "vi"), "{good}");
        }
        for elsewhere in [
            "/san-pham/a",
            "/vn/san-pham/b",
            "/vn/en/san-pham/a",
            "/vn/san-pham/a?x=1",
            "https://other.example/vn/san-pham/a",
        ] {
            assert!(!own(elsewhere, "vi"), "{elsewhere}");
        }
        assert!(own("/vn/en/san-pham/a", "en") && !own("/vn/san-pham/a", "en"));
    }
}
