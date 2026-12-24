//! Nhiều website trong một khách (C16): mỗi website gắn một nút của cây tổ chức.
//!
//! Website gọi endpoint công khai kèm `site=<khoá>`; khoá tra trong cài đặt theo khách `content.sites` — một đối tượng
//! JSON `{"<khoá>": {"org_id": "<nút>", "url": "https://…", "name": "…"}}` (`url`, `name` tuỳ chọn: địa chỉ và tên
//! website cho sitemap / feed, thiếu thì dùng `content.site_url` / `content.site_name` của khách; `post_prefix`,
//! `category_prefix`, `tag_prefix` tuỳ chọn: tiền tố địa chỉ riêng, `addresses.rs`; `locales`, `default_locale` tuỳ chọn:
//! các ngôn ngữ website phục vụ, một phần của ngôn ngữ khách bật). Website thấy dữ liệu
//! của nút mình và các nút trên (kế thừa từ gốc xuống), không thấy nhánh khác ([`Site::chain`]).
//!
//! Không gửi `site` thì xét tên miền của request ([`SiteChoice::of`]): tên miền của khách đang gắn một nút (core,
//! `PATCH /api/v1/kernel/domains/{id}`) là website của nút đó, không phải khai gì thêm (có khai thì [`of_domain`] chọn mục). Gắn nút gốc, hay request tới qua địa chỉ
//! chung: cả khách.
//!
//! Vì sao vẫn giữ `site`: website gọi API ở địa chỉ chung thì tên miền không nói lên gì. Khoá trong cài đặt chứ không phải id nút, vì
//! khoá ngắn dễ cấu hình hơn và sitemap / feed cần địa chỉ, tên riêng của từng website.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{
    OrgId, OrgTree, TenantContext, TenantSetting, TenantSettings, parsed_setting, root_of,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::addresses::{OwnPrefixes, parse_prefix, parse_term_prefix};
use crate::api::SiteChoice;
use crate::config::OwnLocales;
use crate::site::{host_of, parse_site_name, parse_site_url};

/// Số website tối đa của một khách (giá trị cài đặt của core tối đa 4000 ký tự).
const SITES_MAX: usize = 20;
/// Độ dài tối đa của khoá website.
const KEY_MAX_LENGTH: usize = 40;

pub(crate) const TENANT_SITES: TenantSetting = TenantSetting::new(
    "content.sites",
    "The websites of this tenant, each for a unit of its organization tree: a JSON object whose keys are the website \
     keys the website sends as `site=<key>` to the public endpoints (lower-case letters a-z, digits and `-`, at most \
     40 characters) and whose values are `{\"org_id\": \"<unit id>\", \"url\": \"https://…\", \"name\": \"…\"}` (`url` \
     and `name` optional: the address and name of that website for its sitemap and feed). `post_prefix`, \
     `category_prefix` and `tag_prefix` (optional) are where that website puts its posts, categories and tags, with the \
     rules of the settings `content.post_prefix`, `content.category_prefix` and `content.tag_prefix`, which apply when \
     they are left out; try them first with `POST /api/v1/content/addresses/check`. `locales` (optional, such as \
     `[\"vi\", \"en\"]`) and `default_locale` (optional) are the languages of that website, some of `content.locales`: \
     in the others it shows nothing; when they are left out, it has all of them. A website sees the content \
     of its unit and of the units above it. At most 20 websites. A website that calls the API on a domain attached to its \
     unit needs no key: when several websites have the same unit, the one whose `url` has that domain is used, so name \
     every one of them here with its `url`. When unset, `site` is not accepted.",
)
.checked(check_sites);

/// Một website như khách khai.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SiteEntry {
    pub org_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    // Ba trường phẳng chứ không `#[serde(flatten)]`: `flatten` làm `deny_unknown_fields` mất tác dụng.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    post_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    category_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locales: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_locale: Option<String>,
}

impl SiteEntry {
    /// Tiền tố website tự đặt (đã chuẩn).
    pub(crate) fn prefixes(&self) -> OwnPrefixes {
        OwnPrefixes {
            post: self.post_prefix.clone(),
            category: self.category_prefix.clone(),
            tag: self.tag_prefix.clone(),
        }
    }

