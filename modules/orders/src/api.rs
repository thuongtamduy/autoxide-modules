//! The contract of `orders` for other modules (`shipping`, `promotions`, `finance`, payment gateways): only what is here may be used from outside
//! (`orders::api::…`). Another module takes the trait when it starts — `context.require::<dyn orders::api::Orders>()?` — and is registered
//! after this one.
//!
//! - Permissions are not looked at: the calling module checks what its caller may do.
//! - Amounts are whole numbers of the smallest unit of the currency of the order, tax included unless said otherwise.
//! - An order is a document: names, prices, tax and addresses are copies made when it was placed.
//!
//! **Plugging in.** This module works alone: delivery fees come from a small table of the shop, discounts are given by hand, money is recorded
//! by staff. A module that does it better registers itself in its `start`, once:
//!
//! ```ignore
//! let orders = context.require::<dyn orders::api::Orders>()?;
//! orders.plug_payments(Arc::new(MyGateway { … }))?;      // any number, each with its own name
//! orders.plug_shipping(Arc::new(MyRates { … }))?;        // one
//! orders.plug_discounts(Arc::new(MyPromotions { … }))?;  // one
//! ```
//!
//! This module never holds buyers' money and never sees card data: a gateway sends the buyer to a licensed payment partner and reports back
//! with [`Orders::payment_result`].

use std::sync::Arc;

use autoxide_kernel::access::{Principal, Risk, ScopedPermission};
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::mail::MailTemplate;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use autoxide_notifications::api::NotificationKind;
use uuid::Uuid;

/// Most ids per call.
pub const MAX_IDS: usize = 200;

/// The permission to record a delivery more than 7 days after it happened, at the unit that sells. A module that lets a person type that day
/// ([`Orders::delivered`]) asks for it first; what a carrier reports needs none.
pub const BACKDATE: ScopedPermission = ScopedPermission::new(
    "orders.deliveries.backdate",
    "Record a delivery more than 7 days after it happened: its day decides the tax rates and the tax period.",
)
.with_risk(Risk::Money);

/// How late a person may record a delivery without [`BACKDATE`].
pub const BACKDATE_AFTER: Duration = Duration::from_days(7);

