//! The contract of `catalog` for other modules (`inventory`, `orders`, `promotions`…): only what is here may be used from
//! outside (`catalog::api::…`). Another module takes the trait when it starts —
//! `context.require::<dyn catalog::api::Catalog>()?` — and is registered after this one.
//!
//! - Every function takes many ids at once, at most [`MAX_IDS`], and costs a number of queries that does not depend on how
//!   many: never call one in a loop.
//! - Permissions are not looked at, except by [`Catalog::linkable_pages`]: the calling module checks what its caller may do.
//! - Answers come from the primary database, so they may lead to a write. They are still the state of a moment: copy the name,
//!   SKU, price and tax category into your own document (an order), do not read them again later.
//! - A price comes as it was set, with whether it includes tax. The tax of a sale is for the module that sells: compute it with
//!   `modules_money` from [`VariantInfo::tax_category`] and the day the tax arises, which is not always the day of the order.

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::Error;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Date, Timestamp};
use content::api::SiteChoice;
use uuid::Uuid;

/// Most ids per call; more is the error `catalog.too_many_ids`.
pub const MAX_IDS: usize = 500;

/// Reads products, variants and list prices.
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Catalog: Send + Sync {
    /// The variants `ids`, ordered by id, whatever the status of their product (see [`VariantInfo::sellable`]). Ids that do
    /// not exist, or whose product is in the trash, are left out; repeated ids count once.
    async fn variants(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        locale: Option<&str>,
    ) -> Result<Vec<VariantInfo>, Error>;

    /// The variants with this SKU (compared without regard to case) or this barcode, for a till or a scanner: none, one, or two
    /// when the SKU of one is the barcode of another. Then ask which; do not take the first.
    async fn variants_by_code(
        &self,
        tenant: &TenantContext,
        code: &str,
        locale: Option<&str>,
    ) -> Result<Vec<VariantInfo>, Error>;

    /// Like [`Catalog::variants_by_code`] for many codes at once, such as the lines of an order file: one answer per different
    /// code, in the order asked, with no variant when nothing has it. At most [`MAX_IDS`].
    async fn variants_by_codes(
        &self,
        tenant: &TenantContext,
        codes: &[&str],
        locale: Option<&str>,
    ) -> Result<Vec<CodeMatch>, Error>;

    /// The prices of variants when they are sold at one unit (a store, a website) at this moment, ordered by variant id: the
    /// price of the nearest unit, a temporary price before a lasting one, the price of the buyer's price list when it is lower.
    /// The website of that unit shows the same prices; a website of the whole tenant sells every product at the price of the
    /// product's own unit ([`VariantInfo::org_id`]), so ask with that one. Read them again when the buyer pays. A variant
    /// without a price in that currency, with a list price a buyer may not be charged (in VND, one without tax), whose product the unit does not have (it belongs to another branch) or that is hidden there for legal reasons, is left
    /// out: do not sell it. Whether it is on sale is [`VariantInfo::sellable`].
    ///
    /// The price of a price list may come without tax ([`ListPrice::tax_included`]). It is given only while it is lower than the price
    /// for everyone once the tax of TODAY is added; the tax of the sale may be that of another day.
    async fn list_prices(
        &self,
        tenant: &TenantContext,
        query: PriceQuery<'_>,
    ) -> Result<Vec<ListPrice>, Error>;

    /// The products `ids`, ordered by id, with their categories and every category above those: for the conditions of a
    /// promotion. Left out like in [`Catalog::variants`].
    async fn products(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<ProductInfo>, Error>;

    /// What the bundles among the variants `ids` contain, ordered by id: take these out of stock, never the bundle itself (it has
    /// no stock of its own). A variant that is not one of a bundle, does not exist or is in the trash is left out; repeated ids
    /// count once. A component may no longer exist: then the bundle is not [`VariantInfo::sellable`].
    async fn bundle_components(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<BundleInfo>, Error>;

    /// Shares amounts charged for bundles out to what is in them, for an invoice with several tax rates or the return of one item. Each
    /// component weighs what it costs alone at that unit at this moment, for everyone, times its quantity; the parts always add up to
    /// the amount, to the last unit. One answer per entry, in the order asked. An entry is left out when nothing says what its
    /// parts are: not a bundle, no components, a component without a price there, all of them free, or some priced
    /// with tax and some without while the tax is not known (another currency than VND). Ask when you sell, and keep the parts in the
    /// document: prices change.
    async fn split_bundles(
        &self,
        tenant: &TenantContext,
        query: BundleSplitQuery<'_>,
    ) -> Result<Vec<BundleParts>, Error>;

    /// What the law and the rules of the shop ask before the variants `ids` are sold, ordered by variant id: whether they may be sold
    /// today, the age of the buyer, the most of a product in one order, what to tell the buyer. Computed for this moment, so ask again
    /// when the buyer pays and refuse what is not [`SaleConditions::allowed`]; it says nothing about [`VariantInfo::sellable`]. A
    /// bundle has the ages, quantities, warnings and bans of everything in it; for origin and who is responsible, ask for its components
    /// ([`bundle_components`](Self::bundle_components)). Ids that do not exist, or whose product is in the trash, are left out; repeated
    /// ids count once.
    async fn sale_conditions(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        locale: Option<&str>,
    ) -> Result<Vec<SaleConditions>, Error>;

    /// What buyers of the digital variants among `ids` get now, ordered by variant id: copy all of it into the order when it is
    /// paid ([`DigitalPurchase`] is made from it). A variant that is not digital, does not exist or is in the trash is left out;
    /// repeated ids count once. For a bundle, ask for its components
    /// ([`bundle_components`](Self::bundle_components)). The names of the files are only for those who bought them.
    async fn digital_goods(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<DigitalGoods>, Error>;

    /// The files the owner of `purchase` may download now: of each file bought, the version bought and, when the purchase has a
    /// right to them (or the version bought was recalled), the later ones. Oldest first. Versions the seller recalled are left
    /// out, and so are the files of a product hidden for legal reasons where it was sold ([`DigitalPurchase::sold_at`]) until the
    /// restriction is lifted: the purchase keeps its right to them.
    async fn digital_downloads(
        &self,
        tenant: &TenantContext,
        purchase: DigitalPurchase<'_>,
    ) -> Result<Vec<DigitalFileInfo>, Error>;

    /// Opens the version `id` for the owner of `purchase`. Not one of [`digital_downloads`](Self::digital_downloads): the error
    /// `catalog.digital_file_not_found`; its product is hidden for legal reasons: `catalog.public_restricted` (HTTP 451), do not
    /// count the download.
    ///
    /// **This module does not know who bought what.** Before you call this, check that the caller owns the order, that it is
    /// paid and not refunded, that its days have not run out; and count the download, in a transaction of your own that refuses
    /// the one too many. Take `purchase` from your own record of the order, never from the request. Send the content through
    /// your own endpoint, with `Cache-Control: no-store`; there is no address to give away.
    async fn open_digital_file(
        &self,
        tenant: &TenantContext,
        purchase: DigitalPurchase<'_>,
        id: Uuid,
    ) -> Result<DigitalDownload, Error>;

    /// Which of `pages` a website shows now, with their names and addresses in `locale`: for links to them, such as a menu. What
    /// is hidden, not on sale, outside its dates, of another branch, without a text in `locale`, deleted or unknown is simply left
    /// out, and so is everything when the website or the language is not served: never tell a reader that an id was left out.
    /// Repeated ones count once. At most [`MAX_IDS`]. Unlike the rest of this trait it may be a moment behind: for showing only.
    async fn public_pages(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: &str,
        pages: &[PageRef],
    ) -> Result<Vec<PublicPage>, Error>;

    /// Which of `pages`, shown yet or not, `principal` may choose for a link on the websites of the unit `org_id`: those of that unit or
    /// of the units above it, that `principal` may read (`catalog.read`) or that everyone sees there in `locale` now. Treat the
    /// others as if they did not exist. At most [`MAX_IDS`].
    async fn linkable_pages(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org_id: OrgId,
        locale: &str,
        pages: &[PageRef],
    ) -> Result<Vec<PageRef>, Error>;

    /// The currency the tenant sells in (tenant setting `catalog.currency`).
    async fn currency(&self, tenant: &TenantContext) -> Result<Currency, Error>;
}

/// The events after which what [`Catalog::public_pages`] answers may be different (not the passing of time, see
/// [`PublicPage::until`]): for a cache to forget it.
// Cài đặt: tiền tố, ngôn ngữ, tiền tệ.
pub const PUBLIC_PAGE_EVENTS: &[&str] = &[
    "catalog.product_updated",
    "catalog.product_status_changed",
    "catalog.product_deleted",
    "catalog.product_restored",
    "catalog.product_purged",
    "catalog.product_stopped_by_rules",
    "catalog.variant_created",
    "catalog.variant_updated",
    "catalog.variant_deleted",
    "catalog.price_changed",
    "catalog.price_plan_changed",
    "catalog.category_updated",
    "catalog.category_deleted",
    // Nhóm mà luật cấm trưng bày: danh mục đóng, hay mở lại, ngay lúc đó.
    "catalog.category_groups_changed",
    "catalog.brand_updated",
    "catalog.brand_deleted",
    "catalog.collection_updated",
    "catalog.collection_deleted",
    "catalog.bundle_components_changed",
    "catalog.product_restricted",
    "catalog.product_restriction_lifted",
    "catalog.category_restricted",
    "catalog.category_restriction_lifted",
    "kernel.setting_changed",
];

/// A kind of public page of the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum PageKind {
    Product,
    Category,
    Brand,
    Collection,
}

impl PageKind {
    /// Every kind.
    pub const ALL: [PageKind; 4] =
        [PageKind::Product, PageKind::Category, PageKind::Brand, PageKind::Collection];

    /// `product`, `category`, `brand` or `collection`: store this.
    pub fn as_str(self) -> &'static str {
        match self {
            PageKind::Product => "product",
            PageKind::Category => "category",
            PageKind::Brand => "brand",
            PageKind::Collection => "collection",
        }
    }

    /// Reads what [`as_str`](Self::as_str) wrote; `None`: something else.
    pub fn parse(raw: &str) -> Option<Self> {
        PageKind::ALL.into_iter().find(|kind| kind.as_str() == raw)
    }
}

/// A public page of the catalog, by what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageRef {
    pub kind: PageKind,
    /// Id of the product, category, brand or collection.
    pub id: Uuid,
}

