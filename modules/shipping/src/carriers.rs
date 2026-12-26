//! Các hãng đã cắm vào (`api::Shipping::plug_carrier`). Chỉ ghi lúc server khởi động, sau đó chỉ đọc.

use std::sync::{Arc, PoisonError, RwLock};

use autoxide_kernel::error::Error;

use crate::api::Carrier;

#[derive(Default)]
pub(crate) struct Carriers(RwLock<Vec<Arc<dyn Carrier>>>);

/// Tên dành riêng: cột `source` của cập nhật dùng nó cho file nhập.
pub(crate) const IMPORT: &str = "import";

impl Carriers {
    pub(crate) fn add(&self, carrier: Arc<dyn Carrier>) -> Result<(), Error> {
        let name = carrier.name();
        let named = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if name.is_empty() || name.len() > 32 || name == IMPORT || !name.chars().all(named) {
            return Err(Error::internal(format!("`{name}` cannot be the name of a carrier")));
        }
        // Khoá "bị nhiễm" chỉ khi một luồng panic lúc đang ghi; danh sách vẫn nguyên vẹn vì chỉ có một lệnh thêm.
        let mut all = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if all.iter().any(|one| one.name() == name) {
            return Err(Error::internal(format!("the carrier `{name}` was plugged in twice")));
        }
        all.push(carrier);
        Ok(())
    }

    pub(crate) fn all(&self) -> Vec<Arc<dyn Carrier>> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn get(&self, name: &str) -> Option<Arc<dyn Carrier>> {
        self.all().into_iter().find(|one| one.name() == name)
    }
}
