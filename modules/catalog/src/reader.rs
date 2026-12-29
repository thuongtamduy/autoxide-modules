//! `api::Catalog` cho module khác: đọc theo lô, từ database chính, số truy vấn không theo số ID.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Col, Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use content::api::SiteChoice;
use uuid::Uuid;

use crate::api::{
    BundleComponent, BundleInfo, BundleParts, BundleSplitQuery, Catalog, CodeMatch,
    DigitalDownload, DigitalFileInfo, DigitalGoods, DigitalPurchase, ListPrice, MAX_IDS,
    NetContent, PageRef, PriceQuery, ProductInfo, PublicPage, SaleConditions, ShelfLife,
    VariantInfo,
};
use crate::bundles::{self, BundleItem};
use crate::config::{Shop, Shops, canonical};
use crate::digital::{self, DigitalFile};
use crate::entity::{Price, Product, ProductText, Variant};
use crate::images::ProductImages;
use crate::options::{self, Choice, ProductOption};
use crate::permissions::CATALOG_READ;
use crate::price_plans::resolve::{self, Listed, Place};
use crate::products::{Kind, ProductFull, Status, assemble};
use crate::public::PublicService;
use crate::restrictions::{self, Hidden};
use crate::rules::pack::{Names, ORIGIN, RESPONSIBLE_ADDRESS, RESPONSIBLE_NAME};
use crate::rules::shown;
use crate::variants_facts::Facts;
use crate::{codes, scope, tree};

pub(crate) struct Reader {
    shops: Shops,
    /// Để mở file bán (`digital/files.rs`).
    images: ProductImages,
    /// Luật "đang hiện" của website (`pages.rs`).
    public: Arc<PublicService>,
}

impl Reader {
    pub(crate) fn new(shops: Shops, images: ProductImages, public: Arc<PublicService>) -> Self {
        Reader { shops, images, public }
    }

    /// Biến thể mang các mã `codes` của những sản phẩm người gọi đọc được; mã của hàng ngoài phạm vi thì như không có.
    pub(crate) async fn lookup(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        codes: &[&str],
        locale: Option<&str>,
    ) -> Result<Vec<CodeMatch>, Error> {
        const NO_OWNER: Option<Col<Product, Uuid>> = None;
        let scope = principal.scope(&CATALOG_READ, Product::ORG_ID, NO_OWNER)?;
        self.of_codes(tenant, codes, locale, scope).await
    }

    /// Một câu cho mọi mã, dù bao nhiêu mã. `within`: chỉ của các sản phẩm này.
    async fn of_codes(
        &self,
        tenant: &TenantContext,
        codes: &[&str],
        locale: Option<&str>,
        within: Cond<Product>,
    ) -> Result<Vec<CodeMatch>, Error> {
        within_limit(codes.len())?;
        let mut asked: Vec<(String, &str)> = Vec::new();
        let mut seen = HashSet::new();
        for code in codes.iter().map(|code| code.trim()).filter(|code| !code.is_empty()) {
            // Mã vạch phân biệt hoa thường, SKU thì không: hai mã chỉ khác hoa thường vẫn là hai câu hỏi.
            if seen.insert(code) {
                asked.push((codes::sku_key(code), code));
            }
        }
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let read = tenant.db().read_latest();
        let named = Cond::any()
            .with(Variant::SKU_KEY.is_in(asked.iter().map(|(key, _)| key.clone())))
            .with(Variant::BARCODE.is_in(asked.iter().map(|(_, code)| Some((*code).to_owned()))));
        let products = read.sub(Product::ID).filter(within);
        let find = read.find::<Variant>().filter(named);
        let find = find.filter(Variant::PRODUCT_ID.exists_in(products, Product::ID));
        let rows = find.order_asc(Variant::ID).all().await?;
        let found = self.infos(tenant, rows, locale).await?;
        let answers = asked.into_iter().map(|(key, code)| {
            let has = |one: &&VariantInfo| {
                codes::sku_key(&one.sku) == key || one.barcode.as_deref() == Some(code)
            };
            CodeMatch {
                code: code.to_owned(),
                variants: found.iter().filter(has).cloned().collect(),
            }
        });
        Ok(answers.collect())
    }

