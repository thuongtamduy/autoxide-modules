//! The contract of `promotions` for other modules.
//!
//! `promotions` plugs itself into `orders` ([`orders::api::Discounts`]): a cart or an order gets its discounts there, and keeps a copy of them. To know what an
//! order got, read the order. This contract only answers what the order does not say: how a promotion is doing.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Most ids per call.
pub const MAX_IDS: usize = 200;

/// Reads promotions.
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Promotions: Send + Sync {
    /// The promotions `ids`, ordered by id. Unknown ids are left out.
    async fn programs(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<ProgramInfo>, Error>;
}

/// The program that a discount of an order came from, when this module offered it: the `reference` of the discount, as
/// [`orders::api::AppliedDiscount`] has it.
pub fn program_of(reference: &str) -> Option<Uuid> {
    // Phần trước dấu hai chấm; phần sau là mã đã mở nó (`uses::reference`).
    Uuid::parse_str(reference.split(':').next()?).ok()
}

/// A promotion.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProgramInfo {
    pub id: Uuid,
    /// It holds for sales at this unit and the units below.
    pub org_id: Uuid,
    pub name: String,
    /// What buyers read.
    pub title: String,
    /// `draft`, `scheduled`, `running`, `paused` or `finished`, at this moment.
    pub phase: &'static str,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    /// Orders that have it and were not cancelled.
    pub uses: i64,
    /// What it took off them, in the smallest unit of `currency`.
    pub discount_minor: i64,
    pub currency: String,
}
