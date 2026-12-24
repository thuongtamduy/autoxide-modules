//! Cấu hình ngôn ngữ của module: danh sách ngôn ngữ cho phép và ngôn ngữ mặc định.
//!
//! Hai tầng: biến môi trường của chương trình (`Setting`, đọc ở `Module::configure`) là giá trị chung; mỗi khách có
//! thể đặt riêng qua cài đặt theo khách của core (`TenantSetting`, sửa ở `PUT /api/v1/kernel/settings/{name}`).
//! Khách không đặt thì dùng giá trị chung.

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings};
pub(crate) use modules_common::languages::is_locale;
use modules_common::languages::{Languages, ListRule, TenantLanguages};

/// Tối đa 50 ngôn ngữ: chặn giá trị vô lý, đủ rộng cho mọi website thật.
const LANGUAGES: ListRule = ListRule::as_written(50);

pub(crate) const LOCALES: Setting = Setting::new(
    "APP_CONTENT_LOCALES",
    "Languages a post or page may be written in: language codes (BCP 47) separated by commas, e.g. `vi,en`. A tenant \
     can set its own list in the tenant setting `content.locales`.",
)
.with_default("vi,en");

pub(crate) const DEFAULT_LOCALE: Setting = Setting::new(
    "APP_CONTENT_DEFAULT_LOCALE",
    "Language used for a new entry that does not say its language; must be one of `APP_CONTENT_LOCALES`. A tenant can \
     set its own in the tenant setting `content.default_locale`.",
)
.with_default("vi");

pub(crate) const TENANT_LOCALES: TenantSetting = TenantSetting::new(
    "content.locales",
    "Languages this website's posts and pages may be written in: language codes (BCP 47) separated by commas, e.g. \
     `vi,en`. When unset, the server's list is used.",
)
.checked(check_locales);

pub(crate) const TENANT_DEFAULT_LOCALE: TenantSetting = TenantSetting::new(
    "content.default_locale",
    "Language of a new entry that does not say its language, e.g. `vi`. Must be one of this website's languages \
     (`content.locales`). When unset, the server's value is used, or the first language of the list when that one is not in it.",
)
.checked(check_default_locale);

pub(crate) fn tenant_settings() -> [TenantSetting; 2] {
    [TENANT_LOCALES, TENANT_DEFAULT_LOCALE]
}

/// Đọc biến môi trường. Câu của hai tầng khác nhau: ở đây cho người vận hành (không dịch), ở `*_value` cho client.
fn parse_list(raw: &str) -> Result<Vec<String>, String> {
    LANGUAGES.list(raw).map_err(|problem| problem.to_string())
}

fn parse_one(raw: &str) -> Result<String, String> {
    locale_value(raw).map_err(|problem| problem.message)
}

// Cài đặt theo khách: cùng luật với biến môi trường. Câu của `FieldError` phải là chuỗi literal để dịch được.
fn locales_value(raw: &str) -> Result<Vec<String>, FieldError> {
    LANGUAGES.list(raw).map_err(|_| {
        FieldError::new(
            "value",
            "invalid",
            "must be at most 50 language codes such as `vi` or `en-US`, separated by commas",
        )
    })
}

fn locale_value(raw: &str) -> Result<String, FieldError> {
    LANGUAGES.one(raw).ok_or_else(|| {
        FieldError::new("value", "invalid", "must be a language code such as `vi` or `en-US`")
    })
}

const TENANT_LANGUAGES: TenantLanguages = TenantLanguages {
    list: TENANT_LOCALES,
    parse_list: locales_value,
    default: TENANT_DEFAULT_LOCALE,
    parse_default: locale_value,
};

fn check_locales(raw: &str) -> Result<(), FieldError> {
    locales_value(raw).map(drop)
}

fn check_default_locale(raw: &str) -> Result<(), FieldError> {
    locale_value(raw).map(drop)
}

/// Ngôn ngữ đang hiệu lực cho một khách.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Locales {
    languages: Languages,
    /// Ngôn ngữ khách đang bật mà website này không phục vụ ([`Locales::narrowed`]).
    elsewhere: Vec<String>,
    /// Website tự khai ngôn ngữ.
    own: bool,
}

/// Ngôn ngữ một website tự khai (`content.sites`); không khai gì: theo khách.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OwnLocales {
    pub list: Option<Vec<String>>,
    pub default: Option<String>,
}

