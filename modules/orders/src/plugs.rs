//! Những thứ module khác cắm vào: cổng thanh toán (nhiều), phí giao (một), giảm giá (một). Module cắm khởi động SAU module này nên giữ bằng tay cầm mà core điền khi mọi module đã chạy.

use std::sync::{Arc, Once};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Later, LaterContributions, StartContext};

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

    /// Các cổng trả tiền dùng được.
    // Chỉ biết đủ các cổng sau khi mọi module đã khởi động, nên tên sai không chặn được lúc khởi động: ghi log, một lần.
    pub(crate) fn gateways(&self) -> Result<Vec<Arc<dyn Payments>>, Error> {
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

    /// Cổng mang tên `name`; `None`: chương trình không còn cổng đó.
    pub(crate) fn gateway(&self, name: &str) -> Result<Option<Arc<dyn Payments>>, Error> {
        Ok(self.gateways()?.into_iter().find(|one| one.name() == name))
    }

    pub(crate) fn shipping(&self) -> Result<Option<Arc<dyn ShippingRates>>, Error> {
        self.shipping.get()
    }

    pub(crate) fn discounts(&self) -> Result<Option<Arc<dyn Discounts>>, Error> {
        self.discounts.get()
    }
}
