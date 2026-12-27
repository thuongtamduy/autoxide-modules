//! Sản phẩm: kiểu dữ liệu, đọc. Tạo ở `products_new.rs`, sửa ở `products_edit.rs`, thùng rác ở `products_trash.rs`.
//!
//! Một sản phẩm là MỘT khối ([`ProductFull`]): dòng sản phẩm, chữ, biến thể, giá, danh mục, ảnh. `updated_at` của dòng sản phẩm là
//! phiên bản của cả khối; mọi lệnh ghi khoá dòng đó trước.

use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::trash::Trash;
use autoxide_kernel::db::{AcceptedBy, Col, Executor, Queries, Tenant};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Outbox;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::attributes::values::{self, ValueFull};
use crate::bundles::{self, Component};
use crate::config::Shops;
use crate::digital::{self, DigitalFile};
use crate::entity::{
    Price, Product, ProductCategory, ProductImage, ProductText, ProductTextLine, Variant,
};
use crate::events::{NameSnapshot, PriceSnapshot, ProductSnapshot, VariantSnapshot};
use crate::images::ProductImages;
use crate::options::{self, Choice, OptionInput, ProductOption};
use crate::permissions::CATALOG_READ;
use crate::prices::{self, PriceInput};
use crate::readiness::evaluate;
use crate::related::{self, Related};
use crate::rules::applied::Conditions;
use crate::seo::edit::Alts;
use crate::stock::StockChoice;
use crate::variants_facts::FactChanges;
use crate::variants_warranty::Warranty;
use crate::{scope, tree};

/// Số biến thể tối đa của một sản phẩm.
pub(crate) const VARIANTS_MAX: usize = 100;
/// Số danh mục, số ảnh tối đa của một sản phẩm.
pub(crate) const CATEGORIES_MAX: usize = 20;
pub(crate) const IMAGES_MAX: usize = 20;
pub(crate) const SUMMARY_MAX: usize = 1000;
pub(crate) const DESCRIPTION_MAX: usize = 20_000;
pub(crate) const UNIT_MAX: usize = 30;
/// Số biến thể mỗi lần đọc giá.
const PRICES_PER_QUERY: usize = 5_000;

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<Col<Product, Uuid>> = None;

/// Loại sản phẩm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Physical,
    Digital,
    Service,
    /// Combo: gồm biến thể của các sản phẩm khác (`bundles.rs`).
    Bundle,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Physical => "physical",
            Kind::Digital => "digital",
            Kind::Service => "service",
            Kind::Bundle => "bundle",
        }
    }

    pub(crate) fn parse(kind: &str) -> Option<Kind> {
        [Kind::Physical, Kind::Digital, Kind::Service, Kind::Bundle]
            .into_iter()
            .find(|known| known.as_str() == kind)
    }
}

/// Trạng thái bán.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    /// Chưa bán bao giờ.
    Draft,
    /// Đang bán, website thấy.
    Active,
    /// Đã ngừng bán.
    Inactive,
}

impl Status {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Status::Draft => "draft",
            Status::Active => "active",
            Status::Inactive => "inactive",
        }
    }

    pub(crate) fn parse(status: &str) -> Option<Status> {
        [Status::Draft, Status::Active, Status::Inactive]
            .into_iter()
            .find(|known| known.as_str() == status)
    }
}

/// Biến thể kèm lựa chọn đã đọc và giá (sắp theo tiền tệ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VariantFull {
    pub row: Variant,
    pub choice: Choice,
    pub prices: Vec<Price>,
}

impl VariantFull {
    pub(crate) fn price_in(&self, currency: Currency) -> Option<&Price> {
        self.prices.iter().find(|price| price.currency == currency.code())
    }

    /// Giá người mua trả được bằng `currency` (`prices::chargeable`).
    pub(crate) fn sale_price(&self, currency: Currency) -> Option<&Price> {
        self.price_in(currency).filter(|price| prices::chargeable(currency, price.tax_included))
    }
}