impl OwnLocales {
    /// Website khai danh sách `list` (đã đúng dạng, không trùng) và ngôn ngữ mặc định `default`. Sai: `None`.
    pub(crate) fn parse(list: Option<&[String]>, default: Option<&str>) -> Option<Self> {
        let list = match list {
            Some(list) => Some(parse_list(&list.join(",")).ok()?),
            None => None,
        };
        let default = match default {
            Some(default) => Some(parse_one(default).ok()?),
            None => None,
        };
        // Khai cả hai thì ngôn ngữ mặc định phải nằm trong danh sách.
        let fits = |default: &String| list.as_ref().is_none_or(|list| list.contains(default));
        default.as_ref().is_none_or(fits).then_some(OwnLocales { list, default })
    }
}

impl From<Languages> for Locales {
    fn from(languages: Languages) -> Self {
        Locales { languages, elsewhere: Vec::new(), own: false }
    }
}

impl Locales {
    /// Phần của các ngôn ngữ này mà một website khai `own` phục vụ, theo thứ tự website khai. Ngôn ngữ khách chưa bật (hay đã tắt)
    /// thì bỏ; bỏ hết thì theo khách: website không mất trắng vì khách tắt một ngôn ngữ. Mặc định: của website, không thì của
    /// khách, không thì ngôn ngữ đầu danh sách.
    pub(crate) fn narrowed(&self, own: &OwnLocales) -> Locales {
        if *own == OwnLocales::default() {
            return self.clone();
        }
        let served: Vec<String> = match &own.list {
            Some(list) => list.iter().filter(|locale| self.allows(locale)).cloned().collect(),
            None => self.list().to_vec(),
        };
        let served = if served.is_empty() { self.list().to_vec() } else { served };
        let default = own.default.as_ref().filter(|locale| served.contains(locale));
        let default = default.map_or(self.default_locale(), String::as_str).to_owned();
        let elsewhere =
            self.list().iter().filter(|locale| !served.contains(locale)).cloned().collect();
        Locales { languages: Languages::new(served, default), elsewhere, own: true }
    }

    pub(crate) fn is_own(&self) -> bool {
        self.own
    }

    pub(crate) fn elsewhere(&self) -> &[String] {
        &self.elsewhere
    }

    /// Khách có bật `locale` nhưng website này không phục vụ.
    pub(crate) fn is_elsewhere(&self, locale: &str) -> bool {
        self.elsewhere.iter().any(|other| other == locale)
    }

    pub(crate) fn allows(&self, locale: &str) -> bool {
        self.languages.allows(locale)
    }

    /// Tiền tố ngôn ngữ của địa chỉ: `""` cho ngôn ngữ mặc định, `/<mã>` cho ngôn ngữ khác.
    pub(crate) fn prefix(&self, locale: &str) -> String {
        if locale == self.default_locale() { String::new() } else { format!("/{locale}") }
    }

    /// Các ngôn ngữ đang bật khớp `locale` (không phân biệt hoa thường: module khác có thể giữ mã viết khác); rỗng: ngôn ngữ
    /// chưa bật hay đã tắt.
    pub(crate) fn matching(&self, locale: &str) -> Vec<String> {
        self.list().iter().filter(|known| known.eq_ignore_ascii_case(locale)).cloned().collect()
    }

    pub(crate) fn list(&self) -> &[String] {
        self.languages.list()
    }

    pub(crate) fn default_locale(&self) -> &str {
        self.languages.default_locale()
    }

    /// Lỗi khi ngôn ngữ không nằm trong danh sách của khách.
    pub(crate) fn not_allowed(&self, locale: &str) -> Error {
        Error::bad_request(
            "content.locale_not_allowed",
            "The language `{locale}` is not enabled here. Allowed languages: {allowed}.",
        )
        .with_param("locale", locale)
        .with_param("allowed", self.list().join(", "))
    }
}

/// Cấu hình chung của chương trình, đọc một lần ở `Module::configure`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Config {
    server: Locales,
}

impl Config {
    /// Ngôn ngữ chung của chương trình.
    pub(crate) fn server(&self) -> &Locales {
        &self.server
    }

    /// Đọc hai biến; sai thì khởi động báo nêu tên biến. Ngôn ngữ mặc định phải nằm trong danh sách.
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Config, Invalid> {
        let languages =
            Languages::read(reader, (&LOCALES, parse_list), (&DEFAULT_LOCALE, parse_one))?;
        Ok(Config { server: languages.into() })
    }
}

