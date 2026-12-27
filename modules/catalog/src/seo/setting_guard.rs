//! Kiểm ngôn ngữ và tiền tố địa chỉ lúc lưu cài đặt (`SettingGuard` của core), như `content/src/setting_guard.rs`: từ chối (không lưu gì) khi lệnh
//! làm một website có hai tiền tố trùng nhau, trùng một ngôn ngữ, đụng địa chỉ hay một trang đang đăng của `content`, hay ngôn ngữ mặc định ra
//! ngoài danh sách. Chỉ từ chối điều lệnh này làm hỏng. Bộ sai vì lý do khác vẫn phải chịu được lúc chạy (`addresses.rs`, `Layers::settle`).

use std::sync::Weak;

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{ProposedSetting, SettingGuard, TenantContext, TenantSetting};
use content::api::Content;

use super::addresses_http::problem_error;
use super::prefixes;
use crate::addresses;
use crate::config::{self, Shop, Shops};

pub(super) struct Guard {
    pub server: Shop,
    /// `Weak`: dịch vụ cài đặt của core giữ guard này, `content` giữ dịch vụ cài đặt. Giữ ngược lại bằng `Arc` thì cả ba, và mọi kết nối database của chúng, không bao giờ được giải phóng.
    pub content: Weak<dyn Content>,
}

/// Mọi cài đặt quyết định ngôn ngữ và địa chỉ của hàng hoá.
fn own() -> Vec<TenantSetting> {
    let mut own = vec![config::TENANT_LOCALES, config::TENANT_DEFAULT_LOCALE];
    own.extend(addresses::tenant_settings());
    own
}

#[autoxide_kernel::async_trait]
impl SettingGuard for Guard {
    fn settings(&self) -> Vec<&'static str> {
        own().iter().map(TenantSetting::name).collect()
    }

    async fn check(
        &self,
        _: &TenantTx,
        tenant: &TenantContext,
        proposed: &ProposedSetting<'_>,
    ) -> Result<(), Error> {
        let (before, after) = modules_common::settings::around(proposed, &own());
        let before = Shops::new(self.server.clone(), Some(before));
        let after = Shops::new(self.server.clone(), Some(after));
        if let Some(locale) = after.unlisted_default(tenant).await?
            && before.unlisted_default(tenant).await?.as_ref() != Some(&locale)
        {
            return Err(Error::validation(vec![
                FieldError::new(
                    "value",
                    "one_of",
                    "the default language `{locale}` must be one of the languages: change the other of the settings \
                     `catalog.locales` and `catalog.default_locale` first",
                )
                .with_param("locale", locale),
            ]));
        }
        let after = self.problems(tenant, &after).await?;
        if after.is_empty() {
            return Ok(());
        }
        let before = self.problems(tenant, &before).await?;
        modules_common::settings::introduced(&before, after).map_or(Ok(()), Err)
    }
}

impl Guard {
    /// Chỗ sai của bộ cài đặt mà `shops` đọc, ở cả khách và ở từng website.
    async fn problems(&self, tenant: &TenantContext, shops: &Shops) -> Result<Vec<Error>, Error> {
        let content = self.content.upgrade();
        let content = content.ok_or_else(|| Error::internal("`content` has stopped"))?;
        let websites = prefixes::websites(shops, content.as_ref(), tenant).await?;
        let problems = websites.into_iter().filter_map(|(_, settled)| settled.problem);
        Ok(problems.map(|problem| problem_error(&problem)).collect())
    }
}