/// Reads orders, moves them along, and takes the plugs of other modules.
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Orders: Send + Sync {
    /// The orders `ids` with their lines, ordered by id. Unknown ids are left out.
    async fn orders(&self, tenant: &TenantContext, ids: &[Uuid]) -> Result<Vec<OrderInfo>, Error>;

    /// What a payment gateway learned about a payment it started ([`Payments::start`]). Safe to repeat: the same payment and reference count
    /// once. Money that arrives for an order that is closed is recorded too, and shows as an amount to give back; an amount other than the one
    /// asked for is recorded as it is.
    ///
    /// Errors: `orders.payment_not_found`, `orders.payment_conflict` (the reference was used for something else, or the currency differs).
    async fn payment_result(
        &self,
        tenant: &TenantContext,
        gateway: &str,
        result: PaymentResult<'_>,
    ) -> Result<(), Error>;

    /// What a gateway learned about a refund it accepted ([`Payments::refund`]). Safe to repeat.
    ///
    /// `orders.payment_conflict`: it was refused before, the money went back another way since, and now it was paid out after all. The buyer has it
    /// twice: tell a person.
    async fn refund_result(
        &self,
        tenant: &TenantContext,
        gateway: &str,
        refund_id: Uuid,
        outcome: RefundOutcome,
    ) -> Result<(), Error>;

    /// The goods were handed to a carrier: they leave the warehouse. Again: nothing more happens. `orders.wrong_status`: the order is not ready
    /// for it.
    async fn shipped(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        order_id: Uuid,
        parcel: Parcel<'_>,
    ) -> Result<(), Error>;

    /// The buyer has the goods, since `at` (`None`: now). The tax rates of that day become final, so pass the moment the carrier reports, not the one
    /// its message arrives. Again with the same moment, or none: nothing more happens; with another: `orders.already_delivered`. A moment in the
    /// future or before the goods were handed over is a validation error. How far back a person may go is for the caller to check: [`BACKDATE`].
    async fn delivered(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        order_id: Uuid,
        at: Option<Timestamp>,
    ) -> Result<(), Error>;

    /// The goods came back without reaching the buyer: the order is cancelled. `restock`: they can be sold again.
    async fn undelivered(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        order_id: Uuid,
        restock: bool,
    ) -> Result<(), Error>;

    /// The order a buyer may see: their own when signed in, or the one its number and key open. Anything else, also an order of somebody else, is
    /// `orders.order_not_found`. Limit how often a stranger may ask before you call it.
    async fn order_of_buyer(
        &self,
        tenant: &TenantContext,
        proof: BuyerProof<'_>,
    ) -> Result<OrderInfo, Error>;

    /// Records cash a carrier or a courier collected from the buyer for this order, as money paid on delivery. Nothing is held: it only says that
    /// the buyer paid. Safe to repeat with the same `key`; answers the id of the payment.
    ///
    /// Errors: `orders.more_than_due` (more than the buyer still owes, for example because staff already recorded the same cash),
    /// `orders.payment_conflict` (the key was used for another amount, or the currency differs).
    async fn collected(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        order_id: Uuid,
        cash: CollectedCash<'_>,
    ) -> Result<Uuid, Error>;

    /// Tells the buyer of an order something about it: a notification when they have an account, a mail otherwise. Who they are stays in this
    /// module. Both texts get `{number}`. Never inside a transaction. The same key again: nothing more is sent.
    async fn tell_buyer(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        message: BuyerMessage<'_>,
    ) -> Result<(), Error>;

    /// Orders of the tenant the shop accepted and that were not delivered although the buyer was told to have the goods by a day before `today`
    /// ([`OrderInfo::promised`]), and nobody told the buyer yet. Not those the shop waits for the money of. At most [`MAX_IDS`], after the id `after`, by id.
    async fn overdue(
        &self,
        tenant: &TenantContext,
        today: Date,
        after: Option<Uuid>,
    ) -> Result<Vec<OrderInfo>, Error>;

    /// Notes that the buyer of an order was told it is late, so that it is not told again. Again: nothing happens.
    async fn told_late(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error>;

    /// Adds a payment gateway. Only while the server starts; an error when its [`name`](Payments::name) is taken or not a name.
    fn plug_payments(&self, gateway: Arc<dyn Payments>) -> Result<(), Error>;

    /// Sets who works out delivery fees, instead of the fee table of the shop. Only one module may.
    fn plug_shipping(&self, rates: Arc<dyn ShippingRates>) -> Result<(), Error>;

    /// Sets who gives discounts. Only one module may.
    fn plug_discounts(&self, discounts: Arc<dyn Discounts>) -> Result<(), Error>;
}

/// A gateway to a licensed payment partner.
///
/// Called outside any transaction, and again with the same id after a crash: the id is the key that keeps a buyer from paying, or being paid
/// back, twice.
#[autoxide_kernel::async_trait]
pub trait Payments: Send + Sync {
    /// Its name, such as `vnpay`: 1 to 32 lower-case letters, digits and `_`. Buyers choose it as the payment method; orders keep it.
    fn name(&self) -> &'static str;

    /// Whether the shop `org_id` can take payments through it now (an account is set up).
    async fn ready(&self, tenant: &TenantContext, org_id: OrgId) -> Result<bool, Error>;

    /// Asks the partner for a payment and answers where to send the buyer. The same `request.payment_id` again: the same payment.
    async fn start(
        &self,
        tenant: &TenantContext,
        request: PaymentRequest<'_>,
    ) -> Result<PaymentStart, Error>;

    /// Asks the partner to give money back. The same `request.refund_id` again: the same refund. An `Err` means it is not known whether the
    /// partner took it: the call is repeated later.
    async fn refund(
        &self,
        tenant: &TenantContext,
        request: RefundRequest<'_>,
    ) -> Result<RefundOutcome, Error>;
}

/// A payment to ask for.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PaymentRequest<'a> {
    /// Give it back in [`PaymentResult::payment_id`].
    pub payment_id: Uuid,
    pub order_id: Uuid,
    /// The number of the order, as the buyer knows it.
    pub order_number: &'a str,
    pub org_id: OrgId,
    pub amount_minor: i64,
    pub currency: Currency,
    /// The page to send the buyer back to, as the website gave it: check it against the hosts you allow.
    pub return_url: Option<&'a str>,
    /// After this moment the order is cancelled when nothing was paid.
    pub expires_at: Option<Timestamp>,
}

