//! Cài đặt theo khách của phần bản tin và các hạn theo luật (một chỗ, `docs/DECISIONS.md`, mục `engage`).

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::public_url::PublicUrl;
use autoxide_kernel::tenancy::{
    SiteLinks, TenantContext, TenantSetting, TenantSettings, parsed_setting,
};
use autoxide_kernel::time::Duration;

use super::rules::is_hidden;
use crate::email;

/// Link xác nhận sống bao lâu.
pub(crate) const CONFIRM_TTL: Duration = Duration::from_hours(168);
/// Thư xác nhận tối đa tới một hộp thư trong một ngày.
pub(crate) const CONFIRM_MAILS_PER_DAY: u32 = 3;
/// Số lần đăng ký từ một địa chỉ mạng trong một giờ.
pub(crate) const SUBSCRIBE_PER_NETWORK_PER_HOUR: u32 = 10;
/// Số lần đăng ký từ một API key (máy chủ website gửi hộ khách) trong một giờ.
pub(crate) const SUBSCRIBE_PER_CALLER_PER_HOUR: u32 = 60;
/// Đăng ký không ai xác nhận: xoá sau chừng này (Luật 91/2025/QH15 Điều 3 khoản 3: chỉ lưu trong thời gian phù hợp).
pub(crate) const UNCONFIRMED_KEPT: Duration = Duration::from_days(30);
/// Đăng ký gửi từ website mà job không xử lý được: xoá sau chừng này.
pub(crate) const REQUEST_KEPT: Duration = Duration::from_days(3);
/// Nhật ký đồng ý / từ chối giữ sau lần đổi cuối (NĐ 91/2020/NĐ-CP Điều 11 khoản 3, 7: ít nhất 01 năm; hiệu lực 01/10/2020).
pub(crate) const PROOF_KEPT_DAYS: u32 = 731;
pub(crate) const PROOF_KEPT: Duration = Duration::from_days(PROOF_KEPT_DAYS as i64);

/// Thư quảng cáo tối đa tới một địa chỉ trong 24 giờ, mọi danh sách cộng lại (NĐ 91/2020/NĐ-CP Điều 13 khoản 5; hiệu lực
/// 01/10/2020).
pub(crate) const ADS_PER_DAY: usize = 3;
/// Cửa sổ TRƯỢT của trần trên.
pub(crate) const ADS_WINDOW: Duration = Duration::from_hours(24);

/// Số ngắn nhất gọi được ở Việt Nam có 4 chữ số trở lên (tổng đài `1900…`, `18001…`, máy cố định).
const PHONE_DIGITS_MIN: usize = 4;

/// Chỗ của token trong link.
const TOKEN: &str = "{token}";

/// Trang xác nhận của website. `TenantSetting::link`: core chỉ nhận địa chỉ `https` trên tên miền của chính khách, nên người
/// sửa cài đặt không đưa được token của người đăng ký sang nơi khác.
pub(crate) const CONFIRM_LINK: TenantSetting = TenantSetting::link(
    "engage.link.newsletter_confirm",
    "Page of the website that confirms a newsletter subscription, with `{token}` where the token goes, e.g. \
     `https://shop.example/newsletter/confirm?token={token}`. The page sends the token to `POST \
     /api/v1/engage/public/newsletter/confirm` when the reader presses a button. Without it nobody can subscribe.",
    &[TOKEN],
);

pub(crate) const SENDER_NAME: TenantSetting = TenantSetting::new(
    "engage.newsletter_sender_name",
    "Name of the organization or person who sends the newsletters, as shown to the readers.",
)
.checked(check_line);

/// Trang lựa chọn của website: link huỷ ở chân mọi thư quảng cáo.
pub(crate) const PREFERENCES_LINK: TenantSetting = TenantSetting::link(
    "engage.link.newsletter_preferences",
    "Page of the website where a reader sees and stops the newsletters they receive, with `{token}` where the token goes. \
     Every newsletter links to it, so no campaign can be sent without it.",
    &[TOKEN],
);

pub(crate) const SENDER_PHONE: TenantSetting = TenantSetting::new(
    "engage.newsletter_sender_phone",
    "Phone number of the sender, printed in every newsletter: readers can call it to stop the newsletters (Decree \
     91/2020/ND-CP, Articles 19 and 20). Record their request with `POST /api/v1/engage/newsletter/refusals`.",
)
.checked(check_phone);

