//! Service của module: MỌI luật nằm ở các khối `impl` của [`OrderService`], mỗi file một việc. REST, tool MCP, job và trait cho module khác gọi chung.
//!
//! Thứ tự khoá trong mọi transaction ghi, để hai lệnh không chờ nhau vòng tròn: đơn → cây tổ chức (kiểm quyền để ghi) → yêu cầu trả hàng, thanh toán
//! → giỏ → bộ đếm số đơn. Không transaction nào gọi module khác: `catalog`, `customers`, `inventory` có transaction của riêng chúng.

use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::time::{Duration, Timestamp};
use catalog::api::Catalog;
use content::api::Content;
use customers::api::{Customers, Loyalty};
use inventory::api::Inventory;
use modules_common::{caller, scope};
use uuid::Uuid;

use crate::entity::{Order, status};
use crate::errors::order_not_found;
use crate::permissions::ORDERS_READ;
use crate::plugs::Plugs;

/// Ngoài phạm vi đọc thì 404, đọc được mà không làm được thì 403.
pub(crate) const UNIT: scope::Unit = scope::Unit::read_with(&ORDERS_READ);

pub(crate) struct OrderService {
    pub(crate) catalog: Arc<dyn Catalog>,
    pub(crate) content: Arc<dyn Content>,
    pub(crate) customers: Arc<dyn Customers>,
    /// Điểm thưởng và hạng, cũng của module `customers`.
    pub(crate) loyalty: Arc<dyn Loyalty>,
    pub(crate) inventory: Arc<dyn Inventory>,
    pub(crate) addresses: Arc<dyn AdministrativeUnits>,
    pub(crate) outbox: Outbox,
    pub(crate) jobs: JobQueue,
    pub(crate) reads: SensitiveReads,
    pub(crate) secret: Arc<SecretKey>,
    pub(crate) plugs: Plugs,
}

/// Bên đang làm, để ghi vào đơn, lịch sử và event.
#[derive(Debug, Clone)]
pub(crate) struct Who {
    pub actor: Actor,
    pub user_id: Option<Uuid>,
    pub kind: String,
}

/// Loại người làm riêng của module, bên cạnh các loại của core.
pub(crate) const BUYER: &str = "buyer";

impl Who {
    pub(crate) fn staff(principal: &Principal) -> Self {
        Who {
            actor: Actor::from(principal),
            user_id: Some(principal.user_id()),
            kind: caller::kind(principal).as_str().to_owned(),
        }
    }

    /// Người mua đang đăng nhập (`Some`), hay khách vãng lai.
    pub(crate) fn buyer(principal: Option<&Principal>) -> Self {
        Who {
            actor: principal.map_or_else(Actor::public, Actor::from),
            user_id: principal.map(Principal::user_id),
            kind: BUYER.to_owned(),
        }
    }

    pub(crate) fn system() -> Self {
        Who { actor: Actor::system(), user_id: None, kind: "system".to_owned() }
    }

    /// Module khác làm thay, với người làm mà nó nêu.
    pub(crate) fn module(actor: Actor) -> Self {
        let user_id = actor.user_id;
        Who { kind: actor.kind().chars().take(16).collect(), actor, user_id }
    }
}

/// Phiên bản kế tiếp của một dòng: luôn lớn hơn bản trước, kể cả khi đồng hồ đứng yên hay lùi.
pub(crate) fn next_version(before: Timestamp) -> Timestamp {
    let now = Timestamp::now();
    if now > before { now } else { before + Duration::from_micros(1) }
}

/// Đơn `id`, đã khoá. Đơn còn đang đặt thì coi như không có.
pub(crate) async fn lock_order(transaction: &TenantTx, id: Uuid) -> Result<Order, Error> {
    let find = transaction.find::<Order>().filter(Order::ID.eq(id));
    let order = find.for_update().one().await?.ok_or_else(order_not_found)?;
    if order.status == status::PLACING { Err(order_not_found()) } else { Ok(order) }
}