/// Where the buyer pays.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PaymentStart {
    /// The page of the partner.
    pub url: Option<String>,
    /// The text of a QR code to show.
    pub qr: Option<String>,
}

impl PaymentStart {
    pub fn at(url: impl Into<String>) -> Self {
        PaymentStart { url: Some(url.into()), qr: None }
    }

    #[must_use]
    pub fn with_qr(mut self, qr: impl Into<String>) -> Self {
        self.qr = Some(qr.into());
        self
    }
}

/// What the partner said about a payment.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PaymentResult<'a> {
    pub payment_id: Uuid,
    /// The number of the transaction at the partner, 1 to 100 characters. Never card data.
    pub reference: &'a str,
    pub outcome: PaymentOutcome,
}

impl<'a> PaymentResult<'a> {
    pub fn new(payment_id: Uuid, reference: &'a str, outcome: PaymentOutcome) -> Self {
        PaymentResult { payment_id, reference, outcome }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PaymentOutcome {
    /// The money arrived at the partner for the shop.
    Paid {
        amount_minor: i64,
        currency: Currency,
    },
    Failed,
}

/// Money to give back.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct RefundRequest<'a> {
    pub refund_id: Uuid,
    pub order_id: Uuid,
    pub order_number: &'a str,
    pub org_id: OrgId,
    /// The payment it is given back from, and its number at the partner.
    pub payment_id: Uuid,
    pub payment_reference: &'a str,
    pub amount_minor: i64,
    pub currency: Currency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RefundOutcome {
    /// Done; the number of the transaction at the partner.
    Refunded { reference: String },
    /// Accepted, [`Orders::refund_result`] follows.
    Waiting,
    /// The partner will not do it: nothing was given back.
    Refused,
}

/// Works out delivery fees.
#[autoxide_kernel::async_trait]
pub trait ShippingRates: Send + Sync {
    /// Whether the shop `org_id` set up ways to deliver in this module; until it does, the fee table of `orders` stays in use, so adding the
    /// module to a running shop changes nothing by itself.
    async fn ready(&self, _tenant: &TenantContext, _org_id: OrgId) -> Result<bool, Error> {
        Ok(true)
    }

    /// The ways to deliver `query`, cheapest or best first; empty: it cannot be delivered there. Asked again when the order is placed, with the
    /// same answer expected for the same goods and place.
    async fn rates(
        &self,
        tenant: &TenantContext,
        query: ShippingQuery<'_>,
    ) -> Result<Vec<ShippingRate>, Error>;
}

/// What to deliver, and where.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct ShippingQuery<'a> {
    pub org_id: OrgId,
    pub currency: Currency,
    /// Province and commune codes of `address`; `None`: not known yet.
    pub province_code: Option<&'a str>,
    pub commune_code: Option<&'a str>,
    /// The goods, bundles taken apart: variants and how many.
    pub goods: &'a [(Uuid, i64)],
    /// What they count for towards free delivery and price steps, tax included: after discounts, before what the buyer pays with points, and at the
    /// price everyone pays when this buyer has the prices of a loyalty tier. Can be more than what the buyer pays for them.
    pub goods_minor: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShippingRate {
    /// Names it in the order the buyer sends: 1 to 100 letters, digits, `-`, `_`, `.` and `:`.
    pub code: String,
    pub name: String,
    /// Tax included.
    pub fee_minor: i64,
    /// The buyer fetches it: no address is needed.
    pub pickup: bool,
    /// Within how many days the buyer gets the goods, fewest and most; `None`: not said. Shown before they order.
    pub days: Option<(i32, i32)>,
}

impl ShippingRate {
    pub fn new(code: impl Into<String>, name: impl Into<String>, fee_minor: i64) -> Self {
        ShippingRate { code: code.into(), name: name.into(), fee_minor, pickup: false, days: None }
    }

    #[must_use]
    pub fn pickup(mut self) -> Self {
        self.pickup = true;
        self
    }

    /// The buyer gets the goods in `fewest` to `most` days.
    #[must_use]
    pub fn within_days(mut self, fewest: i32, most: i32) -> Self {
        self.days = Some((fewest, most));
        self
    }
}

/// Gives discounts.
///
/// **Law:** a discount lowers the price that is taxed only when the promotion was notified or registered as trade law asks; the module that gives
/// them checks that.
#[autoxide_kernel::async_trait]
pub trait Discounts: Send + Sync {
    /// The discounts on the goods of `query`, in the order they apply. Asked again when the order is placed, with the same answer expected for the
    /// same goods, buyer and moment. A code that gives nothing: name it in [`DiscountAnswer::refused`] while the buyer is looking
    /// ([`DiscountQuery::preview`]), and refuse with an error of your own when the order is placed. A code that lowers the delivery fee only is neither:
    /// [`shipping`](Self::shipping) follows.
    async fn offers(
        &self,
        tenant: &TenantContext,
        query: DiscountQuery<'_>,
    ) -> Result<DiscountAnswer, Error>;

    /// The discounts on the delivery fee, once the buyer chose a way to deliver; `applied` is what [`offers`](Self::offers) took off the goods.
    /// `fee_minor` is 0 when nothing is delivered or the delivery is free: then only say which codes are left without a use. Every offer is on the fee.
    /// Codes that [`offers`](Self::offers) refused are not asked again.
    async fn shipping(
        &self,
        tenant: &TenantContext,
        query: DiscountQuery<'_>,
        applied: &[AppliedDiscount],
        fee_minor: i64,
    ) -> Result<DiscountAnswer, Error>;

    /// The order `order_id` is about to use these discounts: count their uses, all or none. The same order again: nothing more happens. When the
    /// order is not placed after all, [`release`](Self::release) follows; for one that is cancelled later, listen to `orders.order_cancelled`.
    async fn take(
        &self,
        tenant: &TenantContext,
        order_id: Uuid,
        uses: DiscountUse<'_>,
    ) -> Result<(), Error>;

    /// Gives the uses of `order_id` back. Again, or when it has none: nothing happens. It can come before a [`take`](Self::take) of the same order that
    /// was under way: that one must then not count.
    async fn release(&self, tenant: &TenantContext, order_id: Uuid) -> Result<(), Error>;
}

/// What a discount looks at.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct DiscountQuery<'a> {
    pub org_id: OrgId,
    pub currency: Currency,
    /// The customer and the account that buy; both `None`: a guest.
    pub customer_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    /// Whether these buyers have no order yet that was not cancelled; `None`: a guest, so nobody knows.
    pub first_order: Option<bool>,
    pub lines: &'a [DiscountLine],
    /// The codes the buyer typed, as typed.
    pub codes: &'a [String],
    /// Who typed them, to limit guessing.
    pub guesser: Guesser<'a>,
    /// Language of the buyer, for labels and explanations.
    pub locale: Option<&'a str>,
    /// The buyer is only looking: leave out what does not apply instead of refusing.
    pub preview: bool,
}

/// Whose guesses are counted together. An account is one, wherever it types: at the website, in an order entered by staff, in a trial. What its
/// API keys type is counted apart, all its keys together: so that a mistake of the person does not stop the software that uses a key, and more
/// keys give no more guesses. What a website server types for its buyers and what the software of the shop types are two counts.
#[derive(Clone)]
pub struct Typist {
    key: String,
    /// The account whose API key it is, for what is typed for no buyer.
    software: Option<String>,
}

impl Typist {
    pub fn of(principal: &Principal) -> Self {
        let user = principal.user_id();
        match principal.api_key_id() {
            Some(_) => Typist {
                key: format!("codes:website:{user}"),
                software: Some(format!("codes:software:{user}")),
            },
            None => Typist { key: format!("codes:user:{user}"), software: None },
        }
    }