/// A page a website shows now.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublicPage {
    pub page: PageRef,
    /// Its name, plain text.
    pub name: String,
    /// Its address for an `href`: from the root of the website, language prefix included.
    pub href: String,
    /// It is shown only before this moment; `None`: no end is set.
    pub until: Option<Timestamp>,
}

/// Which list prices to read.
// `#[non_exhaustive]` + hàm dựng: thêm điều kiện sau không làm hỏng module đang gọi.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PriceQuery<'a> {
    /// The unit that sells.
    pub org_id: OrgId,
    pub currency: Currency,
    /// At most [`MAX_IDS`].
    pub variant_ids: &'a [Uuid],
    /// The price list the buyer may use; `None`: the price for everyone. This module does not check who the buyer is.
    pub price_list_id: Option<Uuid>,
}

impl<'a> PriceQuery<'a> {
    /// The prices for everyone at the unit `org_id`.
    pub fn new(org_id: OrgId, currency: Currency, variant_ids: &'a [Uuid]) -> Self {
        PriceQuery { org_id, currency, variant_ids, price_list_id: None }
    }

    /// For a buyer who may use the price list `price_list_id`. A list that is turned off or gone gives the price for everyone.
    #[must_use]
    pub fn for_price_list(mut self, price_list_id: Uuid) -> Self {
        self.price_list_id = Some(price_list_id);
        self
    }
}

