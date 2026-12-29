//! Đọc công khai cho website, không cần đăng nhập. Danh sách chỉ có sản phẩm ĐANG BÁN; hàng ngừng bán còn trang riêng của nó
//! (`seo::KEEP_STOPPED_PAGES`). Sản phẩm phải có chữ ở ngôn ngữ hỏi, có ít nhất một biến thể đang
//! bật có giá ở tiền tệ bán; biến thể tắt hay chưa có giá không hiện. Không rơi về ngôn ngữ khác.
//!
//! Website (theo `site` hay tên miền) thấy dữ liệu của nút mình và các nút trên: `content` tra, khách khai một chỗ ở
//! `content.sites`. Danh mục ẩn thì mọi thứ dưới nó cũng không có trang.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{AcceptedBy, Cond, Executor, Queries, Sub, Tenant, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page as Rows, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use content::api::{Content, SiteAddresses, SiteChoice, SiteScope};
use uuid::Uuid;

use crate::addresses::{Address, Page, Place};
use crate::attributes::definitions::AttributeFull;
use crate::attributes::filter::{self, Asked, Picked};
use crate::bundles;
use crate::categories::texts_of;
use crate::config::{Shop, Shops, canonical, is_locale};
use crate::entity::{
    Brand, Category, CategoryText, Price, Product, ProductCategory, ProductText, Variant,
};
use crate::images::{ProductImages, Urls};
use crate::price_plans::resolve::{self, Listed, Place as SellingPlace, Prices};
use crate::price_spans::{self, PriceRange, PriceSpan};
use crate::products::{Kind, ProductFull, Status, assemble_lines, assemble_one};
use crate::restrictions::{self, Hidden};
use crate::rules::display::undisplayed;
use crate::rules::shown::{self, Shown};
use crate::seo::former::Redirect;
use crate::{attributes, prices, search, seo, tree, variants_label};

/// Một request công khai đã tra: website, ngôn ngữ, tiền tệ.
#[derive(Debug, Clone)]
pub(crate) struct View {
    /// Các nút website thấy; `None`: cả khách.
    pub units: Option<Vec<Uuid>>,
    /// Thứ đang bị ẩn vì lý do pháp lý ở website này, đọc một lần cho cả request.
    pub hidden: Hidden,
    /// Nơi bán, để tính giá.
    place: SellingPlace,
    pub locale: String,
    /// Tiền tố của từng loại trang và ngôn ngữ không có tiền tố.
    pub address: Address,
    /// Quy ước địa chỉ của `content` ở website này, để địa chỉ cũ ở đây nhường nó.
    pub neighbour: SiteAddresses,
    /// Khoá của website trong `content.sites`, địa chỉ của nó (không `/` cuối; `None`: chưa đặt).
    pub site_key: Option<String>,
    pub site_url: Option<String>,
    /// Ngôn ngữ mặc định của danh mục hàng: tên tuỳ chọn thiếu bản dịch thì lấy ở đây.
    pub fallback: String,
    pub currency: Currency,
    /// Các ngôn ngữ website phục vụ, cho bản dịch.
    pub locales: Vec<String>,
    /// Khách và cấu hình, để tính điều kiện bán (`rules::shown`).
    pub tenant: TenantContext,
    pub shop: Shop,
}

impl View {
    pub(crate) fn sees(&self, org: Uuid) -> bool {
        self.units.as_ref().is_none_or(|units| units.contains(&org))
    }

    pub(crate) fn place(&self, page: Page, slug: &str, locale: &str) -> Place {
        self.address.place(page, slug, locale)
    }

    /// Như view này, ở ngôn ngữ `locale`.
    pub(crate) fn in_locale(&self, locale: &str) -> View {
        View { locale: locale.to_owned(), ..self.clone() }
    }