    /// Somebody who is not signed in. `key` names the network address; nobody can read the address back from it.
    pub fn stranger(key: String) -> Self {
        Typist { key, software: None }
    }

    /// `buyer`: for whom a website server asks, when known.
    pub fn guesser<'a>(&'a self, buyer: Option<&'a str>) -> Guesser<'a> {
        match (&self.software, buyer) {
            (None, _) => Guesser::one(&self.key),
            (Some(_), Some(_)) => Guesser::server(&self.key, buyer),
            (Some(software), None) => Guesser::server(software, None),
        }
    }
}

impl std::fmt::Debug for Typist {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Typist").field("many", &self.software.is_some()).finish_non_exhaustive()
    }
}

/// Who types codes. Its `Debug` output hides the key.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct Guesser<'a> {
    /// The same for the same account, network address or API key. No address in it can be read back.
    pub key: &'a str,
    /// Software with an API key, for many people: allow far more.
    pub many: bool,
    /// Which buyer of a website server, when known: so that one who guesses does not lock out the others. Like `key`, nothing in it can be read
    /// back. `None` with `many`: software of the shop itself, such as that of its tills.
    pub buyer: Option<&'a str>,
}

impl<'a> Guesser<'a> {
    /// One person or address, named by `key`.
    pub fn one(key: &'a str) -> Self {
        Guesser { key, many: false, buyer: None }
    }

