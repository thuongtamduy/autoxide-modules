//! Cấu hình của module: ngôn ngữ và tiền tệ bán. Hai tầng như `content`: biến môi trường là giá trị chung, cài đặt theo khách
//! của core đè lên.

use std::ops::RangeInclusive;
use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};
use modules_common::languages::{Languages, ListRule, TenantLanguages};
pub(crate) use modules_common::languages::{canonical, is_locale};

use crate::addresses::{self, Layers, OwnPrefixes, Prefixes};

/// Tối đa 20 (`content`, `menus`: 50): mỗi mục sitemap có một link cho mỗi ngôn ngữ, 50 thì tệp thương hiệu vượt trần 50 MB của chuẩn
/// (`seo/sitemap.rs`, `PER_FILE`).
const LANGUAGES: ListRule = ListRule::canonical(20);

pub(crate) const LOCALES: Setting = Setting::new(
    "APP_CATALOG_LOCALES",
    "Languages the texts of products and categories may be written in: language codes (BCP 47) separated by commas, \
     e.g. `vi,en`. A tenant can set its own list in the tenant setting `catalog.locales`.",
)
.with_default("vi,en");

pub(crate) const DEFAULT_LOCALE: Setting = Setting::new(
    "APP_CATALOG_DEFAULT_LOCALE",
    "Language used where a text is missing in the language asked for (names of options); must be one of \
     `APP_CATALOG_LOCALES`. A tenant can set its own in the tenant setting `catalog.default_locale`.",
)
.with_default("vi");

pub(crate) const CURRENCY: Setting = Setting::new(
    "APP_CATALOG_CURRENCY",
    "Currency products are sold in: an ISO 4217 code. A tenant can set its own in the tenant setting \
     `catalog.currency`.",
)
.with_default("VND");

/// Tên gói luật mà `APP_CATALOG_LAW_PACK` nhận.
const LAW_VN: &str = "vn";

pub(crate) const LAW_PACK: Setting = Setting::new(
    "APP_CATALOG_LAW_PACK",
    "Rules of law a product must meet to be on sale: `vn` (Vietnam: labels, licences, prohibited goods, minimum ages) or \
     `none`. Every tenant of the server follows it, and none can turn it off; choose `none` only for a server that sells \
     nothing in Vietnam.",
)
.with_default(LAW_VN);

pub(crate) const RULES_GRACE_DAYS: Setting = Setting::new(
    "APP_CATALOG_RULES_GRACE_DAYS",
    "Days a product already on sale may stay on sale after the daily check first finds information missing that a rule \
     asks for (0 to 90). With 0 the check that finds it takes the product off sale. Prohibited goods and expired \
     documents never get such time.",
)
.with_default("0");

pub(crate) const RULES_NOTICE_DAYS: Setting = Setting::new(
    "APP_CATALOG_RULES_NOTICE_DAYS",
    "How many days ahead the daily check warns that a document expires or a new rule starts for a product on sale \
     (1 to 180).",
)
.with_default("30");

pub(crate) const TENANT_LOCALES: TenantSetting = TenantSetting::new(
    "catalog.locales",
    "Languages the texts of products and categories may be written in: language codes (BCP 47) separated by commas, \
     e.g. `vi,en`. When unset, the server's list is used.",
)
.checked(|raw| locales_value(raw).map(drop));

pub(crate) const TENANT_DEFAULT_LOCALE: TenantSetting = TenantSetting::new(
    "catalog.default_locale",
    "Language used where a text is missing in the language asked for, e.g. `vi`. Must be one of the languages of the \
     catalog (`catalog.locales`). When unset, the server's value is used, or the first of them when that one is not among them.",
)
.checked(|raw| locale_value(raw).map(drop));

pub(crate) const TENANT_CURRENCY: TenantSetting = TenantSetting::new(
    "catalog.currency",
    "Currency products are sold in: an ISO 4217 code, e.g. `VND`. The website shows only prices in it, so set the \
     prices in the new currency before you change it. When unset, the server's value is used.",
)
.checked(|raw| currency_value(raw).map(drop));