    /// Ngôn ngữ website tự khai (đã chuẩn).
    pub(crate) fn locales(&self) -> OwnLocales {
        OwnLocales { list: self.locales.clone(), default: self.default_locale.clone() }
    }
}

/// Website của một request công khai, đã tra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Site {
    /// Khoá trong `content.sites`; `None`: website theo tên miền, khách không khai khoá cho nút này.
    pub key: Option<String>,
    /// Nút của website.
    pub org: Uuid,
    /// Nút mà dữ liệu ở đó website thấy được: chính nút, các nút trên, nút gốc.
    pub chain: Vec<Uuid>,
    /// Địa chỉ website (đã chuẩn) cho sitemap / feed; `None`: dùng của khách.
    pub url: Option<String>,
    /// Tên website cho feed; `None`: dùng của khách.
    pub name: Option<String>,
    /// Tiền tố địa chỉ website tự đặt (`AddressBook::site` ghép với của khách).
    pub prefixes: OwnPrefixes,
    /// Ngôn ngữ website tự khai.
    pub locales: OwnLocales,
}

impl Site {
    /// Dòng ở nút `org` website này thấy được không.
    pub(crate) fn sees(&self, org: Uuid) -> bool {
        self.chain.contains(&org)
    }
}

/// Website thấy được dòng ở nút `org` không; `None`: cả khách.
pub(crate) fn visible(site: Option<&Site>, org: Uuid) -> bool {
    site.is_none_or(|site| site.sees(org))
}

/// Chuỗi nút để lọc truy vấn (`ORG_ID IN (…)`); `None`: không lọc.
pub(crate) fn chain(site: Option<&Site>) -> Option<Vec<Uuid>> {
    site.map(|site| site.chain.clone())
}

/// Tra website của khách: đọc cài đặt `content.sites` của khách (core giữ cache cài đặt, không thêm truy vấn mỗi
/// request) và cây tổ chức (truy vấn theo chỉ mục, chỉ khi request hỏi một website).
pub(crate) struct SiteDirectory {
    settings: Option<Arc<dyn TenantSettings>>,
}

impl SiteDirectory {
    pub(crate) fn new(settings: Option<Arc<dyn TenantSettings>>) -> Self {
        SiteDirectory { settings }
    }

    /// Website mà request hỏi; `None`: cả khách. Khoá không có trong `content.sites`, hay nút của website không còn trong cây tổ
    /// chức của khách: 404 `content.site_not_found`.
    pub(crate) async fn resolve(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
    ) -> Result<Option<Site>, Error> {
        match site {
            SiteChoice::Tenant => Ok(None),
            SiteChoice::Key(key) => {
                let key = key.trim();
                // Sai dạng: 400 không phản chiếu giá trị (endpoint công khai cache 404, không cache 400).
                if !is_key(key) {
                    return Err(site_invalid());
                }
                let entry = self.declared(tenant).await?.remove(key);
                let entry = entry.ok_or_else(|| site_not_found(key))?;
                let found =
                    located(tenant, entry.org_id, Some(key.to_owned()), Some(entry)).await?;
                found.ok_or_else(|| site_not_found(key)).map(Some)
            }
            SiteChoice::Domain { org, .. } if org == root_of(tenant.id()) => Ok(None),
            SiteChoice::Domain { org, domain } => {
                // Khách có khai website của tên miền này thì dùng địa chỉ và tên đã khai.
                let org = org.as_uuid();
                let (key, entry) = of_domain(self.declared(tenant).await?, org, domain).unzip();
                let mut found = located(tenant, org, key, entry)
                    .await?
                    .ok_or_else(|| site_not_found(domain))?;
                // Địa chỉ của khách là của website khác: thiếu khai thì địa chỉ website chính là tên miền này.
                found.url.get_or_insert_with(|| format!("https://{domain}"));
                Ok(Some(found))
            }
        }
    }

    async fn declared(&self, tenant: &TenantContext) -> Result<BTreeMap<String, SiteEntry>, Error> {
        declared(self.settings.as_deref(), tenant).await
    }
}

