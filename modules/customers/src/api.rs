//! What other modules may use: customers by id or by account, their group with its price list, and their addresses.
//!
//! Another module takes the trait when it starts — `context.require::<dyn customers::api::Customers>()?` — and is registered
//! after this one. **No function checks a permission:** the caller decides who may ask, and never hands the answer to someone who
//! may not see it. What comes back leads to writes (an order), so it is read from the latest committed state.
//!
//! Keep only the customer's id. After `customers.customer_merged` (`merged_id` → `customer_id`) rewrite the ids you keep, or leave them:
//! [`Customers::customers`] follows a merge. After `customers.customer_deleted` the id leads nowhere; what the law makes you keep
//! (an invoice) must be a copy of your own.

use std::collections::HashMap;

use autoxide_kernel::access::{Risk, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use uuid::Uuid;

/// Most ids of one call.
pub const IDS_MAX: usize = 500;

/// The permission to see a customer, at its unit ([`Customer::org_id`]). A module that shows somebody a customer they named by id asks for it first.
pub const READ: ScopedPermission = ScopedPermission::new(
    "customers.read",
    "Read customers (personal data): name, email, phone, addresses, group and labels.",
)
.with_risk(Risk::SensitiveData);

/// Customers of a tenant.
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Customers: Send + Sync {
    /// The customers with these ids (at most [`IDS_MAX`]), by the id asked. The id of a customer merged into another gives the
    /// one that stays, whose [`Customer::id`] differs from the id asked. An unknown id is left out.
    async fn customers(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Customer>, Error>;

    /// The customer who signs in with account `user_id`; `None`: this person has no profile yet.
    async fn by_account(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<Customer>, Error>;

    /// An address of customer `customer_id` (or of the one it was merged into); `None`: the customer has no such address, which
    /// includes the address of somebody else.
    async fn address(
        &self,
        tenant: &TenantContext,
        customer_id: Uuid,
        which: AddressChoice,
    ) -> Result<Option<CustomerAddress>, Error>;
}

/// Which address of a customer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AddressChoice {
    /// Where their parcels go unless they say otherwise.
    DefaultShipping,
    /// Where their invoices go unless they say otherwise.
    DefaultBilling,
    /// The one with this id.
    Id(Uuid),
}

/// A customer. Its `Debug` output hides the personal data.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Customer {
    pub id: Uuid,
    /// The unit in charge of the customer.
    pub org_id: OrgId,
    /// The account they sign in with; `None`: a guest, or a customer entered by staff.
    pub user_id: Option<Uuid>,
    pub name: String,
    /// Typed by the customer or by staff: nobody proved it is theirs.
    pub email: Option<String>,
    /// In international format; as for `email`.
    pub phone: Option<String>,
    /// BCP 47 code of the language they prefer.
    pub locale: Option<String>,
    /// The shop does not sell to this customer any more: refuse their orders.
    pub blocked: bool,
    pub group: Option<CustomerGroup>,
}

/// The group of a customer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CustomerGroup {
    pub id: Uuid,
    pub name: String,
    /// The price list of `catalog` its members buy from: pass it to `PriceQuery::for_price_list`. It may be turned off or gone
    /// since; `catalog` then gives the price for everyone.
    pub price_list_id: Option<Uuid>,
}

/// An address of a customer: copy it into the order, since the customer may change or delete it. Its `Debug` output hides the
/// personal data.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CustomerAddress {
    pub id: Uuid,
    pub recipient_name: String,
    pub recipient_phone: Option<String>,
    /// ISO 3166-1 alpha-2 code.
    pub country: String,
    /// Codes and names as they were when the address was written: check them again with `address` when the order needs units in
    /// force today.
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
}

// Tự viết thay vì derive: `{:?}` trong một dòng log không được in tên, email, số điện thoại, địa chỉ.
impl std::fmt::Debug for Customer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Customer")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("blocked", &self.blocked)
            .field("group", &self.group)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for CustomerAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomerAddress").field("id", &self.id).finish_non_exhaustive()
    }
}