    /// Như view này, ở một website thấy đúng các nút `units`: lệnh ẩn vì pháp lý cũng là của các nút đó.
    pub(crate) async fn in_units<D: Queries + Executor + Sync>(
        self,
        db: &D,
        units: Vec<Uuid>,
    ) -> Result<View, Error>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let law = undisplayed(db, &self.tenant, &self.shop, Some(&units)).await?;
        let hidden = Hidden::at(db, self.tenant.id(), Some(&units)).await?.and(law);
        let place = SellingPlace::Unit(units.clone());
        Ok(View { place, units: Some(units), hidden, ..self })
    }

    /// Sản phẩm có trang riêng: đang bán, đã ngừng bán mà trang còn giữ, hay combo đang mở bán mà lúc này không mua được. Danh sách, tìm kiếm và sitemap chỉ dùng
    /// [`on_sale`](Self::on_sale).
    pub(crate) fn has_page(&self, read: &TenantRead<'_>) -> Cond<Product> {
        let shown = self.on_sale(read, None, &[]);
        let mut kept = Cond::any().with(
            Cond::all()
                .with(Product::STATUS.eq(Status::Active.as_str().to_owned()))
                .with(Product::KIND.eq(Kind::Bundle.as_str().to_owned())),
        );
        if seo::KEEP_STOPPED_PAGES {
            kept = kept.with(Product::STATUS.eq(Status::Inactive.as_str().to_owned()));
        }
        // Không đòi biến thể bán được: ngừng bán rồi thì giá, biến thể có thể đã bỏ.
        let texts = read.sub(ProductText::ID).filter(ProductText::LOCALE.eq(self.locale.clone()));
        let mut stopped =
            Cond::all().with(kept).with(Product::ID.exists_in(texts, ProductText::PRODUCT_ID));
        if let Some(units) = &self.units {
            stopped = stopped.with(Product::ORG_ID.is_in(units.clone()));
        }
        if let Some(open) = self.hidden.open_products(read) {
            stopped = stopped.with(open);
        }
        Cond::any().with(shown).with(stopped)
    }

    /// Biến thể người mua mua được: đang bật, có giá trả được ở tiền tệ bán, và (combo) mọi thành phần đang bán.
    pub(crate) fn sellable<D: Queries>(&self, read: &D) -> Cond<Variant>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let mut priced =
            read.sub(Price::ID).filter(Price::CURRENCY.eq(self.currency.code().to_owned()));
        // Cùng luật với `VariantFull::sale_price`: khách đổi tiền tệ bán thì giá chưa gồm thuế có sẵn không được hiện ra.
        if !prices::untaxed_allowed(self.currency) {
            priced = priced.filter(Price::TAX_INCLUDED.eq(true));
        }
        let sold = Cond::all()
            .with(Variant::ACTIVE.eq(true))
            .with(Variant::ID.exists_in(priced, Price::VARIANT_ID))
            .with(!bundles::has_broken_part(read, self.units.as_deref(), &self.hidden));
        if self.units.is_some() {
            return sold;
        }
        // Website của cả khách không xét nút của món: combo có món ngoài tầm với thì không có dòng giá (`price_spans::sync`).
        let priced = read.sub(PriceSpan::ID).filter(PriceSpan::WHOLE.eq(false));
        let priced = priced.filter(PriceSpan::AT_HOME.ne(false));
        sold.with(Variant::ID.exists_in(priced, PriceSpan::VARIANT_ID))
    }

    /// Sản phẩm website này hiện ở ngôn ngữ này, có một biến thể mua được đạt mọi điều kiện `picked`. `q`: chữ tìm (`search.rs`).
    pub(crate) fn on_sale<D: Queries>(
        &self,
        read: &D,
        q: Option<&str>,
        picked: &[Picked],
    ) -> Cond<Product>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        if picked.is_empty() {
            let offer = price_spans::on_offer(read, self, Product::ID);
            return self.offered(read, q).with(offer);
        }
        let variants = read
            .sub(Variant::ID)
            .filter(self.sellable(read))
            .filter(filter::matching(read, picked));
        self.offered(read, q).with(Product::ID.exists_in(variants, Variant::PRODUCT_ID))
    }

    /// Phần của [`on_sale`](Self::on_sale) không nói về biến thể: đang mở bán, có chữ ở ngôn ngữ này (khớp `q`), của nút website thấy.
    pub(crate) fn offered<D: Queries>(&self, read: &D, q: Option<&str>) -> Cond<Product>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        self.on_shelf(read)
            .with(Product::ID.exists_in(self.texts(read, q), ProductText::PRODUCT_ID))
    }

    /// Đang mở bán, của nút website thấy, không bị ẩn vì lý do pháp lý: thứ đọc được ngay ở dòng sản phẩm.
    pub(crate) fn on_shelf<D: Queries>(&self, read: &D) -> Cond<Product>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let mut shown = Cond::all().with(Product::STATUS.eq(Status::Active.as_str().to_owned()));
        if let Some(units) = &self.units {
            shown = shown.with(Product::ORG_ID.is_in(units.clone()));
        }
        match self.hidden.open_products(read) {
            Some(open) => shown.with(open),
            None => shown,
        }
    }

    /// Chữ ở ngôn ngữ đang hỏi, khớp `q`.
    pub(crate) fn texts<D: Queries>(&self, read: &D, q: Option<&str>) -> Sub<ProductText, Uuid>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let texts = read.sub(ProductText::ID).filter(ProductText::LOCALE.eq(self.locale.clone()));
        match q {
            Some(q) => texts.filter(search::matching(q)),
            None => texts,
        }
    }
}