    /// Các biến thể `rows` kèm phần của sản phẩm.
    async fn infos(
        &self,
        tenant: &TenantContext,
        rows: Vec<Variant>,
        locale: Option<&str>,
    ) -> Result<Vec<VariantInfo>, Error> {
        let shop = self.shops.of(tenant).await?;
        let locale = locale.map_or_else(|| shop.default_locale.clone(), canonical);
        let read = tenant.db().read_latest();
        let ids: BTreeSet<Uuid> = rows.iter().map(|row| row.product_id).collect();
        let products = read.find::<Product>().filter(Product::ID.is_in(ids)).all().await?;
        let products = assemble(&read, products).await?;
        let products: HashMap<Uuid, ProductFull> =
            products.into_iter().map(|full| (full.product.id, full)).collect();
        let of_bundles = rows.iter().filter_map(|row| {
            let product = &products.get(&row.product_id)?.product;
            (product.kind == Kind::Bundle.as_str()).then_some((row.id, product.org_id))
        });
        let of_bundles: HashMap<Uuid, Uuid> = of_bundles.collect();
        let hidden = Hidden::at(&read, tenant.id(), None).await?;
        let broken = bundles::broken(&read, tenant.id(), &of_bundles, &hidden).await?;
        let infos = rows.into_iter().filter_map(|row| {
            let full = products.get(&row.product_id)?;
            let variant = full.variants.iter().find(|variant| variant.row.id == row.id)?;
            let text = text_in(&full.texts, &locale, &shop)?;
            Some(VariantInfo {
                id: row.id,
                product_id: row.product_id,
                org_id: full.product.org_id,
                kind: full.product.kind.clone(),
                sellable: full.product.status == Status::Active.as_str()
                    && row.active
                    && !hidden.ordered(row.product_id)
                    && !broken.contains(&row.id),
                restricted: hidden.ordered(row.product_id),
                name: text.name.clone(),
                label: label(&full.options, &variant.choice, &text.locale, &shop.default_locale),
                unit: text.unit.clone(),
                locale: text.locale.clone(),
                tax_category: full.product.tax_category.clone(),
                weight_grams: row.weight_grams,
                length_mm: row.length_mm,
                width_mm: row.width_mm,
                height_mm: row.height_mm,
                net_content: Facts::of(&row).net.map(|net| NetContent {
                    value: net.value,
                    unit: net.unit.code.to_owned(),
                    count: net.count,
                    base_total: net.base_total(),
                    base_unit: net.unit.base.to_owned(),
                }),
                shelf_life: Facts::of(&row).shelf_life.map(|term| ShelfLife {
                    value: term.value,
                    unit: term.unit.as_str().to_owned(),
                }),
                track_lots: row.track_lots,
                track_serials: row.track_serials,
                track_expiry: row.track_expiry,
                image_file_id: row.image_file_id.or(full.image_file_ids.first().copied()),
                sku: row.sku,
                barcode: row.barcode,
            })
        });
        Ok(infos.collect())
    }
}

/// Chữ ở `locale`, không có thì ngôn ngữ mặc định, rồi ngôn ngữ đầu.
fn text_in<'a>(texts: &'a [ProductText], locale: &str, shop: &Shop) -> Option<&'a ProductText> {
    let of = |locale: &str| texts.iter().find(|text| text.locale == locale);
    of(locale).or_else(|| of(&shop.default_locale)).or_else(|| texts.first())
}