/// Cả khối của một sản phẩm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProductFull {
    pub product: Product,
    pub options: Vec<ProductOption>,
    /// Sắp theo ngôn ngữ.
    pub texts: Vec<ProductText>,
    /// Sắp theo thứ tự tuỳ chọn và giá trị đã khai.
    pub variants: Vec<VariantFull>,
    /// Danh mục chính trước.
    pub category_ids: Vec<Uuid>,
    pub image_file_ids: Vec<Uuid>,
    /// Giá trị thuộc tính của sản phẩm và của từng biến thể. Chỉ [`assemble_one`] đọc; đọc theo lô thì để trống (mỗi
    /// sản phẩm tới 256 KB).
    pub attributes: Vec<ValueFull>,
    /// Thành phần, khi nó là combo. Chỉ [`assemble_one`] đọc.
    pub components: Vec<Component>,
    /// Mọi phiên bản file, khi nó là hàng số. Chỉ [`assemble_one`] đọc. Tên và ID file: chỉ `digital/http.rs` được trả ra.
    pub digital: Vec<DigitalFile>,
    /// Gợi ý mua kèm. Chỉ [`assemble_one`] đọc.
    pub related: Related,
    /// Chữ mô tả của các ảnh có đặt.
    pub image_alts: BTreeMap<Uuid, Alts>,
    /// `product.warranty` đã đọc.
    pub warranty: Option<Warranty>,
}

impl ProductFull {
    pub(crate) fn is_active(&self) -> bool {
        self.product.status == Status::Active.as_str()
    }

    pub(crate) fn sort_variants(&mut self) {
        let options = &self.options;
        self.variants.sort_by_cached_key(|variant| {
            (options::rank(options, &variant.choice), variant.row.id)
        });
    }

    pub(crate) fn snapshot(&self) -> ProductSnapshot {
        let names = self.texts.iter().map(|text| NameSnapshot {
            locale: text.locale.clone(),
            name: text.name.clone(),
            slug: text.slug.clone(),
            ai_label: text.ai_label.clone(),
        });
        ProductSnapshot {
            org_id: self.product.org_id,
            kind: self.product.kind.clone(),
            status: self.product.status.clone(),
            brand_id: self.product.brand_id,
            tax_category: self.product.tax_category.clone(),
            category_ids: self.category_ids.clone(),
            variant_ids: self.variants.iter().map(|variant| variant.row.id).collect(),
            image_file_ids: self.image_file_ids.clone(),
            names: names.collect(),
        }
    }

    pub(crate) fn variant_snapshot(&self, variant: &VariantFull) -> VariantSnapshot {
        VariantSnapshot {
            org_id: self.product.org_id,
            product_id: self.product.id,
            variant_id: variant.row.id,
            sku: variant.row.sku.clone(),
            barcode: variant.row.barcode.clone(),
            options: variant.row.option_key.clone(),
            active: variant.row.active,
            track_lots: variant.row.track_lots,
            track_serials: variant.row.track_serials,
            track_expiry: variant.row.track_expiry,
            prices: variant.prices.iter().map(price_snapshot).collect(),
        }
    }
}

pub(crate) fn price_snapshot(price: &Price) -> PriceSnapshot {
    PriceSnapshot {
        currency: price.currency.clone(),
        amount_minor: price.amount_minor,
        compare_at_minor: price.compare_at_minor,
        tax_included: price.tax_included,
    }
}

/// Chữ ở một ngôn ngữ, chưa kiểm. `None`: khi sửa là giữ nguyên.
#[derive(Debug, Clone)]
pub(crate) struct TextInput {
    pub locale: String,
    pub name: String,
    pub slug: Option<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub unit: Option<String>,
    /// Nhãn AI đặt tay (`ai_label.rs`).
    pub ai_label: Option<String>,
}

/// Biến thể mới, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct VariantInput {
    pub sku: Option<String>,
    pub barcode: Option<String>,
    pub choice: Choice,
    pub active: bool,
    pub size: Size,
    pub facts: FactChanges,
    pub price: Option<PriceInput>,
}

/// Cân nặng và kích thước đóng gói, cho `shipping`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Size {
    pub weight_grams: Option<i32>,
    pub length_mm: Option<i32>,
    pub width_mm: Option<i32>,
    pub height_mm: Option<i32>,
}

#[derive(Debug, Clone)]
pub(crate) struct NewProduct {
    pub org_id: Option<Uuid>,
    pub kind: Kind,
    pub brand_id: Option<Uuid>,
    pub tax_category: Option<String>,
    pub category_ids: Vec<Uuid>,
    pub options: Vec<OptionInput>,
    pub texts: Vec<TextInput>,
    pub variants: Vec<VariantInput>,
}

/// Lọc danh sách quản trị.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProductFilter {
    pub org_id: Option<Uuid>,
    pub status: Option<Status>,
    pub kind: Option<Kind>,
    pub brand_id: Option<Uuid>,
    /// Gồm sản phẩm của mọi danh mục con.
    pub category_id: Option<Uuid>,
    /// Chuỗi rỗng: hàng chưa có nhãn thuế.
    pub tax_category: Option<String>,
    /// Đã chuẩn hoá (`text::query`): tên mọi ngôn ngữ, SKU, mã vạch.
    pub q: Option<String>,
    pub stock: Option<StockChoice>,
}