/// A variant with what a document copies from its product.
// `#[non_exhaustive]`: module khác không tự dựng được, nên thêm trường sau không làm hỏng họ.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VariantInfo {
    pub id: Uuid,
    pub product_id: Uuid,
    /// The unit of the organization tree of the product; the tenant's root when every unit has it.
    pub org_id: Uuid,
    /// `physical`, `digital`, `service` or `bundle`.
    pub kind: String,
    /// The product is on sale, not hidden for legal reasons, and the variant is active; for one of a bundle, so is every component. It says nothing about the
    /// price: [`Catalog::list_prices`] must have one too.
    pub sellable: bool,
    /// The product is hidden from buyers everywhere for legal reasons: never show its name, picture or price to a buyer, also not in
    /// a cart. It is then not `sellable`.
    pub restricted: bool,
    pub sku: String,
    pub barcode: Option<String>,
    /// Name of the product in the language asked for, else in the default language, else in any.
    pub name: String,
    /// The options of the variant in that language, such as `Đỏ / M`; empty when the product has none.
    pub label: String,
    /// Unit of sale (`cái`, `hộp`…); empty when not set.
    pub unit: String,
    /// The language of `name`.
    pub locale: String,
    /// Its category in the tax table of `modules_money` (`vat.standard`…); `None`: not set. A server that does not follow Vietnamese law
    /// takes any label.
    pub tax_category: Option<String>,
    pub weight_grams: Option<i32>,
    pub length_mm: Option<i32>,
    pub width_mm: Option<i32>,
    pub height_mm: Option<i32>,
    /// What it contains, packaging excluded; `None`: not stated.
    pub net_content: Option<NetContent>,
    /// How long it keeps from the date of manufacture; `None`: not stated.
    pub shelf_life: Option<ShelfLife>,
    /// Record the lot number of what comes in and goes out. Only goods (`physical`) have these three; for a bundle, look at its
    /// components. They can change while there is stock: keep what you recorded.
    pub track_lots: bool,
    /// Record the serial number of each item.
    pub track_serials: bool,
    /// Record the expiry date of each lot or item; never without one of the two above.
    pub track_expiry: bool,
    /// The picture of the variant, else the first one of the product: a file of `files`.
    pub image_file_id: Option<Uuid>,
}