/// `Đỏ / M`: tên các giá trị biến thể chọn, theo thứ tự tuỳ chọn.
pub(crate) fn label(
    options: &[ProductOption],
    choice: &Choice,
    locale: &str,
    default: &str,
) -> String {
    let names = options.iter().filter_map(|option| {
        let chosen = choice.get(&option.code)?;
        let value = option.values.iter().find(|value| value.code == *chosen)?;
        Some(options::name_in(&value.names, locale, default))
    });
    names.collect::<Vec<_>>().join(" / ")
}

fn info(file: &DigitalFile) -> DigitalFileInfo {
    DigitalFileInfo {
        id: file.id,
        variant_id: file.variant_id,
        item_id: file.item_id,
        version: file.version,
        name: file.name.clone(),
        content_type: file.content_type.clone(),
        size_bytes: file.size_bytes,
        sha256: file.sha256.clone(),
    }
}

/// Thứ đang bị ẩn vì lý do pháp lý đối với người đã mua ở nút `org`: phát tiếp một file bị yêu cầu gỡ vẫn là vi phạm, nên người mua cũng phải chờ.
/// Không biết mua ở đâu thì lệnh ở bất kỳ nơi nào cũng chặn.
async fn hidden_from_buyers(tenant: &TenantContext, org: Option<OrgId>) -> Result<Hidden, Error> {
    let read = tenant.db().read_latest();
    match org {
        Some(org) => {
            let units = scope::chain(&read, tenant, org.as_uuid()).await?;
            Hidden::at(&read, tenant.id(), Some(&units)).await
        }
        None => Hidden::anywhere(&read).await,
    }
}

/// Mọi phiên bản của các file mà `purchase` có, và các phiên bản đã mua. Hai truy vấn, đọc bản mới nhất: bản vừa bị thu hồi thì không mở nữa.
async fn versions(
    tenant: &TenantContext,
    purchase: DigitalPurchase<'_>,
) -> Result<(Vec<DigitalFile>, BTreeSet<Uuid>), Error> {
    let bought = unique(purchase.file_ids)?;
    let read = tenant.db().read_latest();
    let find = read.find::<DigitalFile>().filter(DigitalFile::ID.is_in(bought.iter().copied()));
    let items: Vec<(Uuid,)> = find.select((DigitalFile::ITEM_ID,)).all().await?;
    let items: BTreeSet<Uuid> = items.into_iter().map(|(item,)| item).collect();
    if items.is_empty() {
        return Ok((Vec::new(), bought));
    }
    let find = read.find::<DigitalFile>().filter(DigitalFile::ITEM_ID.is_in(items));
    let versions = find.order_asc(DigitalFile::ID).all().await?;
    Ok((versions, bought))
}

fn unique(ids: &[Uuid]) -> Result<BTreeSet<Uuid>, Error> {
    within_limit(ids.len())?;
    Ok(ids.iter().copied().collect())
}

fn within_limit(count: usize) -> Result<(), Error> {
    if count > MAX_IDS {
        return Err(Error::bad_request(
            "catalog.too_many_ids",
            "Ask for at most {max} ids at once.",
        )
        .with_param("max", MAX_IDS));
    }
    Ok(())
}

