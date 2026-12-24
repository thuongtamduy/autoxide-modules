//! Cấu hình ngôn ngữ của module: danh sách ngôn ngữ cho phép và ngôn ngữ mặc định (ngôn ngữ rơi về khi thiếu menu).
//!
//! Hai tầng: biến môi trường của chương trình (`Setting`, đọc ở `Module::configure`) là giá trị chung; mỗi khách có
//! thể đặt riêng qua cài đặt theo khách của core (`TenantSetting`, sửa ở `PUT /api/v1/kernel/settings/{name}`).
//! Khách không đặt thì dùng giá trị chung.

use std::sync::Arc;

use crate::public_cache::{MAX_SECONDS, PUBLIC_CACHE_SECONDS};
use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{
    ProposedSetting, SettingGuard, TenantContext, TenantSetting, TenantSettings,
};
use content::api::SiteAddresses;
pub(crate) use modules_common::languages::canonical as canonical_locale;
use modules_common::languages::{Languages, ListRule, TenantLanguages};

/// Tối đa 50 ngôn ngữ: chặn giá trị vô lý, đủ rộng cho mọi website thật.
const LANGUAGES: ListRule = ListRule::canonical(50);

pub(crate) const LOCALES: Setting = Setting::new(
    "APP_MENUS_LOCALES",
    "Languages a menu may be written in: language codes (BCP 47) separated by commas, e.g. `vi,en`. A tenant \
     can set its own list in the tenant setting `menus.locales`.",
)
.with_default("vi,en");

pub(crate) const DEFAULT_LOCALE: Setting = Setting::new(
    "APP_MENUS_DEFAULT_LOCALE",
    "Language of a menu used when the requested language has no menu; must be one of `APP_MENUS_LOCALES`. A tenant can \
     set its own in the tenant setting `menus.default_locale`.",
)
.with_default("vi");

pub(crate) const TENANT_LOCALES: TenantSetting = TenantSetting::new(
    "menus.locales",
    "Languages this website's menus may be written in: language codes (BCP 47) separated by commas, e.g. \
     `vi,en`. When unset, the server's list is used.",
)
.checked(check_locales);

pub(crate) const TENANT_DEFAULT_LOCALE: TenantSetting = TenantSetting::new(
    "menus.default_locale",
    "Language of the menu used when the requested language has no menu, e.g. `vi`. Must be one of this website's languages \
     (`menus.locales`). When unset, the server's value is used, or the first language of the list when that one is not in it.",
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
}

impl From<Languages> for Locales {
    fn from(languages: Languages) -> Self {
        Locales { languages }
    }
}

impl Locales {
    pub(crate) fn allows(&self, locale: &str) -> bool {
        self.languages.allows(locale)
    }

    /// Ngôn ngữ (chuẩn hoá) để tìm menu công khai: thử lần lượt ngôn ngữ hỏi, rồi ngôn ngữ mặc định. Ngôn ngữ hỏi
    /// đã bị gỡ khỏi danh sách cho phép thì bỏ qua (menu cũ của nó còn trong database nhưng không được phát nữa):
    /// rơi về ngôn ngữ mặc định như khi thiếu menu. Ngôn ngữ mặc định luôn nằm trong danh sách (xem [`Languages::new`]).
    pub(crate) fn candidates(&self, requested: &str) -> Vec<String> {
        let requested = canonical_locale(requested);
        let default = self.default_locale();
        if requested == default || !self.allows(&requested) {
            vec![default.to_owned()]
        } else {
            vec![requested, default.to_owned()]
        }
    }

    /// Phần của các ngôn ngữ này mà website `site` phục vụ (`locales`, `default_locale` của nó trong `content.sites`). Website không
    /// khai ngôn ngữ thì giữ nguyên, kể cả khi `menus.*` và `content.*` của khách đặt khác nhau. Bỏ hết thì cũng giữ nguyên.
    pub(crate) fn on_site(self, site: &SiteAddresses) -> Locales {
        if !site.own_locales {
            return self;
        }
        let all = self.languages.list().iter();
        let served: Vec<String> = all.filter(|locale| site.serves(locale)).cloned().collect();
        if served.is_empty() {
            return self;
        }
        let own = canonical_locale(&site.default_locale);
        let default = if served.contains(&own) { own } else { self.default_locale().to_owned() };
        Languages::new(served, default).into()
    }

    pub(crate) fn default_locale(&self) -> &str {
        self.languages.default_locale()
    }

    /// Lỗi khi ngôn ngữ không nằm trong danh sách của khách.
    pub(crate) fn not_allowed(&self, locale: &str) -> Error {
        Error::bad_request(
            "menus.locale_not_allowed",
            "The language `{locale}` is not enabled here. Allowed languages: {allowed}.",
        )
        .with_param("locale", locale)
        .with_param("allowed", self.languages.list().join(", "))
    }
}

/// Cấu hình chung của chương trình, đọc một lần ở `Module::configure`.
#[derive(Debug, Clone)]
pub(crate) struct Config {
    server: Locales,
    /// Giây giữ menu công khai trong bộ nhớ (0 = tắt).
    pub(crate) public_cache_seconds: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config { server: Locales::default(), public_cache_seconds: 30 }
    }
}

