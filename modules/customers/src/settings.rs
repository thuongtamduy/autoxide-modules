//! Cài đặt theo khách: trường tuỳ chọn nào của hồ sơ được thu.
//!
//! Ngày sinh, giới tính TẮT sẵn: không cần để bán và giao hàng, nên thu chúng phải là lựa chọn của cửa hàng, sau khi thông báo cho người mua
//! và được họ đồng ý (căn cứ: `docs/DECISIONS.md`).

use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};

const BIRTH_DATE: TenantSetting = TenantSetting::new(
    "customers.collect_birth_date",
    "`true` or `false`: whether customers may have a birth date. When unset, `false`. Before you turn it on, tell customers \
     what you use it for and get their consent (Law 91/2025/QH15, Articles 3, 9 and 11): selling and delivering do not need it.",
)
.checked(check_switch);

const GENDER: TenantSetting = TenantSetting::new(
    "customers.collect_gender",
    "`true` or `false`: whether customers may have a gender. When unset, `false`. Before you turn it on, tell customers what \
     you use it for and get their consent (Law 91/2025/QH15, Articles 3, 9 and 11): selling and delivering do not need it.",
)
.checked(check_switch);

pub(crate) fn all() -> [TenantSetting; 2] {
    [BIRTH_DATE, GENDER]
}

fn switch_value(raw: &str) -> Result<bool, FieldError> {
    match raw.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(FieldError::new("value", "choice", "must be `true` or `false`")),
    }
}

fn check_switch(raw: &str) -> Result<(), FieldError> {
    switch_value(raw).map(drop)
}

/// Trường tuỳ chọn nào đang được thu.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Optional {
    pub birth_date: bool,
    pub gender: bool,
}

/// Đọc cài đặt. Cài đặt theo khách do kernel công bố; thiếu (chương trình rút gọn) thì coi như chưa đặt.
#[derive(Clone)]
pub(crate) struct Settings(pub(crate) Option<Arc<dyn TenantSettings>>);

impl Settings {
    pub(crate) async fn optional(&self, tenant: &TenantContext) -> Result<Optional, Error> {
        Ok(Optional {
            birth_date: self.is_on(tenant, &BIRTH_DATE).await?,
            gender: self.is_on(tenant, &GENDER).await?,
        })
    }

    async fn is_on(
        &self,
        tenant: &TenantContext,
        setting: &'static TenantSetting,
    ) -> Result<bool, Error> {
        let Some(settings) = &self.0 else { return Ok(false) };
        Ok(parsed_setting(settings.as_ref(), tenant, setting, switch_value).await?.unwrap_or(false))
    }
}