pub(crate) struct ProductService {
    pub(crate) outbox: Outbox,
    pub(crate) shops: Shops,
    pub(crate) images: ProductImages,
    pub(crate) trash: Trash,
}

impl ProductService {
    pub(crate) fn new(outbox: Outbox, shops: Shops, images: ProductImages, trash: Trash) -> Self {
        ProductService { outbox, shops, images, trash }
    }

    /// Một trang sản phẩm còn sống, mới tạo trước.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &ProductFilter,
        page: &PageRequest,
    ) -> Result<Page<ProductFull>, Error> {
        let scope = principal.scope(&CATALOG_READ, Product::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<Product>().filter(scope);
        if let Some(org) = filter.org_id {
            find = find.filter(Product::ORG_ID.eq(org));
        }
        if let Some(status) = filter.status {
            find = find.filter(Product::STATUS.eq(status.as_str().to_owned()));
        }
        if let Some(kind) = filter.kind {
            find = find.filter(Product::KIND.eq(kind.as_str().to_owned()));
        }
        if let Some(brand) = filter.brand_id {
            find = find.filter(Product::BRAND_ID.eq(Some(brand)));
        }
        if let Some(label) = &filter.tax_category {
            let label = Some(label.clone()).filter(|label| !label.is_empty());
            find = find.filter(match label {
                Some(label) => Product::TAX_CATEGORY.eq(Some(label)),
                None => Product::TAX_CATEGORY.is_null(),
            });
        }
        if let Some(category) = filter.category_id {
            let below = tree::subtree(&read, category, false).await?;
            find = find.filter(
                Product::ID.in_sub(
                    read.sub(ProductCategory::PRODUCT_ID)
                        .filter(ProductCategory::CATEGORY_ID.is_in(below)),
                ),
            );
        }
        if let Some(q) = &filter.q {
            find = find.filter(Product::SEARCH_FOLDED.contains_verbatim(q));
        }
        if let Some(stock) = filter.stock {
            find = find.filter(stock.products(&read, principal)?);
        }
        let page = find.page(Product::ID, page).await?;
        assemble_page(&read, page).await
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ProductFull, Error> {
        let read = tenant.db().read();
        let found = read.find::<Product>().filter(Product::ID.eq(id)).one().await?;
        let product = found.ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, product.org_id, || not_found(id)).await?;
        assemble_one(&read, product).await
    }

    /// Một trang thùng rác trong phạm vi đọc của người gọi.
    pub(crate) async fn list_trash(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ProductFull>, Error> {
        let scope = principal.scope(&CATALOG_READ, Product::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let page =
            read.find::<Product>().only_deleted().filter(scope).page(Product::ID, page).await?;
        assemble_page(&read, page).await
    }
}

pub(crate) async fn assemble_page<D: Queries + Sync>(
    db: &D,
    page: Page<Product>,
) -> Result<Page<ProductFull>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let data = assemble_lines(db, page.data).await?;
    Ok(Page { data, pagination: page.pagination })
}

/// Một sản phẩm, đủ mọi phần kể cả thuộc tính.
pub(crate) async fn assemble_one<D: Queries + Executor + Sync>(
    db: &D,
    product: Product,
) -> Result<ProductFull, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let id = product.id;
    let components = bundles::of_product(db, &product).await?;
    let digital = digital::of_product(db, &product).await?;
    let mut full = assemble(db, vec![product]).await?.pop().ok_or_else(|| not_found(id))?;
    full.attributes = values::of_products(db, vec![id]).await?.remove(&id).unwrap_or_default();
    full.components = components;
    full.digital = digital;
    full.related = related::of_product(db, id).await?;
    Ok(full)
}

/// Ghép các phần của từng sản phẩm, giữ thứ tự. Năm truy vấn dù bao nhiêu sản phẩm. `with_deleted`: sản phẩm trong thùng rác có
/// chữ và biến thể cũng ở đó; sản phẩm còn sống thì không phần nào ở đó.
pub(crate) async fn assemble<D: Queries + Sync>(
    db: &D,
    products: Vec<Product>,
) -> Result<Vec<ProductFull>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let find = db.find::<ProductText>().with_deleted();
    let find = find.filter(ProductText::PRODUCT_ID.is_in(ids));
    let texts = find.order_asc(ProductText::LOCALE).all().await?;
    join(db, products, texts).await
}

