//! Công tắc bật / tắt từng phần theo khách (cài đặt theo khách của core, sửa ở `PUT /api/v1/kernel/settings/{name}`) và
//! endpoint công khai cho website biết phần nào đang bật.
//!
//! Bình luận TẮT sẵn: mở nơi cho người đọc đăng bài và trao đổi với nhau kéo theo nghĩa vụ pháp lý của chủ website
//! (xác thực tài khoản, gỡ nội dung vi phạm trong 24 giờ — `docs/DECISIONS.md`, mục `engage`), nên khách phải tự bật.

use std::sync::Arc;

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{PublicCache, Schema, State, endpoint};
use autoxide_kernel::module::{Manifest, StartContext};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{TenantContext, TenantSetting, TenantSettings, parsed_setting};
use serde::{Deserialize, Serialize};

/// Một phần của module có thể bật / tắt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Forms,
    Newsletter,
    Comments,
}

const FORMS_ENABLED: TenantSetting = TenantSetting::new(
    "engage.forms_enabled",
    "`true` or `false`: whether visitors of this website can send forms. When unset, `true`.",
)
.checked(check_switch);

const NEWSLETTER_ENABLED: TenantSetting = TenantSetting::new(
    "engage.newsletter_enabled",
    "`true` or `false`: whether visitors of this website can subscribe to newsletters. Confirming and \
     unsubscribing always work. When unset, `true`.",
)
.checked(check_switch);

const COMMENTS_ENABLED: TenantSetting = TenantSetting::new(
    "engage.comments_enabled",
    "`true` or `false`: whether readers of this website can write comments. When unset, `false`: turning it on makes you \
     responsible for verifying commenters and taking illegal comments down in time (Law 116/2025/QH15, Article 25; \
     Decree 333/2026/ND-CP, Article 16).",
)
.checked(check_switch);

impl Part {
    const fn setting(self) -> &'static TenantSetting {
        match self {
            Part::Forms => &FORMS_ENABLED,
            Part::Newsletter => &NEWSLETTER_ENABLED,
            Part::Comments => &COMMENTS_ENABLED,
        }
    }

    const fn on_by_default(self) -> bool {
        !matches!(self, Part::Comments)
    }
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

pub(crate) fn declare(manifest: Manifest) -> Manifest {
    manifest.tenant_settings([FORMS_ENABLED, NEWSLETTER_ENABLED, COMMENTS_ENABLED])
}

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    let switches = Arc::new(Switches::new(context.require::<dyn TenantSettings>().ok()));
    context.routes(routes![public_features].with_state(switches))
}

/// Đọc công tắc. Cài đặt theo khách do kernel công bố; thiếu (chương trình rút gọn) thì dùng mặc định.
pub(crate) struct Switches {
    settings: Option<Arc<dyn TenantSettings>>,
}

impl Switches {
    pub(crate) fn new(settings: Option<Arc<dyn TenantSettings>>) -> Self {
        Switches { settings }
    }

    pub(crate) async fn is_on(&self, tenant: &TenantContext, part: Part) -> Result<bool, Error> {
        let Some(settings) = &self.settings else { return Ok(part.on_by_default()) };
        // Giá trị sai dạng (ghi trước khi có bước kiểm): core ghi log và coi như chưa đặt.
        let set = parsed_setting(settings.as_ref(), tenant, part.setting(), switch_value).await?;
        Ok(set.unwrap_or(part.on_by_default()))
    }
}

/// Which parts of the module the website offers now.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct FeaturesResponse {
    /// Visitors can send forms.
    #[schema(example = true)]
    forms: bool,
    /// Visitors can subscribe to newsletters.
    #[schema(example = true)]
    newsletter: bool,
    /// Readers can write comments.
    #[schema(example = false)]
    comments: bool,
}

/// See which parts the website offers
///
/// For the website: show the form, newsletter and comment boxes only when they are on. No sign-in needed.
#[endpoint(
    get,
    path = "/public/features",
    public,
    responses(
        (status = 200, description = "What is on for this website", body = Data<FeaturesResponse>),
        (status = 304, description = "Not changed since the `ETag` sent in `If-None-Match`"),
        (status = 404, description = "The website is not known", body = Problem),
    )
)]
async fn public_features(
    State(switches): State<Arc<Switches>>,
    tenant: TenantContext,
) -> Result<PublicCache<Data<FeaturesResponse>>, Error> {
    Ok(PublicCache::revalidate(Data {
        data: FeaturesResponse {
            forms: switches.is_on(&tenant, Part::Forms).await?,
            newsletter: switches.is_on(&tenant, Part::Newsletter).await?,
            comments: switches.is_on(&tenant, Part::Comments).await?,
        },
    }))
}
