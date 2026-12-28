//! Cài đặt theo khách: trường nào của hồ sơ và của hội viên được thu.
//!
//! Số giấy tờ của hội viên BẬT sẵn: luật kể nó trong những gì thẻ khách hàng phải có.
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

const IDENTITY_NUMBER: TenantSetting = TenantSetting::new(
    "customers.collect_identity_number",
    "`true` or `false`: whether people who join the loyalty programme must give the number of their identity paper. When unset, `true`: Decree \
     81/2018/ND-CP, Article 14, clause 2, puts it among what a loyalty card must show and keep. It is stored encrypted. Turn it off only when \
     your programme is not one of that Article: Law 91/2025/QH15, Article 3, then lets you keep only what you need. Numbers already given \
     stay until their owner leaves the programme.",
)
.checked(check_switch);

pub(crate) fn all() -> [TenantSetting; 3] {
    [BIRTH_DATE, GENDER, IDENTITY_NUMBER]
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
            birth_date: self.is_on(tenant, &BIRTH_DATE, false).await?,
            gender: self.is_on(tenant, &GENDER, false).await?,
        })
    }

    /// Người tham gia chương trình phải đưa số giấy tờ tuỳ thân không.
    pub(crate) async fn identity_number(&self, tenant: &TenantContext) -> Result<bool, Error> {
        self.is_on(tenant, &IDENTITY_NUMBER, true).await
    }

    async fn is_on(
        &self,
        tenant: &TenantContext,
        setting: &'static TenantSetting,
        unset: bool,
    ) -> Result<bool, Error> {
        let Some(settings) = &self.0 else { return Ok(unset) };
        Ok(parsed_setting(settings.as_ref(), tenant, setting, switch_value).await?.unwrap_or(unset))
    }
}
