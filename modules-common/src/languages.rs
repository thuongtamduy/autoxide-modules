//! Mã ngôn ngữ và cách một module khai ngôn ngữ: danh sách được dùng, ngôn ngữ mặc định. Hai tầng: biến môi trường của chương trình là
//! giá trị chung ([`Languages::read`]), cài đặt theo khách của core đè lên ([`TenantLanguages`]).
//!
//! Mỗi module tự khai tên cấu hình, số ngôn ngữ tối đa, cách viết mã ([`ListRule`]) và câu báo lỗi của mình.

use std::fmt;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};

const MAX_LENGTH: usize = 16;

/// Mã ngôn ngữ dạng BCP 47 đơn giản: `vi`, `en`, `en-US`, `zh-Hant`. Không phải luật của `autoxide_kernel::i18n::canonical_locale`
/// (hàm đó nhận cả `_`, và chặt hơn về phần sau ngôn ngữ).
pub fn is_locale(locale: &str) -> bool {
    let mut parts = locale.split('-');
    let primary_ok = parts.next().is_some_and(|part| {
        (2..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_lowercase())
    });
    primary_ok
        && locale.len() <= MAX_LENGTH
        && parts.all(|part| {
            (2..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// Đưa mã ngôn ngữ về dạng chuẩn BCP 47: ngôn ngữ chữ thường (`en`), chữ viết 4 chữ cái viết hoa chữ đầu (`Hant`),
/// vùng 2 chữ cái viết hoa (`US`), còn lại chữ thường. `en-us`, `EN-US` → `en-US`. Không kiểm hợp lệ: mã sai vẫn sai
/// (để [`is_locale`] từ chối).
pub fn canonical(locale: &str) -> String {
    locale
        .trim()
        .split('-')
        .enumerate()
        .map(|(index, part)| {
            let alpha = part.bytes().all(|b| b.is_ascii_alphabetic());
            match (index, part.len(), alpha) {
                (0, ..) => part.to_ascii_lowercase(),
                (_, 4, true) => {
                    let lower = part.to_ascii_lowercase();
                    let (head, tail) = lower.split_at(1);
                    format!("{}{tail}", head.to_ascii_uppercase())
                }
                (_, 2, true) => part.to_ascii_uppercase(),
                _ => part.to_ascii_lowercase(),
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// Cách một module đọc mã ngôn ngữ trong cấu hình.
#[derive(Debug, Clone, Copy)]
pub struct ListRule {
    canonical: bool,
    max: usize,
}

impl ListRule {
    /// Mã được đưa về dạng chuẩn ([`canonical`]) trước khi kiểm; tối đa `max` ngôn ngữ.
    pub const fn canonical(max: usize) -> Self {
        ListRule { canonical: true, max }
    }

    /// Mã giữ đúng cách viết của người đặt: `en-us` và `en-US` là hai mã, `EN` là sai.
    pub const fn as_written(max: usize) -> Self {
        ListRule { canonical: false, max }
    }

    fn spelled(self, raw: &str) -> String {
        if self.canonical { canonical(raw) } else { raw.trim().to_owned() }
    }

    /// Danh sách `vi, en` → `["vi", "en"]`: bỏ khoảng trắng và mục trùng, giữ thứ tự.
    pub fn list(self, raw: &str) -> Result<Vec<String>, ListProblem> {
        let mut locales: Vec<String> = Vec::new();
        for part in raw.split(',').map(|part| self.spelled(part)) {
            if !is_locale(&part) {
                return Err(ListProblem::NotALocale);
            }
            if !locales.contains(&part) {
                locales.push(part);
            }
        }
        if locales.len() > self.max {
            return Err(ListProblem::TooMany { max: self.max });
        }
        Ok(locales)
    }

    /// Một mã ngôn ngữ; sai dạng thì `None`.
    pub fn one(self, raw: &str) -> Option<String> {
        Some(self.spelled(raw)).filter(|locale| is_locale(locale))
    }
}

/// Danh sách ngôn ngữ sai ở đâu. `Display` là câu cho người vận hành, dùng khi biến môi trường sai (câu đó không dịch); câu cho client là
/// `FieldError` của module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListProblem {
    NotALocale,
    TooMany { max: usize },
}

impl fmt::Display for ListProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListProblem::NotALocale => {
                f.write_str("must be language codes such as `vi` or `en-US`, separated by commas")
            }
            ListProblem::TooMany { max } => write!(
                f,
                "must be at most {max} language codes such as `vi` or `en-US`, separated by commas"
            ),
        }
    }
}

/// Ngôn ngữ được dùng và ngôn ngữ mặc định.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Languages {
    allowed: Vec<String>,
    default: String,
}

/// Tiếng Việt và tiếng Anh, mặc định tiếng Việt.
impl Default for Languages {
    fn default() -> Self {
        Languages::new(vec!["vi".to_owned(), "en".to_owned()], "vi".to_owned())
    }
}

impl Languages {
    /// `default` không nằm trong `allowed` thì lấy ngôn ngữ đầu danh sách: một khách đặt lệch hai cài đặt không làm
    /// hỏng việc của họ. `allowed` rỗng không xảy ra ([`ListRule::list`] luôn trả ít nhất một mục).
    pub fn new(allowed: Vec<String>, default: String) -> Self {
        let default = if allowed.contains(&default) {
            default
        } else {
            allowed.first().cloned().unwrap_or(default)
        };
        Languages { allowed, default }
    }

    /// Đọc hai biến môi trường, `list` trước; sai thì khởi động báo nêu tên biến. Ngôn ngữ mặc định phải nằm trong danh sách.
    pub fn read(
        reader: &mut ConfigReader<'_>,
        (list, parse_list): (&Setting, impl FnOnce(&str) -> Result<Vec<String>, String>),
        (default, parse_default): (&Setting, impl FnOnce(&str) -> Result<String, String>),
    ) -> Result<Self, Invalid> {
        let allowed = reader.get_with(list, parse_list)?;
        let default = reader.get_with(default, |raw| {
            let locale = parse_default(raw)?;
            if allowed.contains(&locale) {
                Ok(locale)
            } else {
                Err(format!("must be one of {} ({})", list.name, allowed.join(", ")))
            }
        })?;
        Ok(Languages { allowed, default })
    }

    pub fn allows(&self, locale: &str) -> bool {
        self.allowed.iter().any(|allowed| allowed == locale)
    }

    pub fn list(&self) -> &[String] {
        &self.allowed
    }

    pub fn default_locale(&self) -> &str {
        &self.default
    }

    /// (danh sách, ngôn ngữ mặc định).
    pub fn into_parts(self) -> (Vec<String>, String) {
        (self.allowed, self.default)
    }
}

/// Hai cài đặt theo khách của một module, kèm hàm đọc của chúng (cùng hàm mà `TenantSetting::checked` dùng lúc lưu).
pub struct TenantLanguages {
    pub list: TenantSetting,
    pub parse_list: fn(&str) -> Result<Vec<String>, FieldError>,
    pub default: TenantSetting,
    pub parse_default: fn(&str) -> Result<String, FieldError>,
}

impl TenantLanguages {
    /// Ngôn ngữ hiệu lực của khách; phần khách không đặt thì theo `server`. Core giữ cache cài đặt theo khách nên không thêm truy
    /// vấn mỗi request.
    pub async fn of(
        &self,
        settings: &dyn TenantSettings,
        tenant: &TenantContext,
        server: &Languages,
    ) -> Result<Languages, Error> {
        let allowed = parsed_setting(settings, tenant, &self.list, self.parse_list).await?;
        let default = parsed_setting(settings, tenant, &self.default, self.parse_default).await?;
        Ok(Languages::new(
            allowed.unwrap_or_else(|| server.allowed.clone()),
            default.unwrap_or_else(|| server.default.clone()),
        ))
    }

    /// Ngôn ngữ mặc định khách tự đặt mà không nằm trong danh sách đang dùng. Lúc chạy thì nó bị bỏ qua ([`Languages::new`]); lúc lưu cài đặt
    /// thì module từ chối.
    pub async fn unlisted_default(
        &self,
        settings: &dyn TenantSettings,
        tenant: &TenantContext,
        server: &Languages,
    ) -> Result<Option<String>, Error> {
        let default = parsed_setting(settings, tenant, &self.default, self.parse_default).await?;
        let languages = self.of(settings, tenant, server).await?;
        Ok(default.filter(|locale| !languages.allows(locale)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuan_hoa_ma_ngon_ngu() {
        assert_eq!(canonical("en-us"), "en-US");
        assert_eq!(canonical(" EN-US "), "en-US");
        assert_eq!(canonical("zh-hant-tw"), "zh-Hant-TW");
        assert_eq!(canonical("VI"), "vi");
        // Mã sai vẫn sai.
        assert!(!is_locale(&canonical("Tiếng Việt")));
    }

    #[test]
    fn ma_hop_le() {
        for good in ["vi", "en", "en-US", "en-us", "zh-Hant", "zh-Hant-TW", "es-419", "fil"] {
            assert!(is_locale(good), "{good}");
        }
        for bad in ["", "v", "VI", "viet", "en_US", "en-", "en-U", "en--US", "zh-Hant-TW-abcdefgh"]
        {
            assert!(!is_locale(bad), "{bad}");
        }
    }

    #[test]
    fn hai_cach_doc_danh_sach() {
        let raw = " en-us , vi,en-US,vi";
        assert_eq!(ListRule::canonical(2).list(raw).unwrap(), ["en-US", "vi"]);
        assert_eq!(ListRule::as_written(3).list(raw).unwrap(), ["en-us", "vi", "en-US"]);
        assert_eq!(ListRule::as_written(2).list(raw), Err(ListProblem::TooMany { max: 2 }));
        assert_eq!(ListRule::canonical(5).list("vi,,en"), Err(ListProblem::NotALocale));
        assert_eq!(
            ListProblem::TooMany { max: 50 }.to_string(),
            "must be at most 50 language codes such as `vi` or `en-US`, separated by commas"
        );
        assert_eq!(
            ListProblem::NotALocale.to_string(),
            "must be language codes such as `vi` or `en-US`, separated by commas"
        );
        assert_eq!(ListRule::canonical(5).one(" EN "), Some("en".to_owned()));
        assert_eq!(ListRule::as_written(5).one("EN"), None);
    }

    #[test]
    fn mac_dinh_lech_danh_sach_thi_lay_ngon_ngu_dau() {
        let languages = Languages::new(vec!["en".to_owned()], "vi".to_owned());
        assert_eq!(languages.default_locale(), "en");
    }
}