/// Ai được làm một lệnh trên đơn. Kiểm TRONG transaction, sau khi đã khoá đơn.
#[derive(Clone, Copy)]
pub(crate) enum Right<'a> {
    /// Nhân viên có quyền này ở nút của đơn.
    Staff(&'a Principal, &'a ScopedPermission),
    /// Người mua của chính đơn này: tài khoản.
    Account(Uuid),
    /// Khách vãng lai: băm của mã bí mật.
    Secret(&'a str),
    /// Job, module khác: bên gọi đã kiểm.
    System,
}

impl Right<'_> {
    pub(crate) async fn check(self, transaction: &TenantTx, order: &Order) -> Result<(), Error> {
        match self {
            Right::Staff(principal, permission) => {
                let hidden = order_not_found;
                UNIT.require_write_at(principal, transaction, permission, order.org_id, hidden)
                    .await
            }
            Right::Account(user) if order.user_id == Some(user) => Ok(()),
            Right::Secret(hash) if order.access_hash.as_deref() == Some(hash) => Ok(()),
            Right::System => Ok(()),
            _ => Err(order_not_found()),
        }
    }
}

/// Ghi mọi cột đổi được của một đơn đang khoá. Một chỗ duy nhất, nên không lệnh nào quên một cột; cột chép lúc đặt không có ở đây.
pub(crate) async fn save(transaction: &TenantTx, after: &Order) -> Result<(), Error> {
    let update = transaction.update::<Order>();
    let update = update
        .set(Order::STATUS, after.status.clone())
        .set(Order::PAYMENT_STATUS, after.payment_status.clone())
        .set(Order::DELIVERY_STATUS, after.delivery_status.clone())
        .set(Order::STOCK, after.stock.clone())
        .set(Order::HOLD_ATTEMPT, after.hold_attempt)
        .set(Order::STOCK_AT, after.stock_at)
        .set(Order::RECIPIENT_NAME, after.recipient_name.clone())
        .set(Order::RECIPIENT_PHONE, after.recipient_phone.clone())
        .set(Order::PROVINCE_CODE, after.province_code.clone())
        .set(Order::PROVINCE_NAME, after.province_name.clone())
        .set(Order::COMMUNE_CODE, after.commune_code.clone())
        .set(Order::COMMUNE_NAME, after.commune_name.clone())
        .set(Order::ADDRESS_LINE, after.address_line.clone())
        .set(Order::STAFF_NOTE, after.staff_note.clone())
        .set(Order::GOODS_MINOR, after.goods_minor)
        .set(Order::DISCOUNT_MINOR, after.discount_minor)
        .set(Order::SHIPPING_MINOR, after.shipping_minor)
        .set(Order::NET_MINOR, after.net_minor)
        .set(Order::TAX_MINOR, after.tax_minor)
        .set(Order::TOTAL_MINOR, after.total_minor)
        .set(Order::TAXED_ON, after.taxed_on)
        .set(Order::TAX_FINAL, after.tax_final)
        .set(Order::TAX_METHOD, after.tax_method.clone())
        .set(Order::PAID_MINOR, after.paid_minor)
        .set(Order::REFUNDED_MINOR, after.refunded_minor)
        .set(Order::REFUNDING_MINOR, after.refunding_minor)
        .set(Order::RETURNED_MINOR, after.returned_minor)
        .set(Order::REFUND_SINCE, after.refund_since)
        .set(Order::EXPIRES_AT, after.expires_at)
        .set(Order::CANCEL_REASON, after.cancel_reason.clone())
        .set(Order::CARRIER, after.carrier.clone())
        .set(Order::TRACKING_CODE, after.tracking_code.clone())
        .set(Order::CONFIRMED_AT, after.confirmed_at)
        .set(Order::SHIPPED_AT, after.shipped_at)
        .set(Order::LEFT_AT, after.left_at)
        .set(Order::ADDRESS_CHANGED_AT, after.address_changed_at)
        .set(Order::DELIVERED_AT, after.delivered_at)
        .set(Order::DELIVERY_RECORDED_AT, after.delivery_recorded_at)
        .set(Order::COMPLETED_AT, after.completed_at)
        .set(Order::CANCELLED_AT, after.cancelled_at)
        .set(Order::UPDATED_AT, after.updated_at);
    update.filter(Order::ID.eq(after.id)).exec().await.map(drop)
}
