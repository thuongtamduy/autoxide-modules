//! What other modules may use: customers by id or by account, their group and tier with their price lists, their addresses; and the points of the
//! loyalty programme for the module that takes orders ([`Loyalty`]).
//!
//! Another module takes the trait when it starts — `context.require::<dyn customers::api::Customers>()?` — and is registered
//! after this one. **No function checks a permission:** the caller decides who may ask, and never hands the answer to someone who
//! may not see it. What comes back leads to writes (an order), so it is read from the latest committed state.
//!
//! Keep only the customer's id. After `customers.customer_merged` (`merged_id` → `customer_id`) rewrite the ids you keep, or leave them:
//! [`Customers::customers`] follows a merge. After `customers.customer_deleted` the id leads nowhere; what the law makes you keep
//! (an invoice) must be a copy of your own.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::{Risk, ScopedPermission};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Most ids of one call.
pub const IDS_MAX: usize = 500;

/// The permission to see a customer, at its unit ([`Customer::org_id`]). A module that shows somebody a customer they named by id asks for it first.
pub const READ: ScopedPermission = ScopedPermission::new(
    "customers.read",
    "Read customers (personal data): name, email, phone, addresses, group and labels.",
)
.with_risk(Risk::SensitiveData);

/// The permission to spend the points of a customer for them, at the unit of the customer. A module that lets staff pay an order with points asks for
/// it first.
pub const REDEEM: ScopedPermission = ScopedPermission::new(
    "customers.points.redeem",
    "Spend the points of customers on orders entered for them.",
)
.with_risk(Risk::Money);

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
    /// Their tier in the loyalty programme; `None`: not a member, no tier reached, or the plan of the tenant does not include this module any more.
    pub tier: Option<CustomerTier>,
    /// Groups of goods (`catalog::api::SaleConditions::groups`) on which the law allows no promotion for this person, because the shop knows that they are too young
    /// today (beer). Empty: old enough, or nobody ever asked. In alphabetical order.
    pub no_promotion_groups: Vec<String>,
}

impl Customer {
    /// The price list of `catalog` they buy from: the one of their group, else the one of their tier. Not for every item:
    /// [`price_list_for`](Self::price_list_for).
    pub fn price_list_id(&self) -> Option<Uuid> {
        let group = self.group.as_ref().and_then(|group| group.price_list_id);
        group.or_else(|| self.tier.as_ref()?.price_list_id)
    }

    /// [`Customer::price_list_id`] for goods of these groups (`catalog::api::SaleConditions::groups`; of a bundle, those of everything in it). `None`: this customer pays
    /// what everyone pays for them. A group of customers buys at its own prices whatever the goods; the prices of a tier are a promotion, and
    /// the law allows none on some goods.
    pub fn price_list_for(&self, groups: &[String]) -> Option<Uuid> {
        let reward = self.reward_price_list_id().is_some();
        let tier = self.tier.as_ref().filter(|_| reward);
        let full = tier
            .is_some_and(|tier| groups.iter().any(|group| tier.full_price_groups.contains(group)));
        self.price_list_id().filter(|_| !full)
    }

    /// [`Customer::price_list_id`], when it comes from their tier: those prices are a benefit of the loyalty programme, so a promotion. Whoever
    /// limits how far promotions may lower a price measures from what everyone else pays, not from these prices.
    pub fn reward_price_list_id(&self) -> Option<Uuid> {
        let by_group = self.group.as_ref().is_some_and(|group| group.price_list_id.is_some());
        self.tier.as_ref().filter(|_| !by_group)?.price_list_id
    }
}

/// The tier of a customer, as the rules in force today describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CustomerTier {
    /// Stays the same when the rules change.
    pub id: Uuid,
    pub name: String,
    /// 1 is the lowest.
    pub rank: i32,
    /// As for [`CustomerGroup::price_list_id`]. The one of the group comes first: [`Customer::price_list_id`]. `None` also when the programme has ended.
    pub price_list_id: Option<Uuid>,
    /// Groups of goods this customer buys at the price for everyone, today and at their age: the law allows no promotion on them. In alphabetical order.
    pub full_price_groups: Vec<String>,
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
            .field("tier", &self.tier)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for CustomerAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomerAddress").field("id", &self.id).finish_non_exhaustive()
    }
}