impl Config {
    /// Đọc hai biến; sai thì khởi động báo nêu tên biến. Ngôn ngữ mặc định phải nằm trong danh sách.
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Config, Invalid> {
        let languages =
            Languages::read(reader, (&LOCALES, parse_list), (&DEFAULT_LOCALE, parse_one))?;
        let public_cache_seconds =
            reader.get_with(&PUBLIC_CACHE_SECONDS, |raw| match raw.trim().parse::<u32>() {
                Ok(seconds) if seconds <= MAX_SECONDS => Ok(seconds),
                _ => Err(format!("must be a whole number of seconds from 0 to {MAX_SECONDS}")),
            })?;
        Ok(Config { server: languages.into(), public_cache_seconds })
    }
}

/// Tra ngôn ngữ hiệu lực của một khách: cài đặt của khách, không có thì cấu hình chung.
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
}

/// Lúc lưu cài đặt: ngôn ngữ mặc định khách tự đặt phải nằm trong danh sách. Bộ lệch vì lý do khác (cấu hình của chương trình đổi) thì vẫn
/// chịu được lúc chạy ([`Languages::new`]).
#[autoxide_kernel::async_trait]
impl SettingGuard for Config {
    fn settings(&self) -> Vec<&'static str> {
        tenant_settings().iter().map(TenantSetting::name).collect()
    }

    async fn check(
        &self,
        _: &TenantTx,
        tenant: &TenantContext,
        proposed: &ProposedSetting<'_>,
    ) -> Result<(), Error> {
        let (before, after) = modules_common::settings::around(proposed, &tenant_settings());
        let server = &self.server.languages;
        let unlisted = TENANT_LANGUAGES.unlisted_default(after.as_ref(), tenant, server).await?;
        let known = TENANT_LANGUAGES.unlisted_default(before.as_ref(), tenant, server).await?;
        match unlisted.filter(|locale| known.as_ref() != Some(locale)) {
            Some(locale) => Err(Error::validation(vec![
                FieldError::new(
                    "value",
                    "one_of",
                    "the default language `{locale}` must be one of the languages: change the other of the settings \
                     `menus.locales` and `menus.default_locale` first",
                )
                .with_param("locale", locale),
            ])),
            None => Ok(()),
        }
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
            ("APP_MENUS_LOCALES", " en , vi,en,zh-Hant"),
            ("APP_MENUS_DEFAULT_LOCALE", "en"),
        ])
        .unwrap();
        assert_eq!(config.server.languages.list(), ["en", "vi", "zh-Hant"]);
        assert_eq!(config.server.default_locale(), "en");
    }

    #[test]
    fn cau_hinh_sai_bao_dung_ten_bien() {
        let wrong_list = read(&[("APP_MENUS_LOCALES", "vi,Tiếng Việt")]).unwrap_err();
        assert!(wrong_list.contains("APP_MENUS_LOCALES"), "{wrong_list}");
        let empty_item = read(&[("APP_MENUS_LOCALES", "vi,,en")]).unwrap_err();
        assert!(empty_item.contains("APP_MENUS_LOCALES"), "{empty_item}");
        let outside = read(&[("APP_MENUS_DEFAULT_LOCALE", "fr")]).unwrap_err();
        assert!(outside.contains("APP_MENUS_DEFAULT_LOCALE"), "{outside}");
    }

    #[test]
    fn cau_hinh_duoc_chuan_hoa() {
        let config = read(&[
            ("APP_MENUS_LOCALES", "VI, en-us, en-US"),
            ("APP_MENUS_DEFAULT_LOCALE", "EN-us"),
        ])
        .unwrap();
        assert_eq!(config.server.languages.list(), ["vi", "en-US"]);
        assert_eq!(config.server.default_locale(), "en-US");
    }

    #[test]
    fn ngon_ngu_ngoai_danh_sach_roi_ve_mac_dinh() {
        let locales = Locales::default();
        assert_eq!(locales.candidates("en-us"), ["vi"]);
        assert_eq!(locales.candidates("fr"), ["vi"]);
        assert_eq!(locales.candidates("EN"), ["en", "vi"]);
        assert_eq!(locales.candidates("vi"), ["vi"]);
    }

    #[test]
    fn ngon_ngu_cua_website() {
        let own = |default: &str, hidden: &[&str]| {
            let mut site = SiteAddresses::default();
            site.own_locales = true;
            site.default_locale = default.to_owned();
            site.hidden_locales = hidden.iter().map(|one| (*one).to_owned()).collect();
            let all = ["vi", "en", "ja"].map(str::to_owned).to_vec();
            Locales::from(Languages::new(all, "vi".to_owned())).on_site(&site)
        };
        let english = own("en", &["vi"]);
        assert_eq!((english.default_locale(), english.languages.list().len()), ("en", 2));
        assert_eq!(english.candidates("vi"), ["en"], "website không phục vụ: như thiếu menu");
        assert_eq!(own("vi", &["ja"]).candidates("en"), ["en", "vi"]);
        // Ngôn ngữ mặc định của website không có trong `menus.locales`, hay bỏ hết: không để menu mất trắng.
        assert_eq!(own("fr", &["vi"]).default_locale(), "en");
        assert_eq!(own("fr", &["vi", "en", "ja"]).default_locale(), "vi");
    }
}