/// Như [`assemble`] cho danh sách: mô tả để trống, không đọc từ database.
pub(crate) async fn assemble_lines<D: Queries + Sync>(
    db: &D,
    products: Vec<Product>,
) -> Result<Vec<ProductFull>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let find = db.find::<ProductTextLine>().with_deleted();
    let find = find.filter(ProductTextLine::PRODUCT_ID.is_in(ids));
    let lines = find.order_asc(ProductTextLine::LOCALE).all().await?;
    join(db, products, lines.into_iter().map(ProductText::from).collect()).await
}

async fn join<D: Queries + Sync>(
    db: &D,
    products: Vec<Product>,
    rows: Vec<ProductText>,
) -> Result<Vec<ProductFull>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
    let mut texts: HashMap<Uuid, Vec<ProductText>> = HashMap::new();
    for row in rows {
        texts.entry(row.product_id).or_default().push(row);
    }
    let mut variants = variants_of(db, &ids).await?;
    let mut categories: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let find = db.find::<ProductCategory>().filter(ProductCategory::PRODUCT_ID.is_in(ids.clone()));
    for row in find.order_asc(ProductCategory::SORT_ORDER).all().await? {
        categories.entry(row.product_id).or_default().push(row.category_id);
    }
    let mut images: HashMap<Uuid, Vec<(Uuid, Alts)>> = HashMap::new();
    let find = db.find::<ProductImage>().filter(ProductImage::PRODUCT_ID.is_in(ids));
    for row in find.order_asc(ProductImage::SORT_ORDER).all().await? {
        let alts: Alts = options::from_json(&row.alts)?;
        images.entry(row.product_id).or_default().push((row.file_id, alts));
    }
    let full = products.into_iter().map(|product| {
        let images = images.remove(&product.id).unwrap_or_default();
        let mut full = ProductFull {
            options: options::from_json(&product.options)?,
            warranty: Warranty::read(product.warranty.as_deref())?,
            texts: texts.remove(&product.id).unwrap_or_default(),
            variants: variants.remove(&product.id).unwrap_or_default(),
            category_ids: categories.remove(&product.id).unwrap_or_default(),
            attributes: Vec::new(),
            components: Vec::new(),
            digital: Vec::new(),
            related: Related::default(),
            image_file_ids: images.iter().map(|(file, _)| *file).collect(),
            image_alts: images.into_iter().filter(|(_, alts)| !alts.is_empty()).collect(),
            product,
        };
        full.sort_variants();
        Ok(full)
    });
    full.collect()
}

/// Biến thể kèm giá của các sản phẩm `ids`. Hai truy vấn.
async fn variants_of<D: Queries + Sync>(
    db: &D,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<VariantFull>>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<Variant>().with_deleted();
    let rows = find.filter(Variant::PRODUCT_ID.is_in(ids.to_vec())).all().await?;
    let mut prices: HashMap<Uuid, Vec<Price>> = HashMap::new();
    // Theo lô: một trang 200 sản phẩm có thể có 20.000 biến thể, mà SQLite nhận tối đa 32.766 tham số mỗi câu. Trang thường một câu.
    // Không dùng câu con: nó không thấy biến thể trong thùng rác.
    let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    for chunk in ids.chunks(PRICES_PER_QUERY) {
        let find = db.find::<Price>().filter(Price::VARIANT_ID.is_in(chunk.to_vec()));
        for price in find.order_asc(Price::CURRENCY).all().await? {
            prices.entry(price.variant_id).or_default().push(price);
        }
    }
    let mut grouped: HashMap<Uuid, Vec<VariantFull>> = HashMap::new();
    for row in rows {
        let variant = VariantFull {
            choice: options::from_json(&row.options)?,
            prices: prices.remove(&row.id).unwrap_or_default(),
            row,
        };
        grouped.entry(variant.row.product_id).or_default().push(variant);
    }
    Ok(grouped)
}

impl ProductFull {
    /// Có biến thể người mua mua được: đang bật, có giá trả được bằng `currency`, và (combo) đủ thành phần đang bán. Website chỉ hiện
    /// sản phẩm như vậy. Chỉ dùng với khối đọc bằng [`assemble_one`].
    pub(crate) fn has_sellable_variant(&self, currency: Currency) -> bool {
        self.variants.iter().any(|one| {
            let priced = one.row.active && one.sale_price(currency).is_some();
            priced && self.parts_sellable(one.row.id)
        })
    }
}