/// What has one of the codes asked for ([`Catalog::variants_by_codes`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CodeMatch {
    /// The code as asked, without the spaces around it.
    pub code: String,
    /// Ordered by id: none, one, or two when the SKU of one is the barcode of another.
    pub variants: Vec<VariantInfo>,
}

/// The net content of a variant: `count` packs of `value` `unit` each, whole numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NetContent {
    pub value: i32,
    /// `mg`, `g`, `kg`, `ml`, `l`, `m3`, `mm`, `cm`, `m`, `cm2`, `m2` or `piece`.
    pub unit: String,
    pub count: i32,
    /// All of it in `base_unit`.
    pub base_total: i64,
    /// `mg`, `ml`, `mm`, `cm2` or `piece`.
    pub base_unit: String,
}

/// How long goods keep from the date of manufacture.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShelfLife {
    pub value: i32,
    /// `day`, `month` or `year`: add it as a calendar does.
    pub unit: String,
}

/// Which versions of a file a purchase gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DigitalUpdates {
    /// The one bought.
    BoughtVersion,
    /// That one and every later one of the same file.
    NewerVersions,
}

impl DigitalUpdates {
    /// `bought_version` or `newer_versions`: store this in the order.
    pub fn as_str(self) -> &'static str {
        match self {
            DigitalUpdates::BoughtVersion => "bought_version",
            DigitalUpdates::NewerVersions => "newer_versions",
        }
    }

    /// Reads what [`as_str`](Self::as_str) wrote; `None`: something else.
    pub fn parse(raw: &str) -> Option<Self> {
        [DigitalUpdates::BoughtVersion, DigitalUpdates::NewerVersions]
            .into_iter()
            .find(|one| one.as_str() == raw)
    }
}

/// What a buyer of a digital variant gets, as it is sold at this moment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DigitalGoods {
    pub variant_id: Uuid,
    /// How many times the purchase may be downloaded; `None`: no limit.
    pub max_downloads: Option<i32>,
    /// For how many days from the payment; `None`: no limit.
    pub valid_days: Option<i32>,
    pub updates: DigitalUpdates,
    /// The files, in the order they were added. Empty: nothing to deliver, so do not sell it.
    pub files: Vec<DigitalFileInfo>,
}

/// One version of a file sold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DigitalFileInfo {
    /// Id of this version: what an order keeps.
    pub id: Uuid,
    pub variant_id: Uuid,
    /// The same for every version of one file.
    pub item_id: Uuid,
    pub version: i32,
    /// Show it only to those who bought it, like the rest.
    pub name: String,
    pub content_type: String,
    pub size_bytes: i64,
    /// SHA-256 of the content, in hexadecimal.
    pub sha256: String,
}

/// What an order kept of the [`DigitalGoods`] it sold.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct DigitalPurchase<'a> {
    /// The [`DigitalFileInfo::id`] of the files when it was paid, at most [`MAX_IDS`].
    pub file_ids: &'a [Uuid],
    /// The terms it was sold under, not those of today.
    pub updates: DigitalUpdates,
    /// The unit whose website or shop sold it; `None`: not said.
    pub org_id: Option<OrgId>,
}

impl<'a> DigitalPurchase<'a> {
    pub fn new(file_ids: &'a [Uuid], updates: DigitalUpdates) -> Self {
        DigitalPurchase { file_ids, updates, org_id: None }
    }

    /// Sold at the unit `org_id`: a product hidden for legal reasons on the websites of some units only stays available to those
    /// who bought it elsewhere. Not said: any such restriction stops the download.
    pub fn sold_at(mut self, org_id: OrgId) -> Self {
        self.org_id = Some(org_id);
        self
    }
}

/// A file sold, opened to send to its buyer.
#[non_exhaustive]
pub struct DigitalDownload {
    pub info: DigitalFileInfo,
    pub content: ByteStream,
}

