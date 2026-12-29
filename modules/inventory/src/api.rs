//! The contract of `inventory` for other modules (`orders`, `promotions`…): only what is here may be used from outside
//! (`inventory::api::…`). Another module takes the trait when it starts — `context.require::<dyn inventory::api::Inventory>()?` — and is
//! registered after this one.
//!
//! - Permissions are not looked at: the calling module checks what its caller may do.
//! - Quantities are whole numbers of the unit the variant is sold in ([`VariantInfo::unit`](catalog::api::VariantInfo::unit)).
//! - Only physical goods have stock. Give a bundle as it was ordered: what it contains is held and taken out. Digital goods and services need
//!   no stock and are skipped.
//! - Every command opens a transaction of its own, so it cannot be part of yours. Write your order with its key first, then call
//!   [`hold`](Inventory::hold): after a crash, call again with the same key. A hold with an end lets the goods go by itself when you never
//!   come back.

use autoxide_kernel::access::{Risk, ScopedPermission};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// The permission to see what goods cost, at the unit that sells them. A module whose answers depend on [`Inventory::unit_costs`] asks for it first.
pub const COSTS_READ: ScopedPermission = ScopedPermission::new(
    "inventory.costs.read",
    "See what goods cost: on receipts, in the stock ledger, on purchases and as an average.",
)
.with_risk(Risk::SensitiveData);

/// Most variants per question; more is a validation error on `variant_ids`.
pub const MAX_IDS: usize = 500;
/// Most lines of a hold or a return.
pub const MAX_LINES: usize = 200;