pub(crate) fn tenant_settings() -> [TenantSetting; 3] {
    [TENANT_LOCALES, TENANT_DEFAULT_LOCALE, TENANT_CURRENCY]
}

fn locales_value(raw: &str) -> Result<Vec<String>, FieldError> {
    LANGUAGES.list(raw).map_err(|_| {
        FieldError::new(
            "value",
            "invalid",
            "must be at most 20 language codes such as `vi` or `en-US`, separated by commas",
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

fn currency_value(raw: &str) -> Result<Currency, FieldError> {
    Currency::parse(raw).map_err(|_| {
        FieldError::new("value", "invalid", "must be an ISO 4217 currency code such as `VND`")
    })
}

/// Ngôn ngữ và tiền tệ đang hiệu lực cho một khách.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shop {
    pub locales: Vec<String>,
    pub default_locale: String,
    pub currency: Currency,
    /// Tiền tố địa chỉ của chương trình; đang hiệu lực ở một website: `seo::prefixes`.
    pub prefixes: Prefixes,
    /// Gói luật Việt Nam đang bật (`rules/pack.rs`). Của cả chương trình: khách không tắt được.
    pub law: bool,
    /// Số ngày hàng ĐANG bán được bổ sung thông tin còn thiếu trước khi bị ngừng (0: ngừng ngay hôm thấy), và số ngày báo trước.
    pub grace_days: i64,
    pub notice_days: i64,
}

impl Shop {
    fn new(languages: Languages, currency: Currency) -> Self {
        let (locales, default_locale) = languages.into_parts();
        Shop {
            locales,
            default_locale,
            currency,
            prefixes: Prefixes::default(),
            law: true,
            grace_days: 0,
            notice_days: 30,
        }
    }

    pub(crate) fn allows(&self, locale: &str) -> bool {
        self.locales.iter().any(|allowed| allowed == locale)
    }

    pub(crate) fn not_allowed(&self, locale: &str) -> Error {
        Error::bad_request(
            "catalog.locale_not_allowed",
            "The language `{locale}` is not enabled here. Allowed languages: {allowed}.",
        )
        .with_param("locale", locale)
        .with_param("allowed", self.locales.join(", "))
    }
}

impl Default for Shop {
    fn default() -> Self {
        Shop::new(Languages::default(), Currency::VND)
    }
}

/// Đọc biến môi trường; sai thì khởi động báo nêu tên biến.
pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Shop, Invalid> {
    let words = |error: FieldError| error.message;
    let languages = Languages::read(
        reader,
        (&LOCALES, |raw| locales_value(raw).map_err(words)),
        (&DEFAULT_LOCALE, |raw| locale_value(raw).map_err(words)),
    )?;
    let currency = reader.get_with(&CURRENCY, |raw| currency_value(raw).map_err(words))?;
    let prefixes = Prefixes::read(reader, languages.list())?;
    let law = reader.get_with(&LAW_PACK, |raw| match raw {
        LAW_VN => Ok(true),
        "none" => Ok(false),
        _ => Err("must be `vn` or `none`".to_owned()),
    })?;
    let days = |raw: &str, range: RangeInclusive<i64>| {
        let days = raw.parse().ok().filter(|days| range.contains(days));
        days.ok_or_else(|| format!("must be {} to {}", range.start(), range.end()))
    };
    let grace_days = reader.get_with(&RULES_GRACE_DAYS, |raw| days(raw, 0..=90))?;
    let notice_days = reader.get_with(&RULES_NOTICE_DAYS, |raw| days(raw, 1..=180))?;
    let shop = Shop::new(languages, currency);
    Ok(Shop { prefixes, law, grace_days, notice_days, ..shop })
}

/// Tra cấu hình hiệu lực của khách. Core giữ cache cài đặt nên không thêm truy vấn mỗi request.
#[derive(Clone)]
pub(crate) struct Shops {
    server: Shop,
    settings: Option<Arc<dyn TenantSettings>>,
}

impl Shops {
    pub(crate) fn new(server: Shop, settings: Option<Arc<dyn TenantSettings>>) -> Self {
        Shops { server, settings }
    }

    pub(crate) async fn of(&self, tenant: &TenantContext) -> Result<Shop, Error> {
        let Some(settings) = self.settings.as_deref() else { return Ok(self.server.clone()) };
        let server =
            Languages::new(self.server.locales.clone(), self.server.default_locale.clone());
        let languages = TENANT_LANGUAGES.of(settings, tenant, &server).await?;
        let currency = parsed_setting(settings, tenant, &TENANT_CURRENCY, currency_value).await?;
        let shop = Shop::new(languages, currency.unwrap_or(self.server.currency));
        let Shop { law, grace_days, notice_days, .. } = self.server;
        Ok(Shop { law, grace_days, notice_days, ..shop })
    }

    /// Cấu hình chung của chương trình.
    pub(crate) fn server(&self) -> &Shop {
        &self.server
    }

    /// Ngôn ngữ mặc định khách tự đặt mà không nằm trong danh sách.
    pub(crate) async fn unlisted_default(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<String>, Error> {
        let Some(settings) = self.settings.as_deref() else { return Ok(None) };
        let server =
            Languages::new(self.server.locales.clone(), self.server.default_locale.clone());
        TENANT_LANGUAGES.unlisted_default(settings, tenant, &server).await
    }

    /// Các tầng tiền tố: cài đặt của website `site` (khoá trong `content.sites`), của khách, của chương trình. Bộ đang hiệu lực:
    /// `seo::prefixes`.
    pub(crate) async fn layers(
        &self,
        tenant: &TenantContext,
        site: Option<&str>,
    ) -> Result<Layers, Error> {
        let server = self.server.prefixes.clone();
        let Some(settings) = self.settings.as_deref() else {
            let locales = self.server.locales.clone();
            return Ok(Layers { server, tenant: OwnPrefixes::default(), site: None, locales });
        };
        let locales = self.of(tenant).await?.locales;
        let own = async |setting: &'static TenantSetting| {
            parsed_setting(settings, tenant, setting, addresses::prefix_value).await
        };
        let own = OwnPrefixes {
            product: own(&addresses::TENANT_PRODUCT_PREFIX).await?,
            category: own(&addresses::TENANT_CATEGORY_PREFIX).await?,
            brand: own(&addresses::TENANT_BRAND_PREFIX).await?,
            collection: own(&addresses::TENANT_COLLECTION_PREFIX).await?,
        };
        let mut layers = Layers { server, tenant: own, site: None, locales };
        let Some(site) = site else { return Ok(layers) };
        let sites =
            parsed_setting(settings, tenant, &addresses::TENANT_SITES, addresses::sites_value)
                .await?;
        layers.site = sites.unwrap_or_default().remove(site);
        Ok(layers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    fn shop(pairs: &[(&str, &str)]) -> Result<Shop, String> {
        let source = ConfigSource::from_pairs(pairs.to_vec());
        let mut reader = ConfigReader::new(&source);
        let shop = read(&mut reader);
        reader.finish(shop).map(|(shop, _)| shop).map_err(|error| error.to_string())
    }

    #[test]
    fn doc_cau_hinh() {
        assert_eq!(shop(&[]).unwrap(), Shop::default());
        let set = shop(&[
            ("APP_CATALOG_LOCALES", "EN-us, vi,vi"),
            ("APP_CATALOG_DEFAULT_LOCALE", "vi"),
            ("APP_CATALOG_CURRENCY", "usd"),
        ]);
        let set = set.unwrap();
        assert_eq!(set.locales, ["en-US", "vi"]);
        assert_eq!((set.default_locale.as_str(), set.currency), ("vi", Currency::USD));
        for (name, value) in [
            ("APP_CATALOG_LOCALES", "Tiếng Việt"),
            ("APP_CATALOG_DEFAULT_LOCALE", "fr"),
            ("APP_CATALOG_CURRENCY", "XYZ"),
        ] {
            let error = shop(&[(name, value)]).unwrap_err();
            assert!(error.contains(name), "{error}");
        }
    }
}