/// The price of one unit of a variant at the unit that sells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListPrice {
    pub variant_id: Uuid,
    pub currency: Currency,
    /// In the smallest unit of the currency.
    pub amount_minor: i64,
    /// The higher price shown crossed out, for display only: one really charged.
    pub compare_at_minor: Option<i64>,
    /// While a temporary price applies: the lasting price this buyer would pay here without any temporary price (the price really charged
    /// before it, when that is higher), tax included. Whoever limits how far a price may go down measures from it, not from
    /// `compare_at_minor`, which can be missing. `None`: the price is a lasting one.
    pub regular_minor: Option<i64>,
    /// Whether `amount_minor` includes tax.
    pub tax_included: bool,
    /// The price list it comes from; `None`: the price for everyone (also when the list has none that is lower).
    pub price_list_id: Option<Uuid>,
    /// For a temporary price: from this moment another price applies. A price without tax can stop applying before, on the day a tax rate
    /// changes.
    pub ends_at: Option<Timestamp>,
}

/// What one variant of a bundle contains.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BundleInfo {
    /// The variant of the bundle.
    pub variant_id: Uuid,
    /// In display order, never a variant of another bundle. Empty while the seller has not chosen them (a draft).
    pub components: Vec<BundleComponent>,
}

/// A component of a bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BundleComponent {
    pub variant_id: Uuid,
    /// How many of it ONE bundle has, 1 to 1000: multiply by the number of bundles.
    pub quantity: i32,
}

/// Amounts charged for bundles, to share out to their components.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct BundleSplitQuery<'a> {
    /// The unit that sells.
    pub org_id: OrgId,
    pub currency: Currency,
    /// At most [`MAX_IDS`].
    pub bundles: &'a [BundleAmount],
}

impl<'a> BundleSplitQuery<'a> {
    pub fn new(org_id: OrgId, currency: Currency, bundles: &'a [BundleAmount]) -> Self {
        BundleSplitQuery { org_id, currency, bundles }
    }
}

/// An amount charged for a bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleAmount {
    /// The variant of the bundle.
    pub variant_id: Uuid,
    /// The whole line: price times number of bundles, after discounts. Negative for a refund.
    pub amount_minor: i64,
}

/// An amount shared out to the components of a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BundleParts {
    /// The variant of the bundle.
    pub variant_id: Uuid,
    /// In display order.
    pub parts: Vec<BundlePart>,
}

/// The part of one component.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BundlePart {
    pub variant_id: Uuid,
    /// How many of it ONE bundle has.
    pub quantity: i32,
    /// For all of it in all the bundles of the line, in the basis (with or without tax) of the amount shared out.
    pub amount_minor: i64,
    pub tax_category: Option<String>,
}

/// What must be true, asked or told when a variant is sold.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SaleConditions {
    pub variant_id: Uuid,
    pub product_id: Uuid,
    /// `false`: it may not be sold today (prohibited, hidden for legal reasons, or a required document has expired), even if its product is still on sale
    /// because the daily check has not reached it yet.
    pub allowed: bool,
    /// The buyer must be at least this old.
    pub min_age: Option<i32>,
    /// Visitors state their name and age before they see it online; the buyer gives their name, their address and a way to pay without cash.
    pub age_declaration: bool,
    /// An order placed online may not be paid in cash, on delivery included.
    pub no_cash: bool,
    /// Most of the PRODUCT in one order, all its variants together.
    pub max_per_order: Option<i64>,
    /// Sentences the buyer must see, in the language asked for, else in Vietnamese.
    pub statements: Vec<String>,
    /// Origin of the goods; `None`: not stated (a service, goods the law frees from labels).
    pub origin: Option<String>,
    /// Who is responsible for the goods, with the address below.
    pub responsible_name: Option<String>,
    pub responsible_address: Option<String>,
    /// From this day it may no longer be sold, when a rule already says so.
    pub prohibited_from: Option<Date>,
    /// Codes of the groups of goods of the law pack it belongs to, in alphabetical order (`label-07`: alcohol); for a bundle, those of everything in
    /// it. For laws other than those on selling, such as on promotions. Empty when its categories are in no group or the server follows no pack.
    pub groups: Vec<String>,
}

/// What the conditions of a promotion look at.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProductInfo {
    pub id: Uuid,
    /// The unit of the organization tree of the product; the tenant's root when every unit has it.
    pub org_id: Uuid,
    /// `physical`, `digital`, `service` or `bundle`.
    pub kind: String,
    /// `draft`, `active` (on sale) or `inactive`.
    pub status: String,
    /// It is hidden from buyers everywhere for legal reasons, whatever its status: show nothing of it to a buyer.
    pub restricted: bool,
    pub brand_id: Option<Uuid>,
    /// Its categories, the main one first.
    pub category_ids: Vec<Uuid>,
    /// Its categories and all the categories above them, ordered by id.
    pub category_ids_with_parents: Vec<Uuid>,
    /// Its variants, inactive ones included.
    pub variant_ids: Vec<Uuid>,
}