/// Asks what can be sold, and holds goods for orders.
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Inventory: Send + Sync {
    /// What the unit `query.org_id` can sell of each variant now, ordered by variant id: the goods of its own warehouses, of those above it
    /// that serve the units below, and of those that serve everyone. Unknown variants are left out, repeated ones count once. The number of
    /// queries does not depend on how many variants. It promises nothing: only [`hold`](Self::hold) does.
    async fn availability(
        &self,
        tenant: &TenantContext,
        query: StockQuery<'_>,
    ) -> Result<Vec<Availability>, Error>;

    /// Holds goods under `request.key`, all lines or none. Called again with the same key and the same lines, it answers the hold that is
    /// there and holds nothing more: [`Hold::status`] is `Held`, or `Committed` when the goods already left. `Ok(Held::Short)`: nothing was
    /// held, this is what is missing.
    ///
    /// Errors: `inventory.hold_closed` (this hold was let go or ran out: hold again under a new key), `inventory.hold_incomplete`
    /// ([`Hold::is_incomplete`]: release it, then hold again under a new key), `inventory.hold_key_reused` (the key
    /// holds other goods: use a new key), `inventory.variant_not_found`.
    async fn hold(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: HoldRequest<'_>,
    ) -> Result<Held, Error>;

    /// Changes until when the goods are held; `None`: until they are let go or taken out. For an order that was just paid.
    /// `inventory.hold_closed`: the hold is over, hold again under a new key. `inventory.hold_incomplete`: a part of it was let go.
    async fn keep(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
        until: Option<Timestamp>,
    ) -> Result<Hold, Error>;

    /// Lets go what is still held. Already over without being taken out: nothing happens. `inventory.hold_committed`: everything left the
    /// warehouse, use [`take_back`](Self::take_back). When only a part had left, the rest is let go and the answer is `Committed`: the lines
    /// that are `Committed` still have to come back, if the order is cancelled.
    async fn release(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
    ) -> Result<Hold, Error>;

    /// Takes the goods out of the warehouse, when they are handed over. Called again: nothing more happens. The lots may differ from those
    /// first held when one has expired since; the answer has those that really went. Goods with serial numbers: when all that are left in the
    /// warehouse have one, somebody there first says which pieces go (`inventory.serials_required`); the order stays held until then. A hold whose time ran out moments ago, but whose goods
    /// were not let go yet, is taken out like any other.
    ///
    /// While a branch is a tenant of its own, only the goods in warehouses of `tenant` are taken out: the answer is then
    /// [incomplete](Hold::is_incomplete), and the order is not fully delivered.
    ///
    /// Errors: `inventory.hold_closed` (it was let go), `inventory.hold_incomplete` (a part of it was let go), `inventory.goods_not_here` (sold before they arrived, or lost).
    async fn commit(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
    ) -> Result<Hold, Error>;

    /// Puts goods back that a hold took out, into the lots they came from. Only for goods that can be sold again. Called again with the same
    /// `request.key`: nothing more happens. `inventory.returned_too_much`: more than went out, returns before this one counted.
    async fn take_back(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: ReturnRequest<'_>,
    ) -> Result<Hold, Error>;

    /// Takes a PART of the held goods out of the warehouse, when a first parcel is handed over; the rest stays held. `part_key` is your own
    /// key of this part, unique within the hold (at most 60 characters, as in [`HoldKey::id`]): called again with the same key and lines,
    /// nothing more happens. The rest goes out with [`commit`](Self::commit), or with another part.
    ///
    /// Errors: those of [`commit`](Self::commit), `inventory.part_too_large` (more than is still held), `inventory.part_key_reused`.
    async fn commit_part(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        key: HoldKey<'_>,
        part_key: &str,
        lines: &[Quantity],
    ) -> Result<Hold, Error>;

    /// Changes what is held under `request.key` to exactly `request.lines`, what already left counted: more is held, less is let go, all of
    /// it or nothing. `Ok(Held::Short)`: nothing changed, this is what is missing. Give the unit the hold was made for; the end of the
    /// hold stays ([`HoldRequest::until`] is not looked at). Called again with the same lines, nothing more happens and the answer is the same, also when
    /// nothing is held any more because all of it left; from then on [`hold`](Self::hold) under this key answers for the new lines.
    ///
    /// Goods that are held already never move to another warehouse. With [`in_one_piece`](HoldRequest::in_one_piece), goods are added only from the warehouse
    /// that has all the rest of the hold: `Held::Short` when it has too few, or when the hold is in several warehouses already. When goods are only let go,
    /// no warehouse is looked for, so it works for one that was turned off, unless [`warehouse_id`](HoldRequest::warehouse_id) names one the hold is not in.
    ///
    /// Errors: `inventory.hold_closed`, `inventory.hold_incomplete`, `inventory.part_already_left` (fewer than already left).
    async fn change(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        request: HoldRequest<'_>,
    ) -> Result<Held, Error>;

    /// What the goods of each variant cost that the unit `query.org_id` sells from, on average, ordered by variant id: the value of the goods now
    /// in its warehouses divided by their number. Left out: a variant with no goods whose cost is known, or in warehouses that count in
    /// different currencies. For a bundle: the sum of what it contains, left out when one cost is missing.
    ///
    /// Costs are a business secret: show them only to those your module lets see them, never to a buyer.
    async fn unit_costs(
        &self,
        tenant: &TenantContext,
        query: StockQuery<'_>,
    ) -> Result<Vec<UnitCost>, Error>;

    /// The hold under `key`; `None`: there is none.
    async fn find_hold(
        &self,
        tenant: &TenantContext,
        key: HoldKey<'_>,
    ) -> Result<Option<Hold>, Error>;
}

/// Which stock to ask for.
// `#[non_exhaustive]` + hàm dựng: thêm điều kiện sau không làm hỏng module đang gọi.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct StockQuery<'a> {
    /// The unit that sells.
    pub org_id: OrgId,
    /// At most [`MAX_IDS`].
    pub variant_ids: &'a [Uuid],
    /// Only this warehouse; one that does not serve the unit has nothing for it.
    pub warehouse_id: Option<Uuid>,
}

impl<'a> StockQuery<'a> {
    pub fn new(org_id: OrgId, variant_ids: &'a [Uuid]) -> Self {
        StockQuery { org_id, variant_ids, warehouse_id: None }
    }

    /// Only the warehouse `id`: the shelf behind the counter.
    #[must_use]
    pub fn in_warehouse(mut self, id: Uuid) -> Self {
        self.warehouse_id = Some(id);
        self
    }
}

/// How much is left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum StockLevel {
    InStock,
    /// At or under the threshold the shop set, in every warehouse that has some.
    LowStock,
    OutOfStock,
}