/// Lọc danh sách công khai.
#[derive(Debug, Clone, Default)]
pub(crate) struct PublicFilter {
    /// Gồm sản phẩm của các danh mục con đang hiện.
    pub category_id: Option<Uuid>,
    pub brand_id: Option<Uuid>,
    /// Đã chuẩn hoá (`text::query`).
    pub q: Option<String>,
    /// Thuộc tính và tuỳ chọn (`attributes::filter`).
    pub attributes: Vec<Asked>,
    /// Khoảng giá, ở tiền tệ bán.
    pub prices: PriceRange,
    /// Chỉ hàng còn ở kho mà website này lấy được (`stock.rs`).
    pub in_stock: bool,
}

/// Một danh mục đang hiện, trong ngôn ngữ hỏi.
#[derive(Debug, Clone)]
pub(crate) struct PublicCategory {
    pub category: Category,
    pub text: CategoryText,
}

/// Các sản phẩm của một danh sách công khai, kèm thứ cần để hiện chúng.
#[derive(Default)]
pub(crate) struct Listing {
    pub products: Vec<ProductFull>,
    pub brands: HashMap<Uuid, Brand>,
    pub prices: Prices,
    /// Tuổi tối thiểu của sản phẩm nào có quy định.
    pub age_gates: HashMap<Uuid, shown::AgeGate>,
    /// Danh sách đang lọc biến thể: chỉ giá của các biến thể này được hiện. `None`: mọi biến thể.
    pub fits: Option<HashSet<Uuid>>,
}

/// Trang sản phẩm.
pub(crate) struct PublicProduct {
    pub full: ProductFull,
    /// Định nghĩa của các thuộc tính hiện được mà sản phẩm có, theo thứ tự hiển thị.
    pub attributes: Vec<AttributeFull>,
    pub brand: Option<Brand>,
    /// Từ danh mục gốc xuống danh mục chính; rỗng khi nó không hiện.
    pub breadcrumbs: Vec<PublicCategory>,
    /// Các ngôn ngữ khác có trang này: (ngôn ngữ, địa chỉ).
    pub translations: Vec<(String, Place)>,
    pub prices: Prices,
    /// Các món trong combo.
    pub contents: bundles::public::Contents,
    pub conditions: Shown,
}

pub(crate) struct PublicService {
    shops: Shops,
    pub(crate) content: Arc<dyn Content>,
    images: ProductImages,
}

impl PublicService {
    pub(crate) fn new(shops: Shops, content: Arc<dyn Content>, images: ProductImages) -> Self {
        PublicService { shops, content, images }
    }

    /// Tra website và ngôn ngữ của một request.
    pub(crate) async fn view(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: &str,
    ) -> Result<View, Error> {
        self.view_at(tenant, site, Some(locale)).await
    }