/// The points of the loyalty programme, for the one module that takes orders. Points are not money: they lower the price of an order and are never
/// paid out.
///
/// The module that takes orders calls [`price_points`](Self::price_points) while the buyer is looking and when they order,
/// [`open_order`](Self::open_order) before the order becomes one (this is when points are taken), [`drop_order`](Self::drop_order) when it does not
/// after all, [`order_changed`](Self::order_changed) whenever something happened to it, and answers questions about its orders ([`Purchases`]): what an
/// order is worth now is always asked, so messages may come late, twice or in any order. **No function checks a permission.**
#[autoxide_kernel::async_trait]
pub trait Loyalty: Send + Sync {
    /// What the points of a customer can take off these goods. The same answer for the same goods, points and day. `None`: the customer is not a member, or
    /// there is no programme now (or the plan of the tenant does not include this module any more).
    ///
    /// `wanted` more than what can be used: while the buyer is looking ([`PointsQuery::preview`]) as many as possible; else the error
    /// `customers.points_not_usable`, also where `None` would be answered.
    async fn price_points(
        &self,
        tenant: &TenantContext,
        query: PointsQuery<'_>,
    ) -> Result<Option<PointsOffer>, Error>;

    /// An order of this customer is about to be placed: takes its points and notes the rules it was placed under. The same order again: nothing more
    /// happens. Call it for every order of a customer, also without points: only orders opened here earn points.
    ///
    /// `customers.points_changed`: the points are no longer there, or no longer take off that much; the buyer has to look again.
    async fn open_order(
        &self,
        tenant: &TenantContext,
        purchase: &Purchase,
        spent: Option<PointsSpent>,
    ) -> Result<(), Error>;

    /// The order was not placed after all: gives its points back. Again, or when it has none: nothing happens. It can come before an
    /// [`open_order`](Self::open_order) of the same order that was under way: that one is then refused.
    async fn drop_order(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error>;

    /// Something happened to this order: it was placed, completed, cancelled or edited, goods came back, or a payment was recorded or reversed. Never inside a transaction. Safe to
    /// repeat; an order this module does not know is ignored.
    async fn order_changed(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error>;

    /// Changes of orders may have been missed (the caller was turned off): every order is compared again, in the background.
    async fn check_orders(&self, tenant: &TenantContext) -> Result<(), Error>;

    /// Sets who answers questions about orders. Only while the server starts, and only once.
    fn plug_purchases(&self, purchases: Arc<dyn Purchases>) -> Result<(), Error>;
}

/// The orders of the module that takes them, as this module needs them.
#[autoxide_kernel::async_trait]
pub trait Purchases: Send + Sync {
    /// The placed orders `ids` (at most [`PURCHASES_MAX`]) in their latest committed state, also those whose customer is not known any more. Unknown ids, and orders still being placed, are left out.
    async fn purchases(&self, tenant: &TenantContext, ids: &[Uuid])
    -> Result<Vec<Purchase>, Error>;

    /// Ids of placed orders with a customer, after the id `after`, by id, at most [`PURCHASES_MAX`]: to go through all of them once, after two tenants
    /// were merged.
    async fn ids_after(&self, tenant: &TenantContext, after: Uuid) -> Result<Vec<Uuid>, Error>;
}

/// Most orders of one call of [`Purchases`].
pub const PURCHASES_MAX: usize = 200;

/// What points could take off.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PointsQuery<'a> {
    pub customer_id: Uuid,
    pub currency: Currency,
    /// How many points the buyer wants to use; 0: they only ask what is possible.
    pub wanted: i64,
    pub lines: &'a [PointsLine],
    /// The buyer is only looking.
    pub preview: bool,
    /// Language of the buyer, for the name of the programme.
    pub locale: Option<&'a str>,
}

impl<'a> PointsQuery<'a> {
    pub fn new(
        customer_id: Uuid,
        currency: Currency,
        wanted: i64,
        lines: &'a [PointsLine],
    ) -> Self {
        PointsQuery { customer_id, currency, wanted, lines, preview: false, locale: None }
    }

    /// The buyer is only looking.
    #[must_use]
    pub fn looking(mut self, preview: bool) -> Self {
        self.preview = preview;
        self
    }

    #[must_use]
    pub fn in_language(mut self, locale: Option<&'a str>) -> Self {
        self.locale = locale;
        self
    }
}

/// Goods to pay with points.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PointsLine {
    /// What the buyer still pays for the line after every other discount, tax included.
    pub amount_minor: i64,
    /// What they would pay without any promotion, temporary prices included; at least `amount_minor`.
    pub normal_minor: i64,
    /// Groups of goods of the law (`catalog::api::SaleConditions::groups`).
    pub groups: Vec<String>,
}