/// Một thứ còn thiếu để bán được. So trước và sau một lệnh sửa theo trường + mã + số lượng, nên mỗi điều kiện phải có trường hay mã
/// riêng: gộp hai điều kiện vào một mã thì lệnh bù cái này, bỏ cái kia sẽ lọt.
#[derive(Debug, Clone)]
pub(crate) struct Missing {
    pub problem: FieldError,
    /// Số biến thể (hay thứ khác) bị thiếu.
    count: usize,
}

impl Missing {
    pub(crate) fn new(count: usize, problem: FieldError) -> Self {
        Missing { problem, count }
    }

    pub(crate) fn count(&self) -> usize {
        self.count
    }

    /// Thiếu thứ mà `before` không thiếu, hay thiếu nhiều hơn.
    pub(crate) fn worse_than(&self, before: &[Missing]) -> bool {
        let same = |old: &&Missing| {
            (&old.problem.field, &old.problem.code) == (&self.problem.field, &self.problem.code)
        };
        before.iter().find(same).is_none_or(|old| self.count > old.count)
    }
}

/// Mọi thứ còn thiếu để bán được, mỗi thứ một mã; rỗng là đủ. Đây là chỗ DUY NHẤT quyết: mở bán hỏi nó, và mọi lệnh sửa sản phẩm đang
/// bán hỏi lại nó. `conditions`: quy tắc theo luật và của cửa hàng áp dụng cho sản phẩm (`rules::applied`).
pub(crate) fn missing_for_sale(
    full: &ProductFull,
    currency: Currency,
    conditions: &Conditions,
) -> Vec<Missing> {
    let mut missing = basics_missing(full, currency);
    let problems = evaluate::problems(full, conditions, conditions.today);
    missing.extend(problems.iter().map(|one| Missing::new(one.count, one.as_field())));
    missing
}

/// Phần không phụ thuộc quy tắc nào: biến thể, giá, thành phần của combo.
pub(crate) fn basics_missing(full: &ProductFull, currency: Currency) -> Vec<Missing> {
    let mut missing = Vec::new();
    let selling: Vec<_> = full.variants.iter().filter(|variant| variant.row.active).collect();
    if selling.is_empty() {
        let problem = FieldError::new("variants", "required", "needs at least one active variant");
        missing.push(Missing::new(1, problem));
    }
    let unpriced = selling.iter().filter(|variant| variant.price_in(currency).is_none()).count();
    if unpriced > 0 {
        let problem = FieldError::new(
            "variants.price",
            "required",
            "{count} active variants have no price in {currency}",
        )
        .with_param("count", unpriced)
        .with_param("currency", currency.code());
        missing.push(Missing::new(unpriced, problem));
    }
    let untaxed = selling.iter().filter(|variant| {
        variant.price_in(currency).is_some() && variant.sale_price(currency).is_none()
    });
    let untaxed = untaxed.count();
    if untaxed > 0 {
        let problem = FieldError::new(
            "variants.price.tax_included",
            "required",
            "{count} active variants have a price without tax; a price shown to buyers in VND must include it",
        )
        .with_param("count", untaxed);
        missing.push(Missing::new(untaxed, problem));
    }
    let (empty, broken) = full.unready_bundles();
    if empty > 0 {
        let problem = FieldError::new(
            "variants.components",
            "required",
            "{count} active variants of the bundle have no components",
        )
        .with_param("count", empty);
        missing.push(Missing::new(empty, problem));
    }
    if broken > 0 {
        let problem = FieldError::new(
            "variants.components",
            "not_on_sale",
            "{count} active variants of the bundle have a component that is not on sale or no longer exists",
        )
        .with_param("count", broken);
        missing.push(Missing::new(broken, problem));
    }
    let fileless = digital::without_files(full);
    if fileless > 0 {
        let problem = FieldError::new(
            "variants.digital_files",
            "required",
            "{count} active variants of the digital product have no file to download",
        )
        .with_param("count", fileless);
        missing.push(Missing::new(fileless, problem));
    }
    missing
}

/// Sản phẩm (hay biến thể của nó) từng mở bán thì không xoá được: thông tin hàng đã đăng phải giữ (Luật TMĐT 122/2025/QH15 Điều 16
/// khoản 1 điểm d, NĐ 37/2026/NĐ-CP Điều 41 khoản 6; `docs/DECISIONS.md`).
pub(crate) fn ensure_never_on_sale(product: &Product) -> Result<(), Error> {
    if product.first_active_at.is_none() {
        return Ok(());
    }
    Err(Error::conflict(
        "catalog.was_on_sale",
        "The product has been on sale, so it and its variants cannot be deleted: what was offered must stay on record. \
         Stop selling the product, or turn the variant off.",
    ))
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.product_not_found", "There is no product `{id}`.")
        .with_param("id", id)
}