/// Tra ngôn ngữ hiệu lực của một khách: cài đặt của khách, không có thì cấu hình chung.
#[derive(Clone)]
pub(crate) struct LocaleResolver {
    config: Config,
    settings: Option<Arc<dyn TenantSettings>>,
}

impl LocaleResolver {
    pub(crate) fn new(config: Config, settings: Option<Arc<dyn TenantSettings>>) -> Self {
        LocaleResolver { config, settings }
    }

    pub(crate) async fn for_tenant(&self, tenant: &TenantContext) -> Result<Locales, Error> {
        let Some(settings) = &self.settings else {
            return Ok(self.config.server.clone());
        };
        let languages =
            TENANT_LANGUAGES.of(settings.as_ref(), tenant, &self.config.server.languages).await?;
        Ok(languages.into())
    }

    /// Ngôn ngữ mặc định khách tự đặt mà không nằm trong danh sách.
    pub(crate) async fn unlisted_default(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<String>, Error> {
        let Some(settings) = self.settings.as_deref() else { return Ok(None) };
        let server = &self.config.server.languages;
        TENANT_LANGUAGES.unlisted_default(settings, tenant, server).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    fn read(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let source = ConfigSource::from_pairs(pairs.to_vec());
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|error| error.to_string())
    }

    #[test]
    fn mac_dinh_la_vi_va_en() {
        let config = read(&[]).unwrap();
        assert_eq!(config.server.languages.list(), ["vi", "en"]);
        assert_eq!(config.server.default_locale(), "vi");
    }

    #[test]
    fn doc_danh_sach_bo_trung_va_khoang_trang() {
        let config = read(&[
            ("APP_CONTENT_LOCALES", " en , vi,en,zh-Hant"),
            ("APP_CONTENT_DEFAULT_LOCALE", "en"),
        ])
        .unwrap();
        assert_eq!(config.server.languages.list(), ["en", "vi", "zh-Hant"]);
        assert_eq!(config.server.default_locale(), "en");
    }

    #[test]
    fn cau_hinh_sai_bao_dung_ten_bien() {
        let wrong_list = read(&[("APP_CONTENT_LOCALES", "vi,Tiếng Việt")]).unwrap_err();
        assert!(wrong_list.contains("APP_CONTENT_LOCALES"), "{wrong_list}");
        let empty_item = read(&[("APP_CONTENT_LOCALES", "vi,,en")]).unwrap_err();
        assert!(empty_item.contains("APP_CONTENT_LOCALES"), "{empty_item}");
        let outside = read(&[("APP_CONTENT_DEFAULT_LOCALE", "fr")]).unwrap_err();
        assert!(outside.contains("APP_CONTENT_DEFAULT_LOCALE"), "{outside}");
    }

    #[test]
    fn ngon_ngu_cua_website_la_mot_phan_cua_khach() {
        let tenant: Locales =
            Languages::new(["vi", "en", "ja"].map(str::to_owned).to_vec(), "vi".to_owned()).into();
        let own = |list: &[&str], default: Option<&str>| {
            let list: Vec<String> = list.iter().map(|one| (*one).to_owned()).collect();
            let list = (!list.is_empty()).then_some(list);
            OwnLocales::parse(list.as_deref(), default).map(|own| tenant.narrowed(&own))
        };
        let site = own(&["ja", "en"], None).unwrap();
        assert_eq!(
            (site.list(), site.default_locale()),
            (&["ja", "en"].map(str::to_owned)[..], "ja")
        );
        assert!(site.is_elsewhere("vi") && !site.is_elsewhere("fr"));
        assert_eq!(own(&["vi", "en"], Some("en")).unwrap().default_locale(), "en");
        assert_eq!(own(&[], Some("ja")).unwrap().default_locale(), "ja");
        assert_eq!(own(&[], None).unwrap(), tenant);
        // Khách không bật: bỏ; bỏ hết thì theo khách.
        assert_eq!(own(&["fr", "en"], Some("fr")).unwrap().list(), ["en"]);
        assert_eq!(own(&["fr"], None).unwrap().list(), tenant.list());
        // Khai sai: mặc định ngoài danh sách, sai dạng.
        assert!(own(&["en"], Some("vi")).is_none());
        assert!(own(&["Tiếng Anh"], None).is_none());
    }
}