impl StockLevel {
    /// `in_stock`, `low_stock` or `out_of_stock`.
    pub fn as_str(self) -> &'static str {
        match self {
            StockLevel::InStock => "in_stock",
            StockLevel::LowStock => "low_stock",
            StockLevel::OutOfStock => "out_of_stock",
        }
    }
}

/// What can be sold of a variant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Availability {
    pub variant_id: Uuid,
    /// `false`: it needs no stock (a service, digital goods) and can always be sold; the numbers are then 0.
    pub tracked: bool,
    /// How many can be sold now, all warehouses together, never below 0. For a bundle: how many whole ones.
    pub available: i64,
    /// It may be sold beyond `available`, before it arrives.
    pub backorder: bool,
    pub level: StockLevel,
    /// The warehouses that have some, in the order they are used. Empty for a bundle.
    pub places: Vec<Place>,
}

impl Availability {
    /// Whether `quantity` can be sold now.
    pub fn can_sell(&self, quantity: i64) -> bool {
        !self.tracked || self.backorder || self.available >= quantity
    }
}

/// What a warehouse has of a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Place {
    pub warehouse_id: Uuid,
    pub available: i64,
}

/// What a variant costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnitCost {
    pub variant_id: Uuid,
    /// One of it, in the smallest unit of `currency`, rounded half up. Tax the seller gets back is not in it, when receipts are written as
    /// they should be.
    pub amount_minor: i64,
    pub currency: Currency,
    /// Of how many goods this is the average; 0 for a bundle.
    pub goods: i64,
}

/// What a part of a hold that left the warehouse cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LineCost {
    /// Of how many of its goods the cost is known.
    pub goods: i64,
    /// All of them together, in the smallest unit of `currency`.
    pub amount_minor: i64,
    pub currency: Currency,
}

/// How many of a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quantity {
    pub variant_id: Uuid,
    /// 1 to 1,000,000,000.
    pub quantity: i64,
}

/// Names a hold: which module holds, and for what. Modules never meet: two that choose the same `id` have two holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HoldKey<'a> {
    /// The name of the calling module, such as `orders`.
    pub module: &'a str,
    /// The key it chose, such as the id of the order: letters, digits, `-`, `_`, `.` and `:`. With the name of the module at most 99
    /// characters. One hold per key, for ever.
    pub id: &'a str,
}

impl<'a> HoldKey<'a> {
    pub fn new(module: &'a str, id: &'a str) -> Self {
        HoldKey { module, id }
    }
}

/// Goods to hold.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct HoldRequest<'a> {
    pub key: HoldKey<'a>,
    /// The unit that sells.
    pub org_id: OrgId,
    /// 1 to [`MAX_LINES`]; lines of one variant are added up.
    pub lines: &'a [Quantity],
    /// When the goods are let go by themselves, in the future; `None`: never.
    pub until: Option<Timestamp>,
    /// Only from this warehouse.
    pub warehouse_id: Option<Uuid>,
    /// Whether the lines may come from several warehouses when no single one has them all.
    pub split: bool,
}

impl<'a> HoldRequest<'a> {
    /// Held until it is let go or taken out, from one warehouse when one has everything, else from several.
    pub fn new(key: HoldKey<'a>, org_id: OrgId, lines: &'a [Quantity]) -> Self {
        HoldRequest { key, org_id, lines, until: None, warehouse_id: None, split: true }
    }

    #[must_use]
    pub fn until(mut self, at: Timestamp) -> Self {
        self.until = Some(at);
        self
    }

    /// Only from the warehouse `id`.
    #[must_use]
    pub fn from_warehouse(mut self, id: Uuid) -> Self {
        self.warehouse_id = Some(id);
        self
    }

    /// Everything from one warehouse, or nothing.
    #[must_use]
    pub fn in_one_piece(mut self) -> Self {
        self.split = false;
        self
    }
}

/// The answer of [`Inventory::hold`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "nothing is held when the answer is `Short`"]
pub enum Held {
    Held(Hold),
    /// Nothing was held.
    Short(Vec<Shortage>),
}

