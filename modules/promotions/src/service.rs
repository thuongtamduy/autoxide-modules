//! Service của module: MỌI luật nằm ở các khối `impl` của [`PromotionService`], mỗi file một việc. REST, tool MCP, job và phần cắm vào `orders` gọi chung.
//!
//! Thứ tự khoá trong mọi transaction ghi: dòng đơn (`promotions_order`) → chương trình theo ID → cây tổ chức (kiểm quyền để ghi) → mã theo ID → dòng con. Không transaction nào gọi module khác.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::module::Later;
use autoxide_kernel::time::{Date, Duration, TimeZone, Timestamp};
use catalog::api::Catalog;
use content::api::Content;
use customers::api::Customers;
use inventory::api::Inventory;
use modules_common::{caller, scope};
use orders::api::Orders;
use uuid::Uuid;

use crate::config::Config;
use crate::entity::Program;
use crate::errors::program_not_found;
use crate::guard::Guesses;
use crate::permissions::PROMOTIONS_READ;

/// Ngoài phạm vi đọc thì 404, đọc được mà không làm được thì 403.
pub(crate) const UNIT: scope::Unit = scope::Unit::read_with(&PROMOTIONS_READ);

pub(crate) struct PromotionService {
    pub(crate) catalog: Arc<dyn Catalog>,
    pub(crate) content: Arc<dyn Content>,
    pub(crate) customers: Arc<dyn Customers>,
    pub(crate) orders: Arc<dyn Orders>,
    /// Giá vốn của món tặng. `Later`: không có module đó, hay gói của khách không gồm nó, thì coi như không biết giá vốn.
    pub(crate) inventory: Later<dyn Inventory>,
    pub(crate) outbox: Outbox,
    pub(crate) jobs: JobQueue,
    pub(crate) guesses: Guesses,
    pub(crate) config: Config,
}

/// Ai lập, để ghi vào dòng.
#[derive(Debug, Clone)]
pub(crate) struct Maker {
    pub id: Option<Uuid>,
    pub kind: String,
}

impl Maker {
    pub(crate) fn of(principal: &Principal) -> Self {
        Maker { id: Some(principal.user_id()), kind: caller::kind(principal).as_str().to_owned() }
    }
}

/// Phiên bản kế tiếp của một dòng: luôn lớn hơn bản trước, kể cả khi đồng hồ đứng yên hay lùi.
pub(crate) fn next_version(before: Timestamp) -> Timestamp {
    let now = Timestamp::now();
    if now > before { now } else { before + Duration::from_micros(1) }
}

/// Phiên bản bên gọi đã đọc phải còn là bản hiện tại; `None` (`*`): bản nào cũng được.
pub(crate) fn unchanged(expected: Option<Timestamp>, current: Timestamp) -> Result<(), Error> {
    if expected.is_some_and(|expected| expected != current) {
        return Err(autoxide_kernel::version::changed());
    }
    Ok(())
}

/// Chương trình `id`, đã khoá.
pub(crate) async fn lock_program(transaction: &TenantTx, id: Uuid) -> Result<Program, Error> {
    let find = transaction.find::<Program>().filter(Program::ID.eq(id));
    find.for_update().one().await?.ok_or_else(program_not_found)
}

/// Giờ Việt Nam: chương trình, hạn báo cáo và số liệu theo ngày ở đó (UTC+7 quanh năm).
pub(crate) fn zone() -> Option<TimeZone> {
    TimeZone::fixed(7 * 3600)
}

pub(crate) fn day_of(at: Timestamp) -> Date {
    zone().map_or_else(|| at.date_utc(), |zone| at.date_in(&zone))
}
