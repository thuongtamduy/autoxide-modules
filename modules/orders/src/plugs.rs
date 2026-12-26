//! Chỗ giữ những thứ module khác cắm vào (`api::Orders::plug_…`). Chỉ ghi lúc server khởi động, sau đó chỉ đọc.

use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use autoxide_kernel::error::Error;

use crate::api::{Discounts, Payments, ShippingRates};
use crate::entity::method;

#[derive(Default)]
pub(crate) struct Plugs {
    payments: RwLock<Vec<Arc<dyn Payments>>>,
    shipping: OnceLock<Arc<dyn ShippingRates>>,
    discounts: OnceLock<Arc<dyn Discounts>>,
}

fn twice(what: &str) -> Error {
    Error::internal(format!("{what} of `orders` were plugged in twice"))
}

impl Plugs {
    pub(crate) fn add_payments(&self, gateway: Arc<dyn Payments>) -> Result<(), Error> {
        let name = gateway.name();
        let named = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        let own = [method::COD, method::BANK_TRANSFER].contains(&name);
        if name.is_empty() || name.len() > 32 || own || !name.chars().all(named) {
            return Err(Error::internal(format!("`{name}` cannot be the name of a gateway")));
        }
        // Khoá "bị nhiễm" chỉ khi một luồng panic lúc đang ghi; danh sách vẫn nguyên vẹn vì chỉ có một lệnh thêm.
        let mut all = self.payments.write().unwrap_or_else(PoisonError::into_inner);
        if all.iter().any(|one| one.name() == name) {
            return Err(twice(name));
        }
        all.push(gateway);
        Ok(())
    }

    pub(crate) fn set_shipping(&self, rates: Arc<dyn ShippingRates>) -> Result<(), Error> {
        self.shipping.set(rates).map_err(|_| twice("the delivery fees"))
    }

    pub(crate) fn set_discounts(&self, discounts: Arc<dyn Discounts>) -> Result<(), Error> {
        self.discounts.set(discounts).map_err(|_| twice("the discounts"))
    }

    pub(crate) fn gateways(&self) -> Vec<Arc<dyn Payments>> {
        self.payments.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn gateway(&self, name: &str) -> Option<Arc<dyn Payments>> {
        self.gateways().into_iter().find(|one| one.name() == name)
    }

    pub(crate) fn shipping(&self) -> Option<&Arc<dyn ShippingRates>> {
        self.shipping.get()
    }

    pub(crate) fn discounts(&self) -> Option<&Arc<dyn Discounts>> {
        self.discounts.get()
    }
}