    /// Như [`view`](Self::view); không nêu ngôn ngữ thì lấy ngôn ngữ mặc định của website.
    pub(crate) async fn view_at(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: Option<&str>,
    ) -> Result<View, Error> {
        let shop = self.shops.of(tenant).await?;
        let locale = locale.map(canonical);
        if let Some(locale) = locale.as_ref().filter(|locale| !is_locale(locale)) {
            return Err(Error::bad_request(
                "catalog.public_locale_invalid",
                "`{locale}` is not a language code; send one such as `vi` or `en-US`.",
            )
            .with_param("locale", locale));
        }
        let mut site_url = None;
        let mut site_key = None;
        let (units, addresses): (Option<Vec<Uuid>>, SiteAddresses) =
            match self.content.site(tenant, site).await? {
                SiteScope::Tenant(addresses) => (None, addresses),
                SiteScope::Units(site) => {
                    (site_key, site_url) = (site.key, site.url);
                    (Some(site.units), site.addresses)
                }
                SiteScope::Unknown => {
                    return Err(Error::not_found(
                        "catalog.site_not_found",
                        "There is no such website.",
                    ));
                }
            };
        let served = |locale: &String| addresses.serves(locale);
        let locales: Vec<String> = shop.locales.iter().filter(|one| served(one)).cloned().collect();
        let locale = locale.unwrap_or_else(|| {
            // Ngôn ngữ mặc định của website có thể chưa bật cho hàng hoá: lấy ngôn ngữ đầu nó có.
            let default = &addresses.default_locale;
            let first = locales.iter().find(|one| *one == default).or(locales.first());
            first.unwrap_or(default).clone()
        });
        if !shop.allows(&locale) {
            return Err(shop.not_allowed(&locale));
        }
        if !addresses.serves(&locale) {
            return Err(Error::not_found(
                "catalog.public_locale_not_found",
                "This website has no content in the language `{locale}`.",
            )
            .with_param("locale", locale));
        }
        let layers = self.shops.layers(tenant, site_key.as_deref()).await?;
        let content = self.content.as_ref();
        let settled =
            seo::prefixes::settled(content, tenant, &layers, units.as_deref(), &addresses).await?;
        let prefixes = settled.prefixes;
        let read = tenant.db().read();
        let law = undisplayed(&read, tenant, &shop, units.as_deref()).await?;
        let hidden = Hidden::at(&read, tenant.id(), units.as_deref()).await?.and(law);
        Ok(View {
            place: units.clone().map_or(SellingPlace::OwnUnits, SellingPlace::Unit),
            units,
            hidden,
            locale,
            address: Address { prefixes, default_locale: addresses.default_locale.clone() },
            neighbour: addresses,
            site_key,
            site_url,
            fallback: shop.default_locale.clone(),
            currency: shop.currency,
            locales,
            tenant: tenant.clone(),
            shop,
        })
    }

    /// Địa chỉ của website, không `/` cuối; request cho cả khách thì địa chỉ chung của khách. `None`: chưa đặt.
    pub(crate) async fn website_url(
        &self,
        tenant: &TenantContext,
        view: &View,
    ) -> Result<Option<String>, Error> {
        if view.units.is_some() {
            return Ok(view.site_url.clone());
        }
        let websites = self.content.websites(tenant).await?;
        Ok(websites.into_iter().find(|site| site.key.is_none()).and_then(|site| site.url))
    }