#[autoxide_kernel::async_trait]
impl Catalog for Reader {
    async fn variants(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        locale: Option<&str>,
    ) -> Result<Vec<VariantInfo>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Variant>().filter(Variant::ID.is_in(unique(ids)?));
        let rows = find.order_asc(Variant::ID).all().await?;
        self.infos(tenant, rows, locale).await
    }

    async fn variants_by_code(
        &self,
        tenant: &TenantContext,
        code: &str,
        locale: Option<&str>,
    ) -> Result<Vec<VariantInfo>, Error> {
        let mut found = self.variants_by_codes(tenant, &[code], locale).await?;
        Ok(found.pop().map(|one| one.variants).unwrap_or_default())
    }

    async fn variants_by_codes(
        &self,
        tenant: &TenantContext,
        codes: &[&str],
        locale: Option<&str>,
    ) -> Result<Vec<CodeMatch>, Error> {
        self.of_codes(tenant, codes, locale, Cond::all()).await
    }

    async fn list_prices(
        &self,
        tenant: &TenantContext,
        query: PriceQuery<'_>,
    ) -> Result<Vec<ListPrice>, Error> {
        let ids = unique(query.variant_ids)?;
        let read = tenant.db().read_latest();
        // Sản phẩm của nút bán hay nút trên nó; của nhánh khác thì nút này không bán.
        let units = scope::chain(&read, tenant, query.org_id.as_uuid()).await?;
        let find = read.find::<Variant>().filter(Variant::ID.is_in(ids));
        let variants = find.select((Variant::ID, Variant::PRODUCT_ID)).all().await?;
        let variants: HashMap<Uuid, Uuid> = variants.into_iter().collect();
        let find = read.find::<Product>().filter(Product::ORG_ID.is_in(units.iter().copied()));
        let find = find.filter(Product::ID.is_in(variants.values().copied()));
        let find = find.select((Product::ID, Product::ORG_ID, Product::TAX_CATEGORY));
        let products: Vec<(Uuid, Uuid, Option<String>)> = find.all().await?;
        // Bị ẩn ở nơi bán này thì không bán ở đây, như hàng của nhánh khác.
        let hidden = Hidden::at(&read, tenant.id(), Some(&units)).await?;
        let shown = products.into_iter().filter(|(id, ..)| !hidden.ordered(*id));
        let products: HashMap<Uuid, (Uuid, Option<String>)> =
            shown.map(|(id, org, category)| (id, (org, category))).collect();
        // Combo có món bị ẩn ở đây cũng không bán được ở đây.
        let without = bundles::with_hidden_part(&read, variants.keys().copied(), &hidden).await?;
        let find = read.find::<Price>().filter(Price::VARIANT_ID.is_in(variants.keys().copied()));
        let find = find.filter(Price::CURRENCY.eq(query.currency.code().to_owned()));
        let rows = find.order_asc(Price::VARIANT_ID).all().await?;
        let listed: Vec<Listed<'_>> = rows
            .iter()
            .filter(|price| !without.contains(&price.variant_id))
            .filter_map(|price| {
                let (org, category) = products.get(variants.get(&price.variant_id)?)?;
                Some(Listed { product_org: *org, tax_category: category.as_deref(), price })
            })
            .collect();
        let (place, now) = (Place::Unit(units), Timestamp::now());
        let list = query.price_list_id;
        let prices = resolve::prices_at(&read, &place, query.currency, list, &listed, now).await?;
        let found = listed.iter().filter_map(|one| {
            let variant_id = one.price.variant_id;
            let charged = prices.of(variant_id)?;
            Some(ListPrice {
                variant_id,
                currency: query.currency,
                amount_minor: charged.offer.amount_minor,
                compare_at_minor: charged.compare_at_minor,
                regular_minor: charged.regular_minor,
                tax_included: charged.offer.tax_included,
                price_list_id: charged.offer.price_list_id,
                ends_at: charged.offer.until.filter(|_| charged.offer.temporary),
            })
        });
        Ok(found.collect())
    }

    async fn products(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<ProductInfo>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Product>().filter(Product::ID.is_in(unique(ids)?));
        let products = assemble(&read, find.order_asc(Product::ID).all().await?).await?;
        let starts = products.iter().flat_map(|full| full.category_ids.iter().copied());
        let known = tree::with_ancestors(&read, starts).await?;
        let hidden = Hidden::at(&read, tenant.id(), None).await?;
        let infos = products.into_iter().map(|full| {
            let paths = full.category_ids.iter().filter_map(|id| tree::path(&known, *id));
            let all: BTreeSet<Uuid> = paths.flatten().map(|row| row.id).collect();
            ProductInfo {
                id: full.product.id,
                org_id: full.product.org_id,
                kind: full.product.kind,
                status: full.product.status,
                restricted: hidden.ordered(full.product.id),
                brand_id: full.product.brand_id,
                category_ids_with_parents: all.into_iter().collect(),
                category_ids: full.category_ids,
                variant_ids: full.variants.iter().map(|variant| variant.row.id).collect(),
            }
        });
        Ok(infos.collect())
    }

    async fn bundle_components(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<BundleInfo>, Error> {
        let read = tenant.db().read_latest();
        let ids = unique(ids)?;
        let of_bundles =
            read.sub(Product::ID).filter(Product::KIND.eq(Kind::Bundle.as_str().to_owned()));
        let find = read.find::<Variant>().filter(Variant::ID.is_in(ids));
        let find = find.filter(Variant::PRODUCT_ID.exists_in(of_bundles, Product::ID));
        let rows = find.order_asc(Variant::ID).select((Variant::ID,)).all().await?;
        let mut infos: Vec<BundleInfo> = rows
            .into_iter()
            .map(|(variant_id,)| BundleInfo { variant_id, components: Vec::new() })
            .collect();
        if infos.is_empty() {
            return Ok(infos);
        }
        let of_these = BundleItem::VARIANT_ID.is_in(infos.iter().map(|one| one.variant_id));
        let items = read.find::<BundleItem>().filter(of_these).order_asc(BundleItem::SORT_ORDER);
        for item in items.all().await? {
            // `infos` sắp theo ID.
            if let Ok(at) = infos.binary_search_by_key(&item.variant_id, |one| one.variant_id) {
                let component =
                    BundleComponent { variant_id: item.component_id, quantity: item.quantity };
                infos[at].components.push(component);
            }
        }
        Ok(infos)
    }

    async fn split_bundles(
        &self,
        tenant: &TenantContext,
        query: BundleSplitQuery<'_>,
    ) -> Result<Vec<BundleParts>, Error> {
        within_limit(query.bundles.len())?;
        let ids: Vec<Uuid> = query.bundles.iter().map(|one| one.variant_id).collect();
        let contents = self.bundle_components(tenant, &ids).await?;
        let read = tenant.db().read_latest();
        let place = Place::Unit(scope::chain(&read, tenant, query.org_id.as_uuid()).await?);
        let (currency, now) = (query.currency, Timestamp::now());
        bundles::split::split(&read, place, currency, query.bundles, contents, now).await
    }

    async fn sale_conditions(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        locale: Option<&str>,
    ) -> Result<Vec<SaleConditions>, Error> {
        let shop = self.shops.of(tenant).await?;
        let locale = locale.map_or_else(|| shop.default_locale.clone(), canonical);
        let read = tenant.db().read_latest();
        let find = read.find::<Variant>().filter(Variant::ID.is_in(unique(ids)?));
        let find = find.order_asc(Variant::ID).select((Variant::ID, Variant::PRODUCT_ID));
        let variants: Vec<(Uuid, Uuid)> = find.all().await?;
        let products: BTreeSet<Uuid> = variants.iter().map(|(_, product)| *product).collect();
        let rows = read.find::<Product>().filter(Product::ID.is_in(products)).all().await?;
        let products = assemble(&read, rows).await?;
        let shown = shown::of_products(&read, tenant, &shop, &products).await?;
        let infos = variants.into_iter().filter_map(|(variant_id, product_id)| {
            let shown = shown.get(&product_id)?;
            // Giá trị riêng của biến thể thay giá trị chung.
            let label = |code: &str| {
                let of = |owner: Option<Uuid>| {
                    let mut lines = shown.label.iter();
                    lines.find(|line| line.code == code && line.variant_id == owner)
                };
                of(Some(variant_id)).or_else(|| of(None))?.text(&locale, "vi")
            };
            let statement = |texts: &Names| texts.get(&locale).or_else(|| texts.get("vi")).cloned();
            Some(SaleConditions {
                variant_id,
                product_id,
                allowed: shown.allowed,
                min_age: shown.min_age,
                age_declaration: shown.age_declaration,
                no_cash: shown.no_cash,
                max_per_order: shown.max_per_order,
                statements: shown.statements.iter().filter_map(statement).collect(),
                origin: label(ORIGIN),
                responsible_name: label(RESPONSIBLE_NAME),
                responsible_address: label(RESPONSIBLE_ADDRESS),
                prohibited_from: shown.prohibited_from,
                groups: shown.groups.iter().cloned().collect(),
            })
        });
        Ok(infos.collect())
    }

    async fn digital_goods(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<DigitalGoods>, Error> {
        let read = tenant.db().read_latest();
        let of_digital =
            read.sub(Product::ID).filter(Product::KIND.eq(Kind::Digital.as_str().to_owned()));
        let find = read.find::<Variant>().filter(Variant::ID.is_in(unique(ids)?));
        let find = find.filter(Variant::PRODUCT_ID.exists_in(of_digital, Product::ID));
        let variants = find.order_asc(Variant::ID).all().await?;
        if variants.is_empty() {
            return Ok(Vec::new());
        }
        let of_these = DigitalFile::VARIANT_ID.is_in(variants.iter().map(|one| one.id));
        let find = read.find::<DigitalFile>().filter(of_these);
        let files = find.filter(DigitalFile::ENDED_AT.is_null()).order_asc(DigitalFile::ID);
        let files = files.all().await?;
        let goods = variants.iter().map(|variant| {
            let terms = digital::Terms::of(variant);
            DigitalGoods {
                variant_id: variant.id,
                max_downloads: terms.max_downloads,
                valid_days: terms.valid_days,
                updates: terms.updates,
                files: digital::offered(&files, variant.id).map(info).collect(),
            }
        });
        Ok(goods.collect())
    }

    async fn digital_downloads(
        &self,
        tenant: &TenantContext,
        purchase: DigitalPurchase<'_>,
    ) -> Result<Vec<DigitalFileInfo>, Error> {
        let (versions, bought) = versions(tenant, purchase).await?;
        let hidden = hidden_from_buyers(tenant, purchase.org_id).await?;
        let files = digital::allowed(&versions, &bought, purchase.updates).into_iter();
        Ok(files.filter(|file| !hidden.ordered(file.product_id)).map(info).collect())
    }

    async fn open_digital_file(
        &self,
        tenant: &TenantContext,
        purchase: DigitalPurchase<'_>,
        id: Uuid,
    ) -> Result<DigitalDownload, Error> {
        let (versions, bought) = versions(tenant, purchase).await?;
        let allowed = digital::allowed(&versions, &bought, purchase.updates);
        let file = allowed.into_iter().find(|one| one.id == id);
        let file = file.ok_or_else(|| {
            Error::not_found("catalog.digital_file_not_found", "The purchase has no file `{id}`.")
                .with_param("id", id)
        })?;
        if hidden_from_buyers(tenant, purchase.org_id).await?.ordered(file.product_id) {
            return Err(restrictions::public_restricted());
        }
        let opened = digital::files::open(&self.images, tenant, file).await?;
        Ok(DigitalDownload { info: info(file), content: opened.content })
    }

    async fn public_pages(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        locale: &str,
        pages: &[PageRef],
    ) -> Result<Vec<PublicPage>, Error> {
        within_limit(pages.len())?;
        self.public.pages(tenant, site, locale, pages).await
    }

    async fn linkable_pages(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org_id: OrgId,
        locale: &str,
        pages: &[PageRef],
    ) -> Result<Vec<PageRef>, Error> {
        within_limit(pages.len())?;
        self.public.linkable(tenant, principal, org_id, locale, pages).await
    }

    async fn currency(&self, tenant: &TenantContext) -> Result<Currency, Error> {
        Ok(self.shops.of(tenant).await?.currency)
    }
}