    /// A server that asks for all its buyers, `buyer` among them.
    pub fn server(key: &'a str, buyer: Option<&'a str>) -> Self {
        Guesser { key, many: true, buyer }
    }
}

impl std::fmt::Debug for Guesser<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Guesser").field("many", &self.many).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DiscountLine {
    pub variant_id: Uuid,
    pub product_id: Uuid,
    pub quantity: i64,
    /// What the buyer would pay for the line without discounts, tax included.
    pub amount_minor: i64,
    /// What this buyer would pay for as many before any promotion, tax included: without the temporary price that holds now, and without the prices of
    /// their loyalty tier. `None`: no such price holds.
    pub before_minor: Option<i64>,
    /// Set when this buyer pays the prices of their loyalty tier: what everyone else pays for as many now, tax included. The law values a gift at its
    /// market price, so at this one.
    pub everyone_minor: Option<i64>,
    /// The price comes from a price list agreed with the buyer or their group, not the one for everyone. `false` for the prices of a loyalty tier:
    /// those are a benefit, and promotions come on top.
    pub from_price_list: bool,
    /// Its category in the tax table; `None`: not known, or a bundle.
    pub tax_category: Option<String>,
}

/// The discounts of a query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DiscountAnswer {
    pub offers: Vec<DiscountOffer>,
    /// Codes that give nothing.
    pub refused: Vec<RefusedCode>,
}

impl DiscountAnswer {
    pub fn new(offers: Vec<DiscountOffer>) -> Self {
        DiscountAnswer { offers, refused: Vec::new() }
    }

    #[must_use]
    pub fn refusing(mut self, refused: Vec<RefusedCode>) -> Self {
        self.refused = refused;
        self
    }
}

/// A code that gives nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RefusedCode {
    /// As typed.
    pub code: String,
    /// A stable code of your own, such as `not_usable`, for the website to translate.
    pub reason: String,
}

impl RefusedCode {
    pub fn new(code: impl Into<String>, reason: impl Into<String>) -> Self {
        RefusedCode { code: code.into(), reason: reason.into() }
    }
}

/// How a discount is taken off.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reduction {
    /// A percentage or an amount, with a cap, on some lines of the query (from 0; `None`: all), shared out to them by amount.
    Share { discount: modules_money::Discount, lines: Option<Vec<usize>> },
    /// Exactly this much off each of these lines, already shared out.
    Lines(Vec<(usize, i64)>),
}

/// A discount. Never lowers anything below 0. The order keeps a copy of everything here.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DiscountOffer {
    pub code: Option<String>,
    /// Shown to the buyer, at most 200 characters.
    pub label: String,
    /// Your own name of it, at most 100 characters: it comes back in [`AppliedDiscount`].
    pub reference: Option<String>,
    /// How it was worked out, for the buyer and the staff, at most 500 characters.
    pub explanation: Option<String>,
    /// What it was worked out on.
    pub base_minor: Option<i64>,
    pub reduction: Reduction,
}

