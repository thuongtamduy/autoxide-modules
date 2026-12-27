//! Service của module: MỌI luật nằm ở các khối `impl` của [`ShippingService`], mỗi file một việc. REST, tool MCP, job và trait cho module khác gọi chung.
//!
//! Thứ tự khoá trong mọi transaction ghi: kiện → cây tổ chức (kiểm quyền để ghi) → tiền thu hộ → cập nhật. Không transaction nào gọi module khác hay gọi hãng.

use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::public_url::PublicUrl;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory};
use autoxide_kernel::time::{Date, Duration, TimeZone, Timestamp};
use autoxide_kernel::unstable::entitlement::EntitlementsHandle;
use catalog::api::Catalog;
use content::api::{Content, SiteChoice, SiteScope};
use modules_common::{caller, scope};
use orders::api::Orders;
use uuid::Uuid;

use crate::carriers::Carriers;
use crate::errors::site_not_found;
use crate::permissions::SHIPPING_READ;

/// Ngoài phạm vi đọc thì 404, đọc được mà không làm được thì 403.
pub(crate) const UNIT: scope::Unit = scope::Unit::read_with(&SHIPPING_READ);

pub(crate) struct ShippingService {
    pub(crate) catalog: Arc<dyn Catalog>,
    pub(crate) content: Arc<dyn Content>,
    pub(crate) orders: Arc<dyn Orders>,
    pub(crate) addresses: Arc<dyn AdministrativeUnits>,
    pub(crate) outbox: Outbox,
    pub(crate) jobs: JobQueue,
    pub(crate) reads: SensitiveReads,
    pub(crate) secret: Arc<SecretKey>,
    pub(crate) directory: TenantDirectory,
    pub(crate) public_url: PublicUrl,
    pub(crate) carriers: Carriers,
    /// Gói của khách có module này không.
    pub(crate) plans: EntitlementsHandle,
}

impl ShippingService {
    /// Khách `tenant` còn dùng module này không. Phần cắm vào `orders` không đi qua route của module nên core không chặn hộ: gói mất `shipping` thì cửa hàng không mở được trang nào để sửa phí
    /// hay tắt cách giao, nên đơn mới quay về bảng phí ở `orders` mà họ còn sửa được.
    pub(crate) async fn serves(&self, tenant: &TenantContext) -> Result<bool, Error> {
        self.plans.module_enabled(tenant.id(), "shipping").await
    }
}

/// Bên đang làm, để ghi vào kiện, lịch sử và event.
#[derive(Debug, Clone)]
pub(crate) struct Who {
    pub actor: Actor,
    pub user_id: Option<Uuid>,
    pub kind: String,
}

/// Loại "người làm" riêng của module, bên cạnh các loại của core: hãng vận chuyển báo.
pub(crate) const CARRIER: &str = "carrier";

impl Who {
    pub(crate) fn staff(principal: &Principal) -> Self {
        Who {
            actor: Actor::from(principal),
            user_id: Some(principal.user_id()),
            kind: caller::kind(principal).as_str().to_owned(),
        }
    }

    pub(crate) fn system() -> Self {
        Who { actor: Actor::system(), user_id: None, kind: "system".to_owned() }
    }

    /// Người (hay hãng) đã ra một lệnh mà bây giờ job mới làm.
    pub(crate) fn recorded(user_id: Option<Uuid>, kind: &str) -> Self {
        let actor = user_id.map_or_else(Actor::system, Actor::user);
        Who { actor, user_id, kind: kind.to_owned() }
    }
}

/// Phiên bản kế tiếp của một dòng: luôn lớn hơn bản trước, kể cả khi đồng hồ đứng yên hay lùi.
pub(crate) fn next_version(before: Timestamp) -> Timestamp {
    let now = Timestamp::now();
    if now > before { now } else { before + Duration::from_micros(1) }
}

/// Database giữ tới micro giây: cắt trước khi so hay ghi, để cùng một thời điểm vẫn là cùng một thời điểm.
pub(crate) fn micros(at: Timestamp) -> Timestamp {
    Timestamp::from_unix_micros(at.as_unix_micros()).unwrap_or(at)
}

/// Ngày ở Việt Nam (UTC+7 quanh năm) của một thời điểm.
pub(crate) fn day_of(at: Timestamp) -> Date {
    TimeZone::fixed(7 * 3600).map_or_else(|| at.date_utc(), |zone| at.date_in(&zone))
}

impl ShippingService {
    /// Nút bán của một website.
    pub(crate) async fn unit_of_site(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
    ) -> Result<Uuid, Error> {
        match self.content.site(tenant, site).await? {
            SiteScope::Tenant(_) => Ok(scope::root(tenant)),
            SiteScope::Units(site) => Ok(site.org_id),
            SiteScope::Unknown => Err(site_not_found()),
        }
    }
}
