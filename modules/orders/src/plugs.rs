//! Những thứ module khác cắm vào: cổng thanh toán (nhiều), phí giao (một), giảm giá (một). Module cắm khởi động SAU module này nên giữ bằng tay cầm mà core điền khi mọi module đã chạy.
//!
//! Hai cách hỏi, chọn theo việc:
//! - việc MỚI (xem giá, đặt hàng, mở một lần trả tiền): `…_for`, chỉ thấy module có trong gói của khách, nên khách không có module đó được đúng thứ một máy chủ không cài nó được;
//! - làm nốt việc đã bắt đầu (lượt dùng của đơn đang đặt, trả lại lượt, hoàn tiền đã thu): không hỏi gói, vì gói đổi giữa chừng không được làm hỏng đơn hay giữ tiền của người mua.

use std::sync::{Arc, Once};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Later, LaterContributions, StartContext};
use autoxide_kernel::tenancy::TenantContext;

use crate::api::{Discounts, Payments, ShippingRates};
use crate::entity::method;

pub(crate) struct Plugs {
    payments: LaterContributions<dyn Payments>,
    shipping: Later<dyn ShippingRates>,
    discounts: Later<dyn Discounts>,
    /// Đã ghi log các cổng không dùng được.
    told: Once,
}

type Named = (&'static str, Arc<dyn Payments>);

/// Tên cổng dùng được: đơn giữ nó làm cách trả tiền, nên không được là cách trả tiền có sẵn.
fn is_name(name: &str) -> bool {
    let named = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    let own = [method::COD, method::BANK_TRANSFER].contains(&name);
    !name.is_empty() && name.len() <= 32 && !own && name.chars().all(named)
}

/// Các cổng dùng được, mỗi tên một cổng, và các cổng không dùng được. Hai cổng cùng tên thì chỉ cổng cắm trước được dùng: đơn chỉ giữ tên, nên hỏi nhầm cổng là hoàn tiền nhầm chỗ.
fn sorted(all: Vec<Named>) -> (Vec<Arc<dyn Payments>>, Vec<Named>) {
    let mut kept: Vec<Arc<dyn Payments>> = Vec::new();
    let mut left = Vec::new();
    for (module, gateway) in all {
        let name = gateway.name();
        if !is_name(name) || kept.iter().any(|one| one.name() == name) {
            left.push((module, gateway));
        } else {
            kept.push(gateway);
        }
    }
    (kept, left)
}

impl Plugs {
    pub(crate) fn new(context: &mut StartContext<'_>) -> Self {
        Plugs {
            payments: context.later_contributions(),
            shipping: context.later(),
            discounts: context.later(),
            told: Once::new(),
        }
    }

    // Chỉ biết đủ các cổng sau khi mọi module đã khởi động, nên tên sai không chặn được lúc khởi động: ghi log, một lần.
    fn usable(&self) -> Result<Vec<Arc<dyn Payments>>, Error> {
        let (kept, left) = sorted(self.payments.all()?);
        if !left.is_empty() {
            self.told.call_once(|| {
                for (module, gateway) in &left {
                    let name = gateway.name();
                    tracing::error!(
                        module,
                        name,
                        "a payment gateway is not used: its name is taken or not a name"
                    );
                }
            });
        }
        Ok(kept)
    }

    /// Các cổng khách này trả tiền mới được.
    // Xét tên trên MỌI cổng trước rồi mới lọc theo gói: cổng nào mang tên đó không được đổi theo gói của khách.
    pub(crate) async fn gateways_for(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<Arc<dyn Payments>>, Error> {
        let planned = self.payments.for_tenant(tenant).await?;
        let mut all = self.usable()?;
        all.retain(|one| planned.iter().any(|(_, planned)| Arc::ptr_eq(one, planned)));
        Ok(all)
    }

    /// Cổng mang tên `name`, dù gói của khách nay không còn nó: để hoàn khoản đã thu qua nó.
    pub(crate) fn gateway(&self, name: &str) -> Result<Option<Arc<dyn Payments>>, Error> {
        Ok(self.usable()?.into_iter().find(|one| one.name() == name))
    }

    pub(crate) async fn shipping_for(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<Arc<dyn ShippingRates>>, Error> {
        self.shipping.for_tenant(tenant).await
    }

    /// Bên giảm giá cho một lần tính. Hỏi MỘT lần rồi dùng cho cả tiền hàng lẫn phí giao: gói đổi giữa hai bước không được làm đơn thành với nửa số khuyến mại.
    pub(crate) async fn discounts_for(
        &self,
        tenant: &TenantContext,
    ) -> Result<Option<Arc<dyn Discounts>>, Error> {
        self.discounts.for_tenant(tenant).await
    }

    /// Bên giảm giá để tính hay trả lượt dùng của một đơn đã nhận khoản giảm, dù gói của khách nay không còn nó.
    pub(crate) fn discounts(&self) -> Result<Option<Arc<dyn Discounts>>, Error> {
        self.discounts.get()
    }
}