impl DiscountOffer {
    pub fn new(label: impl Into<String>, discount: modules_money::Discount) -> Self {
        DiscountOffer::reducing(label, Reduction::Share { discount, lines: None })
    }

    pub fn reducing(label: impl Into<String>, reduction: Reduction) -> Self {
        DiscountOffer {
            code: None,
            label: label.into(),
            reference: None,
            explanation: None,
            base_minor: None,
            reduction,
        }
    }

    #[must_use]
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    #[must_use]
    pub fn with_reference(mut self, reference: impl Into<String>) -> Self {
        self.reference = Some(reference.into());
        self
    }

    #[must_use]
    pub fn explained(mut self, explanation: impl Into<String>, base_minor: i64) -> Self {
        self.explanation = Some(explanation.into());
        self.base_minor = Some(base_minor);
        self
    }
}

/// A discount an order has, or is about to have.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AppliedDiscount {
    pub reference: Option<String>,
    pub code: Option<String>,
    /// What it took off, tax included.
    pub amount_minor: i64,
    pub base_minor: Option<i64>,
    /// It lowered the delivery fee, not the goods.
    pub on_shipping: bool,
}

impl AppliedDiscount {
    /// `amount_minor` off the goods.
    pub fn new(reference: Option<String>, amount_minor: i64, base_minor: Option<i64>) -> Self {
        AppliedDiscount { reference, code: None, amount_minor, base_minor, on_shipping: false }
    }
}

/// The discounts an order uses.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct DiscountUse<'a> {
    pub org_id: OrgId,
    pub currency: Currency,
    pub customer_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    /// What the buyer pays for the whole order.
    pub total_minor: i64,
    pub discounts: &'a [AppliedDiscount],
}

impl<'a> DiscountUse<'a> {
    /// Of an order of a guest.
    pub fn new(
        org_id: OrgId,
        currency: Currency,
        total_minor: i64,
        discounts: &'a [AppliedDiscount],
    ) -> Self {
        DiscountUse { org_id, currency, customer_id: None, user_id: None, total_minor, discounts }
    }
}

/// The parcel of an order.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Parcel<'a> {
    pub carrier: Option<&'a str>,
    pub tracking_code: Option<&'a str>,
    /// When the goods left the shop, for a carrier that says so late; `None`: now. Never before the order was placed nor in the future: such a
    /// moment is moved to the nearest one that can be true.
    pub left_at: Option<Timestamp>,
}

impl<'a> Parcel<'a> {
    pub fn new(carrier: Option<&'a str>, tracking_code: Option<&'a str>) -> Self {
        Parcel { carrier, tracking_code, left_at: None }
    }

    #[must_use]
    pub fn left_at(mut self, at: Timestamp) -> Self {
        self.left_at = Some(at);
        self
    }
}

/// How a buyer shows that an order is theirs.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum BuyerProof<'a> {
    /// The signed-in person themselves: take the id from their own session, never from the request.
    Account { user_id: Uuid, order_id: Uuid },
    /// The number of the order and the key its buyer got.
    Key { number: &'a str, access_key: &'a str },
}

/// Cash collected for an order.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct CollectedCash<'a> {
    /// Your own key of this collection, 1 to 100 letters, digits, `-`, `_`, `.` and `:`.
    pub key: &'a str,
    pub amount_minor: i64,
    pub currency: Currency,
    /// Shown to staff next to the payment, at most 500 characters.
    pub note: Option<&'a str>,
}

impl<'a> CollectedCash<'a> {
    pub fn new(key: &'a str, amount_minor: i64, currency: Currency) -> Self {
        CollectedCash { key, amount_minor, currency, note: None }
    }

    #[must_use]
    pub fn with_note(mut self, note: &'a str) -> Self {
        self.note = Some(note);
        self
    }
}