/// A variant there is not enough of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Shortage {
    /// For a bundle: the component that is missing.
    pub variant_id: Uuid,
    pub requested: i64,
    pub available: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HoldStatus {
    Held,
    /// The goods left the warehouse.
    Committed,
    Released,
    /// Let go because the time ran out.
    Expired,
}

impl HoldStatus {
    /// `held`, `committed`, `released` or `expired`.
    pub fn as_str(self) -> &'static str {
        match self {
            HoldStatus::Held => "held",
            HoldStatus::Committed => "committed",
            HoldStatus::Released => "released",
            HoldStatus::Expired => "expired",
        }
    }
}

/// Goods held under a key.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hold {
    pub id: Uuid,
    /// The module that holds; `api` when it was made over REST or MCP.
    pub module: String,
    pub key: String,
    pub org_id: Uuid,
    /// `Held` while any part is held; else `Committed` when any part went out. It does not say that ALL goods are there: ask
    /// [`is_incomplete`](Self::is_incomplete).
    pub status: HoldStatus,
    pub until: Option<Timestamp>,
    /// How many pieces were held when it was made, all variants together. The lines add up to less while a part is in a warehouse of
    /// another tenant (a branch that was split off).
    pub quantity: i64,
    /// What is held, or went out, by warehouse and lot. Empty when nothing of it needs stock.
    pub lines: Vec<HoldLine>,
}

impl Hold {
    /// Whether it is held or went out WITHOUT all its goods: some were let go after a [part](Inventory::commit_part) had left, or are in a
    /// warehouse of another tenant (a branch was split off into a tenant of its own, or merged back). Ask it after [`Inventory::commit`] before calling an order complete.
    pub fn is_incomplete(&self) -> bool {
        let gone = |status| matches!(status, HoldStatus::Released | HoldStatus::Expired);
        let here: i64 = self.lines.iter().map(|line| line.quantity).sum();
        !gone(self.status)
            && (here < self.quantity || self.lines.iter().any(|line| gone(line.status)))
    }
}

/// A part of a hold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HoldLine {
    pub variant_id: Uuid,
    pub warehouse_id: Uuid,
    /// The number of the lot; `None`: not tracked by lot, or sold before it arrived.
    pub lot: Option<String>,
    pub quantity: i64,
    /// How many of them came back.
    pub returned: i64,
    /// Where this part is. The parts agree, except after a branch was split off into a tenant of its own and merged back: each side
    /// may have done something else with the goods of its warehouses. See [`Hold::status`].
    pub status: HoldStatus,
    /// What the goods cost that left and did not come back; `None`: nothing left, or no cost is known. A business secret, see
    /// [`Inventory::unit_costs`].
    pub cost: Option<LineCost>,
}

/// Goods that came back.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct ReturnRequest<'a> {
    /// A key of this return, unique within the hold; the same characters as [`HoldKey::id`]. The same key with the same goods again changes nothing;
    /// with others it is the error `inventory.return_key_reused`.
    pub key: &'a str,
    /// The key of the hold that took them out.
    pub hold: HoldKey<'a>,
    /// Variants as in [`Hold::lines`], so what a bundle contains, not the bundle.
    pub lines: &'a [Quantity],
    /// Where they are now; `None`: the warehouse they came from.
    pub warehouse_id: Option<Uuid>,
    /// Which pieces came back, of variants with serial numbers; empty: not said.
    pub serials: &'a [Piece<'a>],
}

/// One piece, by its serial number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece<'a> {
    pub variant_id: Uuid,
    pub code: &'a str,
}

impl<'a> ReturnRequest<'a> {
    pub fn new(key: &'a str, hold: HoldKey<'a>, lines: &'a [Quantity]) -> Self {
        ReturnRequest { key, hold, lines, warehouse_id: None, serials: &[] }
    }

    /// These are the pieces.
    #[must_use]
    pub fn of_pieces(mut self, serials: &'a [Piece<'a>]) -> Self {
        self.serials = serials;
        self
    }

    /// The goods are now in the warehouse `id`.
    #[must_use]
    pub fn into_warehouse(mut self, id: Uuid) -> Self {
        self.warehouse_id = Some(id);
        self
    }
}