pub(crate) const SENDER_EMAIL: TenantSetting = TenantSetting::new(
    "engage.newsletter_sender_email",
    "Email address of the sender, printed in every newsletter: readers can write to it to stop the newsletters, and their \
     answers go there.",
)
.checked(check_email);

pub(crate) const SENDER_ADDRESS: TenantSetting = TenantSetting::new(
    "engage.newsletter_sender_address",
    "Postal address of the sender, printed in every newsletter.",
)
.checked(check_line);

pub(crate) const SENDER_WEBSITE: TenantSetting = TenantSetting::new(
    "engage.newsletter_sender_website",
    "Website of the sender, printed in every newsletter. When unset, the site of the preferences page.",
)
.checked(check_line);

pub(crate) const SENDER_SOCIAL: TenantSetting = TenantSetting::new(
    "engage.newsletter_sender_social",
    "Social network page of the sender, if any, printed in every newsletter.",
)
.checked(check_line);

pub(crate) const TEST_EMAILS: TenantSetting = TenantSetting::new(
    "engage.newsletter_test_emails",
    "Addresses of your own people that may receive test mails of a campaign, separated by commas, at most 20. The sender's \
     own address always may.",
)
.checked(check_emails);

/// Tên cấu hình của core mà nút huỷ một chạm cần, để nêu trong lỗi "còn thiếu".
const API_URL: &str = "AUTOXIDE_HTTP_PUBLIC_URL";

pub(crate) const PURPOSE: TenantSetting = TenantSetting::new(
    "engage.newsletter_purpose",
    "Key of the purpose in the `privacy` module that newsletters are sent for. When set, readers also agree to its privacy \
     notice when they subscribe, nobody gets a newsletter without that consent, and refusing every newsletter withdraws it. \
     People who subscribed before, or were imported, get nothing until they subscribe again, and lists cannot be imported. \
     When unset, the consent text of each list and the log of this module are the proof.",
)
.checked(check_purpose);

/// Nhịp trao thư quảng cáo cho module `mail`, mỗi khách. PHẢI thấp hơn mức gửi của `mail` (mặc định 60 thư / phút, 1.000 thư / giờ), đếm trong cửa sổ trượt:
/// thư vượt mức nằm chờ trong hàng đợi của `mail`, nơi module này không rút lại được — người vừa từ chối vẫn nhận thư hàng giờ sau, còn
/// tạm dừng và huỷ đợt thì vô tác dụng (NĐ 91/2020/NĐ-CP Điều 13 khoản 4: từ chối thì phải dừng ngay). Phần chừa lại cho thư khác.
pub(crate) const PER_MINUTE: Setting = Setting::new(
    "APP_ENGAGE_NEWSLETTER_PER_MINUTE",
    "Newsletters one tenant hands to the mail queue per minute, 0 to 1000000 (`0`: no limit). Keep it below \
     AUTOXIDE_MAIL_TENANT_PER_MINUTE: a mail that waits in the mail queue still goes out after its reader unsubscribed or the \
     campaign was paused.",
)
.with_default("40");

pub(crate) const PER_HOUR: Setting = Setting::new(
    "APP_ENGAGE_NEWSLETTER_PER_HOUR",
    "Newsletters one tenant hands to the mail queue per hour, 0 to 1000000 (`0`: no limit). Keep it below \
     AUTOXIDE_MAIL_TENANT_PER_HOUR, for the same reason as APP_ENGAGE_NEWSLETTER_PER_MINUTE.",
)
.with_default("800");

/// Mức đọc từ [`PER_MINUTE`], [`PER_HOUR`]; `0` là không giới hạn.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Pace {
    pub per_minute: u32,
    pub per_hour: u32,
}

impl Pace {
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let level = |raw: &str| parse_in_range(raw.trim(), 0, 1_000_000);
        Ok(Pace {
            per_minute: reader.get_with(&PER_MINUTE, level)?,
            per_hour: reader.get_with(&PER_HOUR, level)?,
        })
    }
}

fn is_local(host: &str) -> bool {
    host.strip_prefix("localhost").is_some_and(|port| port.is_empty() || port.starts_with(':'))
}

