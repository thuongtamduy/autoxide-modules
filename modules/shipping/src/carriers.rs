//! Các hãng server này nối tới. Bộ nối là module khởi động TRƯỚC module này và góp phần của nó (`contribute::<dyn Carrier>`): tên và địa chỉ nhận tin của hãng phải biết lúc khởi động.

use std::sync::{Arc, Once};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{LaterContributions, StartContext};

use crate::api::Carrier;

/// Tên dành riêng: cột `source` của cập nhật dùng nó cho file nhập.
pub(crate) const IMPORT: &str = "import";

pub(crate) struct Carriers {
    known: Vec<Arc<dyn Carrier>>,
    /// Mọi phần góp, kể cả của bộ nối khởi động SAU module này, kèm module góp.
    contributed: LaterContributions<dyn Carrier>,
    /// Đã ghi log các bộ nối đăng ký sai chỗ.
    told: Once,
}

/// Mỗi tên một hãng, và phải là một tên: kiện giữ nó, địa chỉ nhận tin mang nó.
pub(crate) fn checked(all: Vec<Arc<dyn Carrier>>) -> Result<Vec<Arc<dyn Carrier>>, Error> {
    for (at, carrier) in all.iter().enumerate() {
        let name = carrier.name();
        let named = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if name.is_empty() || name.len() > 32 || name == IMPORT || !name.chars().all(named) {
            return Err(Error::internal(format!("`{name}` cannot be the name of a carrier")));
        }
        if all[..at].iter().any(|one| one.name() == name) {
            return Err(Error::internal(format!("two connectors are named `{name}`")));
        }
        let Some(hook) = carrier.webhook() else { continue };
        let path = format!("/api/v1/shipping/webhooks/{name}");
        if hook.path() != path || hook.connection() != format!("shipping.connection.{name}") {
            return Err(Error::internal(format!(
                "the webhook of the carrier `{name}` must have the path `{path}` and the connection `shipping.connection.{name}`"
            )));
        }
    }
    Ok(all)
}

impl Carriers {
    pub(crate) fn new(context: &mut StartContext<'_>) -> Result<Self, Error> {
        Ok(Carriers {
            known: checked(context.contributions::<dyn Carrier>())?,
            contributed: context.later_contributions(),
            told: Once::new(),
        })
    }

    pub(crate) fn all(&self) -> &[Arc<dyn Carrier>] {
        &self.known
    }

    /// Hãng mang tên `name`; `None`: server này không còn bộ nối của nó.
    pub(crate) fn get(&self, name: &str) -> Option<Arc<dyn Carrier>> {
        self.known.iter().find(|one| one.name() == name).cloned()
    }

    /// Các hãng để đưa ra cho người chọn.
    pub(crate) fn offered(&self) -> Result<&[Arc<dyn Carrier>], Error> {
        let is_known = |one: &Arc<dyn Carrier>| self.known.iter().any(|two| Arc::ptr_eq(one, two));
        // Bộ nối khởi động sau thì không có địa chỉ nhận tin: thà nói ra là nó không chạy còn hơn đặt vận đơn rồi không bao giờ biết hàng đi đâu.
        if let Some((module, _)) = self.contributed.all()?.iter().find(|(_, one)| !is_known(one)) {
            self.told.call_once(|| {
                tracing::error!(
                    module,
                    "a connector to a carrier is not used: register it before `shipping`"
                );
            });
        }
        Ok(&self.known)
    }
}