impl PointsLine {
    pub fn new(amount_minor: i64, normal_minor: i64, groups: Vec<String>) -> Self {
        PointsLine { amount_minor, normal_minor, groups }
    }
}

/// What points take off.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PointsOffer {
    /// Name of the programme, for the order.
    pub label: String,
    /// Points the customer has; below 0 when they owe some.
    pub balance: i64,
    /// Most points usable for these goods; 0: none (`problem` says why).
    pub usable: i64,
    pub usable_minor: i64,
    /// Points `wanted` that are used, and what they take off.
    pub used: i64,
    pub used_minor: i64,
    /// `used_minor`, shared out: which line of the query, and how much.
    pub lines: Vec<(usize, i64)>,
    /// Fewest points of one order.
    pub min_points: i64,
    /// Why none is usable, as a stable code: `no_points`, `below_minimum`, `not_for_these_goods` or `turned_off`.
    pub problem: Option<&'static str>,
}

/// Points an order uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointsSpent {
    pub points: i64,
    /// What they took off.
    pub amount_minor: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PurchaseState {
    /// Placed (or about to be), not closed yet.
    Open,
    /// Closed: delivered, and the time to return it is over. [`Purchase::paid`] says whether everything is paid.
    Completed,
    Cancelled,
}

/// An order of a customer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Purchase {
    pub id: Uuid,
    /// The unit that sells.
    pub org_id: OrgId,
    /// `None`: not known any more, the person asked for their data to be removed from the order.
    pub customer_id: Option<Uuid>,
    pub currency: Currency,
    pub state: PurchaseState,
    /// The buyer owes nothing.
    pub paid: bool,
    pub placed_at: Timestamp,
    /// Version of the order this was read from, later for every change of it: an answer older than one already written down is ignored.
    pub version: Timestamp,
    /// When it was closed ([`PurchaseState::Completed`]).
    pub completed_at: Option<Timestamp>,
    /// The goods, bundles taken apart, without the delivery fee.
    pub parts: Vec<PurchasePart>,
}

impl Purchase {
    pub fn new(
        id: Uuid,
        org_id: OrgId,
        customer_id: impl Into<Option<Uuid>>,
        currency: Currency,
        placed_at: Timestamp,
    ) -> Self {
        Purchase {
            id,
            org_id,
            customer_id: customer_id.into(),
            currency,
            state: PurchaseState::Open,
            paid: false,
            placed_at,
            version: placed_at,
            completed_at: None,
            parts: Vec::new(),
        }
    }

    #[must_use]
    pub fn completed(mut self, at: Timestamp, paid: bool) -> Self {
        self.state = PurchaseState::Completed;
        self.completed_at = Some(at);
        self.paid = paid;
        self
    }

    #[must_use]
    pub fn as_of(mut self, version: Timestamp) -> Self {
        self.version = version;
        self
    }

    #[must_use]
    pub fn cancelled(mut self) -> Self {
        self.state = PurchaseState::Cancelled;
        self
    }

    #[must_use]
    pub fn with_parts(mut self, parts: Vec<PurchasePart>) -> Self {
        self.parts = parts;
        self
    }
}

/// Goods of an order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PurchasePart {
    pub id: Uuid,
    /// What the buyer pays for it after every discount, tax included.
    pub total_minor: i64,
    /// What of `total_minor` came back.
    pub returned_minor: i64,
    /// What points took off it.
    pub points_minor: i64,
    /// What of `points_minor` was on goods that came back.
    pub points_returned_minor: i64,
    /// Groups of goods of the law it belongs to now; `None`: not known any more.
    pub groups: Option<Vec<String>>,
}

impl PurchasePart {
    /// Goods the buyer keeps, without points.
    pub fn new(id: Uuid, total_minor: i64, groups: Option<Vec<String>>) -> Self {
        let (returned_minor, points_minor, points_returned_minor) = (0, 0, 0);
        PurchasePart {
            id,
            total_minor,
            returned_minor,
            points_minor,
            points_returned_minor,
            groups,
        }
    }

    #[must_use]
    pub fn returned(mut self, returned_minor: i64) -> Self {
        self.returned_minor = returned_minor;
        self
    }

    #[must_use]
    pub fn paid_with_points(mut self, points_minor: i64, points_returned_minor: i64) -> Self {
        self.points_minor = points_minor;
        self.points_returned_minor = points_returned_minor;
        self
    }
}