/// Các website khai trong `content.sites`; giá trị sai dạng coi như chưa đặt.
pub(crate) async fn declared(
    settings: Option<&dyn TenantSettings>,
    tenant: &TenantContext,
) -> Result<BTreeMap<String, SiteEntry>, Error> {
    let Some(settings) = settings else { return Ok(BTreeMap::new()) };
    Ok(parsed_setting(settings, tenant, &TENANT_SITES, sites_value).await?.unwrap_or_default())
}

/// Website khai trong `sites` mà tên miền `domain`, đang gắn nút `org`, đang phục vụ. Nhiều website khai cùng một nút thì địa chỉ
/// (`url`) nói là cái nào: đúng host; không có thì host chỉ khác `www.` ở đầu. Không cái nào khớp mà nút chỉ có một website thì
/// là nó (website có địa chỉ chính ở tên miền khác). Còn lại `None`: không đoán, kẻo sitemap / feed mang địa chỉ và tên của
/// website khác.
///
/// So bằng chữ được: `domain` đã chuẩn ở core (chữ thường, không cổng, tên quốc tế dạng punycode) và `url` chỉ nhận host
/// chữ thường ASCII (`parse_site_url`).
fn of_domain(
    sites: BTreeMap<String, SiteEntry>,
    org: Uuid,
    domain: &str,
) -> Option<(String, SiteEntry)> {
    let mut own: Vec<(String, SiteEntry)> =
        sites.into_iter().filter(|(_, entry)| entry.org_id == org).collect();
    // Hai website cùng host (khác đường dẫn): tên miền không nói được là cái nào.
    let only = |matches: &dyn Fn(&str) -> bool| {
        let mut found = own.iter().enumerate().filter(|(_, (_, entry))| {
            entry.url.as_deref().is_some_and(|url| matches(host_name(url)))
        });
        found.next().filter(|_| found.next().is_none()).map(|(index, _)| index)
    };
    let index = only(&|host| host == domain)
        .or_else(|| only(&|host| without_www(host) == without_www(domain)))
        .or_else(|| (own.len() == 1).then_some(0))?;
    Some(own.swap_remove(index))
}

/// Host không kèm cổng của địa chỉ đã chuẩn: `https://example.com:8080/a` → `example.com`.
fn host_name(url: &str) -> &str {
    let host = host_of(url);
    host.split(':').next().unwrap_or(host)
}