/// Địa chỉ công khai của API nếu dùng được trong header huỷ một chạm: RFC 8058 đòi `https`; `http` chỉ cho máy đang phát triển.
fn usable_api(url: &PublicUrl) -> Option<String> {
    let url = url.base().ok()?;
    let secure = url.starts_with("https://") || url.strip_prefix("http://").is_some_and(is_local);
    secure.then(|| url.to_owned())
}

fn purpose_value(raw: &str) -> Result<String, FieldError> {
    let value = raw.trim();
    let valid = (1..=100).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if valid {
        Ok(value.to_owned())
    } else {
        Err(FieldError::new("value", "format", "must be the key of a purpose, like `newsletter`"))
    }
}

fn check_purpose(raw: &str) -> Result<(), FieldError> {
    purpose_value(raw).map(drop)
}

fn email_value(raw: &str) -> Result<String, FieldError> {
    email::normalized(raw).ok_or_else(|| {
        FieldError::new("value", "email", "must be an email address like `name@example.com`")
    })
}

fn check_email(raw: &str) -> Result<(), FieldError> {
    email_value(raw).map(drop)
}

fn emails_value(raw: &str) -> Result<Vec<String>, FieldError> {
    let emails: Option<Vec<String>> = raw.split(',').map(email::normalized).collect();
    emails.filter(|emails| emails.len() <= 20).ok_or_else(|| {
        FieldError::new("value", "email", "must be at most 20 email addresses separated by commas")
    })
}

fn check_emails(raw: &str) -> Result<(), FieldError> {
    emails_value(raw).map(drop)
}

/// Mọi thứ luật bắt phải có trong thư quảng cáo, và địa chỉ của các cách từ chối.
#[derive(Debug, Clone)]
pub(crate) struct Sender {
    pub name: String,
    pub phone: String,
    pub email: String,
    pub address: String,
    pub website: String,
    pub social: Option<String>,
    /// Mẫu link trang lựa chọn, còn chỗ `{token}`.
    pub preferences_link: String,
    /// Địa chỉ gốc của API cho header huỷ một chạm.
    pub api_url: String,
}

fn line_value(raw: &str) -> Result<String, FieldError> {
    let value = raw.trim();
    let hidden = value.chars().any(|c| c.is_control() || is_hidden(c));
    let valid = (1..=200).contains(&value.chars().count()) && !hidden;
    if valid {
        Ok(value.to_owned())
    } else {
        Err(FieldError::new("value", "length", "must be 1 to 200 visible characters on one line"))
    }
}

/// Số điện thoại in trong thư là một cách từ chối luật bắt phải có: `-` hay `x` không gọi được.
fn phone_value(raw: &str) -> Result<String, FieldError> {
    let value = line_value(raw)?;
    if value.chars().filter(char::is_ascii_digit).count() < PHONE_DIGITS_MIN {
        return Err(FieldError::new("value", "phone", "must be a phone number readers can call"));
    }
    Ok(value)
}

fn check_phone(raw: &str) -> Result<(), FieldError> {
    phone_value(raw).map(drop)
}

fn check_line(raw: &str) -> Result<(), FieldError> {
    line_value(raw).map(drop)
}

pub(crate) fn all() -> Vec<TenantSetting> {
    vec![
        CONFIRM_LINK,
        PREFERENCES_LINK,
        SENDER_NAME,
        SENDER_PHONE,
        SENDER_EMAIL,
        SENDER_ADDRESS,
        SENDER_WEBSITE,
        SENDER_SOCIAL,
        TEST_EMAILS,
        PURPOSE,
    ]
}

/// Đọc cài đặt của một khách; core giữ bản nhớ nên đọc mỗi request không tốn truy vấn.
pub(crate) struct Settings {
    store: Arc<dyn TenantSettings>,
    /// Link tới trang của website. Kiểm lại tên miền của khách mỗi lần hỏi: khách mất tên miền thì link thôi dùng được, token của người
    /// đọc không sang website của người khác.
    links: SiteLinks,
    /// `AUTOXIDE_HTTP_PUBLIC_URL`, khi dùng được cho nút huỷ của hộp thư. Chung cho mọi khách: token nói là khách nào.
    api_url: Option<String>,
}