    pub(crate) async fn urls(
        &self,
        tenant: &TenantContext,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<Urls, Error> {
        self.images.public(tenant, ids).await
    }

    /// Giá website hiện cho `products`: cùng một hàm với `api::Catalog::list_prices`.
    async fn prices(
        read: &TenantRead<'_>,
        view: &View,
        products: &[ProductFull],
        at: Timestamp,
    ) -> Result<Prices, Error> {
        let listed = products.iter().flat_map(|full| {
            let prices = full.variants.iter().flat_map(|variant| &variant.prices);
            let tax_category = full.product.tax_category.as_deref();
            prices.map(move |price| Listed {
                product_org: full.product.org_id,
                tax_category,
                price,
            })
        });
        let listed: Vec<Listed<'_>> = listed.collect();
        let (place, currency) = (&view.place, view.currency);
        let mut prices = resolve::prices_at(read, place, currency, None, &listed, at).await?;
        bundles::public::drop_unavailable(read, products, &mut prices, &view.hidden).await?;
        Ok(prices)
    }

    /// Ghép các sản phẩm `rows` thành danh sách công khai, giữ thứ tự. Số truy vấn không theo số sản phẩm.
    pub(crate) async fn listing(
        &self,
        read: &TenantRead<'_>,
        view: &View,
        rows: Vec<Product>,
    ) -> Result<Listing, Error> {
        self.listing_at(read, view, Timestamp::now(), rows).await
    }

    /// Như [`listing`](Self::listing), với giá lúc `at`.
    pub(crate) async fn listing_at(
        &self,
        read: &TenantRead<'_>,
        view: &View,
        at: Timestamp,
        rows: Vec<Product>,
    ) -> Result<Listing, Error> {
        let products = assemble_lines(read, rows).await?;
        let brands = products.iter().filter_map(|full| full.product.brand_id).collect();
        let brands = brands_of(read, view, brands).await?;
        let prices = Self::prices(read, view, &products, at).await?;
        let age_gates = shown::age_gates(read, &view.tenant, &view.shop, &products).await?;
        Ok(Listing { products, brands, prices, age_gates, fits: None })
    }

    /// Sản phẩm của danh mục (cả danh mục con) và thương hiệu đang lọc.
    pub(crate) async fn within(
        &self,
        read: &TenantRead<'_>,
        view: &View,
        filter: &PublicFilter,
    ) -> Result<Cond<Product>, Error> {
        let mut within = Cond::all();
        if let Some(category) = filter.category_id {
            // Danh mục ẩn hay của nhánh khác báo như không có.
            shown_path(read, view, category).await?;
            let below = tree::subtree(read, category, true).await?;
            let listed = read
                .sub(ProductCategory::PRODUCT_ID)
                .filter(ProductCategory::CATEGORY_ID.is_in(below));
            within = within.with(Product::ID.in_sub(listed));
        }
        if let Some(brand) = filter.brand_id {
            // Thương hiệu của nhánh khác thì không hàng nào ở đây mang nó (xem `brands_of`).
            let mut known = read.find::<Brand>().filter(Brand::ID.eq(brand));
            if let Some(units) = &view.units {
                known = known.filter(Brand::ORG_ID.is_in(units.clone()));
            }
            let known = known.select((Brand::ID,)).all().await?;
            let known = known.into_iter().map(|(id,)| Some(id));
            within = within.with(Product::BRAND_ID.is_in(known));
        }
        Ok(within)
    }

    /// Trang của sản phẩm có slug `slug`.
    pub(crate) async fn product(
        &self,
        tenant: &TenantContext,
        view: &View,
        slug: &str,
    ) -> Result<PublicProduct, Error> {
        let read = tenant.db().read();
        let product = self.found(&read, view, slug).await?;
        self.page_of(&read, view, product).await
    }

    /// Sản phẩm có trang ở slug `slug`.
    pub(crate) async fn found(
        &self,
        read: &TenantRead<'_>,
        view: &View,
        slug: &str,
    ) -> Result<Product, Error> {
        let named = read
            .sub(ProductText::PRODUCT_ID)
            .filter(ProductText::LOCALE.eq(view.locale.clone()))
            .filter(ProductText::SLUG.eq(slug.to_owned()));
        let find = read.find::<Product>().filter(view.has_page(read));
        let found = find.filter(Product::ID.in_sub(named)).one().await?;
        if found.is_none() && restricted_at(read, view, Page::Product, slug).await? {
            return Err(restrictions::public_restricted());
        }
        found.ok_or_else(|| product_not_found(slug))
    }

    /// Trang của `product`, mà website đã xét là có trang.
    async fn page_of(
        &self,
        read: &TenantRead<'_>,
        view: &View,
        product: Product,
    ) -> Result<PublicProduct, Error> {
        let mut full = assemble_one(read, product).await?;
        full = full.without_hidden_parts(read, &view.hidden).await?;
        variants_label::drop_superseded(&mut full);
        let brands = brands_of(read, view, full.product.brand_id.into_iter().collect()).await?;
        let mut breadcrumbs = Vec::new();
        // Danh mục đầu tiên đang hiện: danh mục chính có thể đang ẩn.
        for category in &full.category_ids {
            if let Some(path) = path_to(read, view, *category).await? {
                breadcrumbs = path;
                break;
            }
        }
        let translations = full
            .texts
            .iter()
            .filter(|text| text.locale != view.locale && view.locales.contains(&text.locale))
            .map(|text| {
                let place = view.place(Page::Product, &text.slug, &text.locale);
                (text.locale.clone(), place)
            });
        let attributes = attributes::public::definitions(read, view, &full.attributes).await?;
        let one = std::slice::from_ref(&full);
        let mut conditions = shown::of_products(read, &view.tenant, &view.shop, one).await?;
        let conditions = conditions.remove(&full.product.id).unwrap_or_default();
        Ok(PublicProduct {
            conditions,
            prices: Self::prices(read, view, std::slice::from_ref(&full), Timestamp::now()).await?,
            contents: bundles::public::contents(read, view, &full).await?,
            attributes,
            translations: translations.collect(),
            brand: brands.into_values().next(),
            breadcrumbs,
            full,
        })
    }

    /// Một trang danh mục con đang hiện của `parent` (`None`: danh mục gốc), theo thứ tự hiển thị.
    pub(crate) async fn categories(
        &self,
        tenant: &TenantContext,
        view: &View,
        parent: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Rows<PublicCategory>, Error> {
        let read = tenant.db().read();
        if let Some(parent) = parent {
            shown_path(&read, view, parent).await?;
        }
        let named = read.sub(CategoryText::ID).filter(CategoryText::LOCALE.eq(view.locale.clone()));
        let mut find = read
            .find::<Category>()
            .filter(Category::VISIBLE.eq(true))
            .filter(Category::ID.exists_in(named, CategoryText::CATEGORY_ID))
            .filter(match parent {
                Some(parent) => Category::PARENT_ID.eq(Some(parent)),
                None => Category::PARENT_ID.is_null(),
            });
        if let Some(units) = &view.units {
            find = find.filter(Category::ORG_ID.is_in(units.clone()));
        }
        if let Some(open) = view.hidden.open_categories() {
            find = find.filter(open);
        }
        let page =
            find.page_by(Category::SORT_ORDER, |row| row.sort_order, Category::ID, page).await?;
        let mut texts = texts_of(&read, page.data.iter().map(|row| row.id)).await?;
        let shown = page.data.into_iter().filter_map(|category| {
            let texts = texts.remove(&category.id)?;
            let text = texts.into_iter().find(|text| text.locale == view.locale)?;
            Some(PublicCategory { category, text })
        });
        Ok(Rows { data: shown.collect(), pagination: page.pagination })
    }

    /// Danh mục có slug `slug`: từ danh mục gốc xuống nó.
    pub(crate) async fn category(
        &self,
        tenant: &TenantContext,
        view: &View,
        slug: &str,
    ) -> Result<Vec<PublicCategory>, Error> {
        let read = tenant.db().read();
        let text = read
            .find::<CategoryText>()
            .filter(CategoryText::LOCALE.eq(view.locale.clone()))
            .filter(CategoryText::SLUG.eq(slug.to_owned()))
            .one()
            .await?;
        if let Some(text) = text
            && let Some(path) = path_to(&read, view, text.category_id).await?
        {
            return Ok(path);
        }
        // Slug này của, hay từng của, một danh mục đang bị ẩn vì lý do pháp lý.
        if restricted_at(&read, view, Page::Category, slug).await? {
            return Err(restrictions::public_restricted());
        }
        Err(category_not_found())
    }

    pub(crate) async fn brand(
        &self,
        tenant: &TenantContext,
        view: &View,
        slug: &str,
    ) -> Result<Brand, Error> {
        let read = tenant.db().read();
        let found = read.find::<Brand>().filter(Brand::SLUG.eq(slug.to_owned())).one().await?;
        found.filter(|brand| view.sees(brand.org_id)).ok_or_else(|| {
            Error::not_found("catalog.public_brand_not_found", "No brand has the slug `{slug}`.")
                .with_param("slug", slug)
        })
    }
}

/// Từ danh mục gốc xuống `id`. `None` khi website không hiện nó: không có, nó hay danh mục trên nó bị ẩn (kể cả vì lý do pháp lý), của nhánh
/// khác, hay thiếu tên ở ngôn ngữ hỏi.
pub(crate) async fn path_to(
    read: &TenantRead<'_>,
    view: &View,
    id: Uuid,
) -> Result<Option<Vec<PublicCategory>>, Error> {
    Ok(paths_to(read, view, [id]).await?.remove(&id))
}

/// [`path_to`] của nhiều danh mục; cái website không hiện thì không có trong kết quả. Số truy vấn không theo số danh mục.
pub(crate) async fn paths_to<D: Queries + Sync>(
    read: &D,
    view: &View,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Vec<PublicCategory>>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let ids: Vec<Uuid> = ids.into_iter().collect();
    let known = tree::with_ancestors(read, ids.iter().copied()).await?;
    let paths = ids.into_iter().filter_map(|id| Some((id, tree::path(&known, id)?)));
    let shown = |path: &Vec<&Category>| {
        path.iter().all(|row| row.visible && view.sees(row.org_id) && !view.hidden.category(row.id))
    };
    let paths: Vec<_> = paths.filter(|(_, path)| shown(path)).collect();
    let wanted: BTreeSet<Uuid> =
        paths.iter().flat_map(|(_, path)| path).map(|row| row.id).collect();
    let texts = texts_of(read, wanted).await?;
    let named = paths.into_iter().filter_map(|(id, path)| {
        let path = path.into_iter().map(|row| {
            let text = texts.get(&row.id)?.iter().find(|text| text.locale == view.locale)?;
            Some(PublicCategory { category: row.clone(), text: text.clone() })
        });
        Some((id, path.collect::<Option<Vec<_>>>()?))
    });
    Ok(named.collect())
}

/// Các thương hiệu `ids` mà website thấy. Sản phẩm có thể còn trỏ tới thương hiệu của nhánh khác sau khi nhánh của nó dời chỗ trong cây.
async fn brands_of(
    read: &TenantRead<'_>,
    view: &View,
    ids: BTreeSet<Uuid>,
) -> Result<HashMap<Uuid, Brand>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut find = read.find::<Brand>().filter(Brand::ID.is_in(ids));
    if let Some(units) = &view.units {
        find = find.filter(Brand::ORG_ID.is_in(units.clone()));
    }
    let rows = find.all().await?;
    Ok(rows.into_iter().map(|row| (row.id, row)).collect())
}

/// Như [`path_to`], với lỗi cho người đọc khi website không hiện danh mục: 451 khi nó thôi hiện vì lý do pháp lý, còn lại 404.
async fn shown_path(
    read: &TenantRead<'_>,
    view: &View,
    id: Uuid,
) -> Result<Vec<PublicCategory>, Error> {
    if let Some(path) = path_to(read, view, id).await? {
        return Ok(path);
    }
    if any_restricted(read, view, &[id]).await? {
        return Err(restrictions::public_restricted());
    }
    Err(category_not_found())
}

/// Trong các danh mục `ids` có cái nào website này đáng lẽ hiện mà đang bị ẩn vì lý do pháp lý. Danh mục của nhánh khác, hay chưa cho hiện (nó hay
/// danh mục trên nó) thì không nói gì về nó.
async fn any_restricted(read: &TenantRead<'_>, view: &View, ids: &[Uuid]) -> Result<bool, Error> {
    let ids: Vec<Uuid> = ids.iter().copied().filter(|id| view.hidden.category(*id)).collect();
    if ids.is_empty() {
        return Ok(false);
    }
    let known = tree::with_ancestors(read, ids.iter().copied()).await?;
    let shown = |id: &Uuid| {
        let path = tree::path(&known, *id);
        path.is_some_and(|path| path.iter().all(|row| row.visible && view.sees(row.org_id)))
    };
    Ok(ids.iter().any(shown))
}

/// Ở địa chỉ `slug` là một thứ website này thấy được nhưng đang bị ẩn vì lý do pháp lý: slug hiện tại, hay slug cũ của nó. Không truy vấn khi
/// không gì bị ẩn.
pub(crate) async fn restricted_at(
    read: &TenantRead<'_>,
    view: &View,
    page: Page,
    slug: &str,
) -> Result<bool, Error> {
    let (locale, slug) = (view.locale.clone(), slug.to_owned());
    // Nút của các thứ đang ở, hay từng ở, địa chỉ này. Chưa từng công khai thì không nói gì về nó.
    let orgs: Vec<Uuid> = match page {
        Page::Product => {
            if view.hidden.closed_products(read).is_none() {
                return Ok(false);
            }
            let now =
                read.sub(ProductText::PRODUCT_ID).filter(ProductText::LOCALE.eq(locale.clone()));
            let now = now.filter(ProductText::SLUG.eq(slug.clone()));
            let old = former_targets(read, page, locale, slug);
            let find = read.find::<Product>().filter(Product::FIRST_ACTIVE_AT.is_not_null());
            let at = Cond::any().with(Product::ID.in_sub(now)).with(Product::ID.in_sub(old));
            // Vài hàng ở địa chỉ này trước, rồi mới hỏi hàng nào bị ẩn: gộp một câu thì PostgreSQL đi từ hàng bị cấm (30.000 hàng: 370 ms).
            let here = find.filter(at).select((Product::ID, Product::ORG_ID)).all().await?;
            let hidden = view.hidden.among(read, here.iter().map(|(id, _)| *id)).await?;
            here.into_iter().filter(|(id, _)| hidden.contains(id)).map(|(_, org)| org).collect()
        }
        Page::Category => {
            let hidden = view.hidden.categories();
            if hidden.is_empty() {
                return Ok(false);
            }
            let now =
                read.sub(CategoryText::CATEGORY_ID).filter(CategoryText::LOCALE.eq(locale.clone()));
            let now = now.filter(CategoryText::SLUG.eq(slug.clone()));
            let old = former_targets(read, page, locale, slug);
            let find = read.find::<Category>().filter(Category::ID.is_in(hidden.iter().copied()));
            let at = Cond::any().with(Category::ID.in_sub(now)).with(Category::ID.in_sub(old));
            let found = find.filter(at).select((Category::ID,)).all().await?;
            let found: Vec<Uuid> = found.into_iter().map(|(id,)| id).collect();
            return any_restricted(read, view, &found).await;
        }
        Page::Brand | Page::Collection => Vec::new(),
    };
    Ok(orgs.into_iter().any(|org| view.sees(org)))
}

/// Các thứ loại `page` từng ở `slug`.
fn former_targets(
    read: &TenantRead<'_>,
    page: Page,
    locale: String,
    slug: String,
) -> Sub<Redirect, Uuid> {
    read.sub(Redirect::TARGET_ID)
        .filter(Redirect::KIND.eq(page.as_str().to_owned()))
        .filter(Redirect::LOCALE.eq(locale))
        .filter(Redirect::SLUG.eq(slug))
}

pub(crate) fn category_not_found() -> Error {
    Error::not_found(
        "catalog.public_category_not_found",
        "This website shows no such category in this language.",
    )
}

pub(crate) fn product_not_found(slug: &str) -> Error {
    Error::not_found(
        "catalog.public_product_not_found",
        "No product has the slug `{slug}` in this language.",
    )
    .with_param("slug", slug)
}