/// What to tell the buyer of an order.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct BuyerMessage<'a> {
    /// Declared by your module with `Notifier::declare`.
    pub kind: NotificationKind,
    pub mail: MailTemplate,
    /// Names this one message among those of its kind.
    pub key: &'a str,
}

impl<'a> BuyerMessage<'a> {
    pub fn new(kind: NotificationKind, mail: MailTemplate, key: &'a str) -> Self {
        BuyerMessage { kind, mail, key }
    }
}

/// An order. No contact data: its buyer is `customer_id`, and the address is for the module that delivers.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OrderInfo {
    pub id: Uuid,
    pub number: String,
    pub org_id: Uuid,
    pub customer_id: Option<Uuid>,
    /// The account that bought; `None` too when the order no longer says whose it was.
    pub user_id: Option<Uuid>,
    /// `pending`, `confirmed`, `preparing`, `shipped`, `delivered`, `completed` or `cancelled`.
    pub status: String,
    /// `unpaid`, `partially_paid`, `paid`, `partially_refunded` or `refunded`.
    pub payment_status: String,
    pub delivery_status: String,
    pub currency: Currency,
    pub goods_minor: i64,
    pub discount_minor: i64,
    pub shipping_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
    pub paid_minor: i64,
    pub refunded_minor: i64,
    pub returned_minor: i64,
    /// The day whose tax rates were used, and whether they are final (since the tax arose) or an estimate.
    pub taxed_on: Date,
    pub tax_final: bool,
    pub payment_method: String,
    /// `false`: goods in it may not be paid in cash (alcohol sold online), so [`Orders::collected`] refuses.
    pub cash_allowed: bool,
    /// What the buyer still has to pay now.
    pub due_minor: i64,
    /// The way to deliver the buyer chose, by its name and its [`ShippingRate::code`]. No code: nothing has to be delivered, or the order is older
    /// than this field; `manual`: staff typed the fee.
    pub shipping_method: String,
    pub shipping_code: Option<String>,
    /// The buyer fetches the goods.
    pub pickup: bool,
    pub placed_at: Timestamp,
    /// The buyer was told, before they ordered, to get the goods between these days (in Vietnam); `None`: nothing was said.
    pub promised: Option<(Date, Date)>,
    /// The buyer was told that it is late ([`Orders::told_late`]).
    pub late_told: bool,
    /// When the goods left the shop.
    pub shipped_at: Option<Timestamp>,
    /// When the buyer got the goods, not when somebody recorded it.
    pub delivered_at: Option<Timestamp>,
    pub ship_to: Option<ShipTo>,
    /// The last time `ship_to` was corrected after the order was placed: whoever was given the address before that has the old one.
    pub address_changed_at: Option<Timestamp>,
    /// One per thing sold and tax rate: bundles taken apart, the delivery fee last.
    pub parts: Vec<PartInfo>,
}

/// Where an order goes. Its `Debug` output hides the personal data.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShipTo {
    pub name: String,
    pub phone: Option<String>,
    pub country: String,
    pub province_code: String,
    pub province_name: String,
    pub commune_code: String,
    pub commune_name: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PartInfo {
    pub id: Uuid,
    /// `None`: the delivery fee.
    pub variant_id: Option<Uuid>,
    /// `physical`, `service` or `shipping`.
    pub kind: String,
    pub sku: String,
    pub name: String,
    pub label: String,
    pub unit: String,
    pub quantity: i64,
    pub returned_quantity: i64,
    pub tax_category: Option<String>,
    /// `8%`, `not_subject`, `not_declared`; empty: the goods have no tax category, so tax was not worked out.
    pub tax_rate: String,
    /// Before discounts, tax included.
    pub amount_minor: i64,
    pub discount_minor: i64,
    pub net_minor: i64,
    pub tax_minor: i64,
    pub total_minor: i64,
}

// Tự viết thay vì derive: `{:?}` trong một dòng log không được in tên, số điện thoại, địa chỉ.
impl std::fmt::Debug for OrderInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrderInfo")
            .field("id", &self.id)
            .field("number", &self.number)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for BuyerProof<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuyerProof").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ShipTo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShipTo").finish_non_exhaustive()
    }
}