impl Settings {
    pub(crate) fn new(store: Arc<dyn TenantSettings>, links: SiteLinks, api: &PublicUrl) -> Self {
        Settings { store, links, api_url: usable_api(api) }
    }

    /// Thông tin người gửi, hay tên các cài đặt còn thiếu. Thiếu một mục là không được gửi, không phải cảnh báo.
    pub(crate) async fn sender(
        &self,
        tenant: &TenantContext,
    ) -> Result<Result<Sender, Vec<&'static str>>, Error> {
        let mut missing = Vec::new();
        let mut need = |name: &'static str, value: Option<String>| {
            if value.is_none() {
                missing.push(name);
            }
            value.unwrap_or_default()
        };
        let link = self.links.link(tenant, &PREFERENCES_LINK, None).await?;
        let preferences_link = need(PREFERENCES_LINK.name(), link);
        let name = need(SENDER_NAME.name(), self.line(tenant, &SENDER_NAME).await?);
        let address = need(SENDER_ADDRESS.name(), self.line(tenant, &SENDER_ADDRESS).await?);
        let store = self.store.as_ref();
        let phone = parsed_setting(store, tenant, &SENDER_PHONE, phone_value).await?;
        let phone = need(SENDER_PHONE.name(), phone);
        let email = parsed_setting(store, tenant, &SENDER_EMAIL, email_value).await?;
        let email = need(SENDER_EMAIL.name(), email);
        let api_url = need(API_URL, self.api_url.clone());
        let website = self.line(tenant, &SENDER_WEBSITE).await?;
        let social = self.line(tenant, &SENDER_SOCIAL).await?;
        if !missing.is_empty() {
            return Ok(Err(missing));
        }
        let website = website.unwrap_or_else(|| format!("https://{}", host_of(&preferences_link)));
        Ok(Ok(Sender { name, phone, email, address, website, social, preferences_link, api_url }))
    }

    /// Địa chỉ được nhận thư thử, ngoài địa chỉ của người gửi.
    pub(crate) async fn test_emails(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        let emails =
            parsed_setting(self.store.as_ref(), tenant, &TEST_EMAILS, emails_value).await?;
        Ok(emails.unwrap_or_default())
    }

    async fn line(
        &self,
        tenant: &TenantContext,
        setting: &TenantSetting,
    ) -> Result<Option<String>, Error> {
        parsed_setting(self.store.as_ref(), tenant, setting, line_value).await
    }

    /// Khoá mục đích trong module `privacy`; `None` khi khách không nối.
    pub(crate) async fn purpose(&self, tenant: &TenantContext) -> Result<Option<String>, Error> {
        parsed_setting(self.store.as_ref(), tenant, &PURPOSE, purpose_value).await
    }

    /// Mẫu link xác nhận, còn chỗ `{token}`; `None` khi khách chưa đặt, hay tên miền trong đó không còn là của khách.
    pub(crate) async fn confirm_link(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<String>, Error> {
        self.links.link(tenant, &CONFIRM_LINK, None).await
    }

    pub(crate) async fn sender_name(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<String>, Error> {
        self.line(tenant, &SENDER_NAME).await
    }
}

/// Link thật từ mẫu `template`.
pub(crate) fn with_token(template: &str, token: &str) -> String {
    template.replace(TOKEN, token)
}

/// Tên miền trong một mẫu link: tên gọi tạm của người gửi khi khách chưa đặt tên.
pub(crate) fn host_of(template: &str) -> &str {
    let rest = template.split_once("://").map_or(template, |(_, rest)| rest);
    rest.split(['/', '?', '#', ':']).next().unwrap_or(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_dien_thoai_goi_duoc() {
        for good in ["1900 0000", "+84 28 1234 5678", "(028) 1234"] {
            assert!(check_phone(good).is_ok(), "{good}");
        }
        for bad in ["-", "x", "gọi 1", "\u{200B}"] {
            assert!(check_phone(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn dia_chi_api_cho_nut_huy_phai_la_https() {
        for good in ["https://api.example.com", "http://localhost:3000", "http://localhost"] {
            let host = good.strip_prefix("http://");
            assert!(good.starts_with("https://") || host.is_some_and(is_local), "{good}");
        }
        for bad in ["localhost.example.com", "api.example.com"] {
            assert!(!is_local(bad), "{bad}");
        }
    }
}