fn without_www(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

/// Website ở nút `org`; `None` khi nút không còn trong cây tổ chức của khách.
async fn located(
    tenant: &TenantContext,
    org: Uuid,
    key: Option<String>,
    entry: Option<SiteEntry>,
) -> Result<Option<Site>, Error> {
    let read = tenant.db().read();
    if !OrgTree::contains(&read, tenant.id(), OrgId::from_uuid(org)).await? {
        return Ok(None);
    }
    let chain = crate::scope::chain(&read, tenant, org).await?;
    let prefixes = entry.as_ref().map(SiteEntry::prefixes).unwrap_or_default();
    let locales = entry.as_ref().map(SiteEntry::locales).unwrap_or_default();
    let (url, name) = entry.map(|entry| (entry.url, entry.name)).unwrap_or_default();
    Ok(Some(Site { key, org, chain, url, name, prefixes, locales }))
}

/// Khoá website: chữ thường a-z, số, `-` (không ở đầu / cuối), tối đa [`KEY_MAX_LENGTH`] ký tự.
fn is_key(key: &str) -> bool {
    (1..=KEY_MAX_LENGTH).contains(&key.len())
        && !key.starts_with('-')
        && !key.ends_with('-')
        && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Đọc giá trị `content.sites`; sai bất cứ chỗ nào: lỗi của cả giá trị (câu riêng khi sai ở tiền tố).
fn sites_value(raw: &str) -> Result<BTreeMap<String, SiteEntry>, FieldError> {
    let sites: BTreeMap<String, SiteEntry> = serde_json::from_str(raw).map_err(|_| malformed())?;
    if sites.len() > SITES_MAX {
        return Err(malformed());
    }
    let mut normalized = BTreeMap::new();
    for (key, entry) in sites {
        if !is_key(&key) {
            return Err(malformed());
        }
        let url = match entry.url {
            Some(url) => Some(parse_site_url(&url).ok_or_else(malformed)?),
            None => None,
        };
        let name = match entry.name {
            Some(name) => Some(parse_site_name(&name).ok_or_else(malformed)?),
            None => None,
        };
        let prefix = |raw: Option<String>, parse: fn(&str) -> Option<String>| match raw {
            Some(raw) => parse(&raw).map(Some).ok_or_else(|| prefixes_invalid(&key)),
            None => Ok(None),
        };
        let post_prefix = prefix(entry.post_prefix, parse_prefix)?;
        let category_prefix = prefix(entry.category_prefix, parse_term_prefix)?;
        let tag_prefix = prefix(entry.tag_prefix, parse_term_prefix)?;
        let set: Vec<&String> =
            [&post_prefix, &category_prefix, &tag_prefix].into_iter().flatten().collect();
        if (1..set.len()).any(|index| set[..index].contains(&set[index])) {
            return Err(prefixes_invalid(&key));
        }
        let languages =
            OwnLocales::parse(entry.locales.as_deref(), entry.default_locale.as_deref())
                .ok_or_else(|| locales_invalid(&key))?;
        let org_id = entry.org_id;
        let entry = SiteEntry {
            org_id,
            url,
            name,
            post_prefix,
            category_prefix,
            tag_prefix,
            locales: languages.list,
            default_locale: languages.default,
        };
        normalized.insert(key, entry);
    }
    Ok(normalized)
}

fn check_sites(raw: &str) -> Result<(), FieldError> {
    sites_value(raw).map(drop)
}

fn malformed() -> FieldError {
    FieldError::new(
        "value",
        "invalid",
        "must be a JSON object of at most 20 websites: keys of lower-case letters a-z, digits and `-` (at most 40 \
         characters), values `{\"org_id\": \"<unit id>\"}` with optional `url` (such as `https://example.com`), \
         `name` (plain text, at most 100 characters), `post_prefix`, `category_prefix`, `tag_prefix`, \
         `locales` and `default_locale`",
    )
}

fn locales_invalid(key: &str) -> FieldError {
    FieldError::new(
        "value",
        "locales",
        "website `{site}`: `locales` must be a list of at most 50 language codes such as `vi` or `en-US`, and \
         `default_locale` one of them",
    )
    .with_param("site", key)
}

fn prefixes_invalid(key: &str) -> FieldError {
    FieldError::new(
        "value",
        "prefixes",
        "website `{site}`: `post_prefix`, `category_prefix` and `tag_prefix` must be three different paths such as \
         `/bai-viet` (lowercase letters, digits and `-`, at most 100 characters); only `post_prefix` may be `/`",
    )
    .with_param("site", key)
}

fn site_invalid() -> Error {
    Error::bad_request(
        "content.site_invalid",
        "`site` must be a website key: lower-case letters a-z, digits and `-`, at most 40 characters.",
    )
}

pub(crate) fn site_not_found(key: &str) -> Error {
    Error::not_found(
        "content.site_not_found",
        "There is no website `{site}`: the tenant setting `content.sites` does not name it, or its unit no longer \
         exists.",
    )
    .with_param("site", key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chon_website_theo_ten_mien() {
        let (org, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let pick = |rows: &[(&str, Uuid, Option<&str>)], domain: &str| {
            let sites = rows
                .iter()
                .map(|(key, org_id, url)| {
                    let url = url.map(|url| parse_site_url(url).unwrap());
                    let entry = SiteEntry {
                        org_id: *org_id,
                        url,
                        name: None,
                        post_prefix: None,
                        category_prefix: None,
                        tag_prefix: None,
                        locales: None,
                        default_locale: None,
                    };
                    ((*key).to_owned(), entry)
                })
                .collect();
            of_domain(sites, org, domain).map(|(key, _)| key)
        };
        // Một website: dùng nó dù địa chỉ khác tên miền hay không khai địa chỉ; của nút khác thì không.
        let one =
            [("a", org, Some("https://chinh.example")), ("b", other, Some("https://x.example"))];
        assert_eq!(pick(&one, "phu.example").as_deref(), Some("a"));
        assert_eq!(pick(&one, "x.example").as_deref(), Some("a"));
        assert_eq!(pick(&[("a", org, None)], "x.example").as_deref(), Some("a"));
        assert_eq!(pick(&[("b", other, None)], "x.example"), None);
        // Nhiều website: đúng host thắng host khác `www.`; tên quốc tế so ở dạng punycode; cổng, đường dẫn không tính.
        let many = [
            ("a", org, None),
            ("b", org, Some("https://www.x.example")),
            ("c", org, Some("https://x.example:8443/vn")),
            ("d", org, Some("https://xn--bnh-ula.example/")),
            ("e", org, Some("https://www.y.example")),
        ];
        assert_eq!(pick(&many, "www.x.example").as_deref(), Some("b"));
        assert_eq!(pick(&many, "x.example").as_deref(), Some("c"));
        assert_eq!(pick(&many, "xn--bnh-ula.example").as_deref(), Some("d"));
        assert_eq!(pick(&many, "y.example").as_deref(), Some("e"));
        assert_eq!(pick(&many, "la.example"), None);
        // Hai website cùng host: không đoán.
        let same =
            [("a", org, Some("https://x.example/a")), ("b", org, Some("https://x.example/b"))];
        assert_eq!(pick(&same, "x.example"), None);
    }

    #[test]
    fn doc_cai_dat_website() {
        let org = "0190f3a2-0000-7000-8000-000000000001";
        let raw = format!(
            r#"{{"ha-noi": {{"org_id": "{org}", "url": "https://hanoi.example.com/", "name": " Hà Nội "}},
                "hcm": {{"org_id": "{org}"}}}}"#
        );
        let sites = sites_value(&raw).unwrap();
        assert_eq!(sites["ha-noi"].url.as_deref(), Some("https://hanoi.example.com"));
        assert_eq!(sites["ha-noi"].name.as_deref(), Some("Hà Nội"));
        assert_eq!(sites["hcm"].url, None);
        for wrong in [
            "[]".to_owned(),
            "{\"a\": 1}".to_owned(),
            format!(r#"{{"Hoa": {{"org_id": "{org}"}}}}"#),
            format!(r#"{{"-a": {{"org_id": "{org}"}}}}"#),
            r#"{"a": {"org_id": "khong-phai-uuid"}}"#.to_owned(),
            format!(r#"{{"a": {{"org_id": "{org}", "url": "javascript:alert(1)"}}}}"#),
            format!(r#"{{"a": {{"org_id": "{org}", "other": 1}}}}"#),
            format!(r#"{{"a": {{"org_id": "{org}", "name": "a\nb"}}}}"#),
            format!(
                "{{{}}}",
                (0..21)
                    .map(|i| format!(r#""s{i}": {{"org_id": "{org}"}}"#))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ] {
            assert!(sites_value(&wrong).is_err(), "{wrong}");
        }
        let with =
            |extra: &str| sites_value(&format!(r#"{{"a": {{"org_id": "{org}", {extra}}}}}"#));
        let sites = with(r#""post_prefix": "/", "tag_prefix": " /tu-khoa""#).unwrap();
        let own = sites["a"].prefixes();
        assert_eq!((own.post.as_deref(), own.tag.as_deref()), (Some(""), Some("/tu-khoa")));
        assert_eq!(own.category, None);
        for wrong in [
            r#""post_prefix": "tin""#,
            r#""category_prefix": "/""#,
            r#""post_prefix": "/tin", "tag_prefix": "/tin""#,
        ] {
            assert_eq!(with(wrong).unwrap_err().code, "prefixes", "{wrong}");
        }
        let sites = with(r#""locales": ["en", "vi", "en"], "default_locale": "vi""#).unwrap();
        let own = sites["a"].locales();
        assert_eq!(own.list.unwrap(), ["en", "vi"]);
        for wrong in [
            r#""locales": []"#,
            r#""locales": ["EN"]"#,
            r#""locales": ["en"], "default_locale": "vi""#,
        ] {
            assert_eq!(with(wrong).unwrap_err().code, "locales", "{wrong}");
        }
    }
}
