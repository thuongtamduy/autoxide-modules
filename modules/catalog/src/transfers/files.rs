//! Dựng nội dung file xuất: cùng cột với file nhập (`columns.rs`), nên xuất rồi nhập lại không đổi gì. Chỉ lấy thứ trong
//! phạm vi đọc của người xuất.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::attribute_cells;
use super::cells::{self, Named};
use super::columns;
use super::measure_cells;
use super::product_line::version_cell;
use crate::attributes::values::{ValueFull, of_products};
use crate::categories::texts_of;
use crate::config::Shop;
use crate::entity::{Brand, Category, CategoryText, Product, ProductCategory, ProductText};
use crate::permissions::CATALOG_READ;
use crate::products::{ProductFull, Status, VariantFull, assemble};
use crate::seo::meta::{HasSeo as _, Seo};
use crate::tree;

/// Trần của một file: bằng trần mặc định của lượt nhập (`AUTOXIDE_IMPORT_MAX_ROWS`, `…_MAX_BYTES`), để nhập lại được.
pub(super) const ROWS_MAX: i64 = 100_000;
pub(super) const BYTES_MAX: usize = 20 * 1024 * 1024;
/// Số sản phẩm đọc mỗi lượt.
const BATCH: u64 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExportKind {
    Products,
    Categories,
    Brands,
}

impl ExportKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            ExportKind::Products => "products",
            ExportKind::Categories => "categories",
            ExportKind::Brands => "brands",
        }
    }

    pub(super) fn parse(kind: &str) -> Option<Self> {
        [ExportKind::Products, ExportKind::Categories, ExportKind::Brands]
            .into_iter()
            .find(|known| known.as_str() == kind)
    }
}

/// Bộ lọc, lưu cùng lượt xuất. `status`, `brand_id`, `category_id` chỉ cho sản phẩm.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct ExportFilter {
    pub org_id: Option<Uuid>,
    pub status: Option<String>,
    pub brand_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
}

/// File đã dựng.
#[derive(Debug)]
pub(super) struct Built {
    pub content: Vec<u8>,
    pub rows: i64,
    pub units: BTreeSet<Uuid>,
}

/// Đang dựng: chữ, số dòng, nút.
struct File {
    text: String,
    rows: i64,
    units: BTreeSet<Uuid>,
}

impl File {
    fn new(columns: &[&str]) -> File {
        // BOM để Excel đọc đúng tiếng Việt; khung nhập của core bỏ qua nó.
        let mut text = String::from('\u{feff}');
        cells::line(&mut text, columns);
        File { text, rows: 0, units: BTreeSet::new() }
    }

    fn row(&mut self, cells: &[String]) -> Result<(), Error> {
        cells::line(&mut self.text, cells);
        self.rows += 1;
        if self.rows > ROWS_MAX || self.text.len() > BYTES_MAX {
            return Err(too_large());
        }
        Ok(())
    }

    fn done(self) -> Built {
        Built { content: self.text.into_bytes(), rows: self.rows, units: self.units }
    }
}

fn too_large() -> Error {
    Error::conflict(
        "catalog.export_too_large",
        "There is too much for one file (at most {max} rows or 20 MiB). Export in parts, by unit, brand or category.",
    )
    .with_param("max", ROWS_MAX)
}

pub(super) async fn build(
    tenant: &TenantContext,
    principal: &Principal,
    shop: &Shop,
    kind: ExportKind,
    filter: &ExportFilter,
) -> Result<Built, Error> {
    match kind {
        ExportKind::Products => products(tenant, principal, shop, filter).await,
        ExportKind::Categories => categories(tenant, principal, shop, filter).await,
        ExportKind::Brands => brands(tenant, principal, filter).await,
    }
}

fn text(value: Option<impl ToString>) -> String {
    value.map(|value| value.to_string()).unwrap_or_default()
}

/// Ngôn ngữ mặc định trước, rồi theo mã.
fn default_first<T>(mut texts: Vec<T>, default: &str, locale: impl Fn(&T) -> &str) -> Vec<T> {
    texts.sort_by_cached_key(|text| (locale(text) != default, locale(text).to_owned()));
    texts
}

/// Khoá của mỗi danh mục: slug ở ngôn ngữ mặc định, không có thì ở ngôn ngữ đầu.
fn keys_of(texts: HashMap<Uuid, Vec<CategoryText>>, default: &str) -> HashMap<Uuid, String> {
    let keys = texts.into_iter().filter_map(|(id, texts)| {
        let texts = default_first(texts, default, |text| &text.locale);
        Some((id, texts.into_iter().next()?.slug))
    });
    keys.collect()
}

async fn products(
    tenant: &TenantContext,
    principal: &Principal,
    shop: &Shop,
    filter: &ExportFilter,
) -> Result<Built, Error> {
    const NO_OWNER: Option<Col<Product, Uuid>> = None;
    let scope = principal.scope(&CATALOG_READ, Product::ORG_ID, NO_OWNER)?;
    let read = tenant.db().read();
    let below = match filter.category_id {
        Some(category) => Some(tree::subtree(&read, category, false).await?),
        None => None,
    };
    let mut file = File::new(&columns::names(&columns::PRODUCT));
    let mut after = Uuid::nil();
    loop {
        let mut find = read.find::<Product>().filter(scope.clone()).filter(Product::ID.gt(after));
        if let Some(org) = filter.org_id {
            find = find.filter(Product::ORG_ID.eq(org));
        }
        if let Some(status) = filter.status.as_deref().and_then(Status::parse) {
            find = find.filter(Product::STATUS.eq(status.as_str().to_owned()));
        }
        if let Some(brand) = filter.brand_id {
            find = find.filter(Product::BRAND_ID.eq(Some(brand)));
        }
        if let Some(below) = &below {
            let listed = read
                .sub(ProductCategory::PRODUCT_ID)
                .filter(ProductCategory::CATEGORY_ID.is_in(below.clone()));
            find = find.filter(Product::ID.in_sub(listed));
        }
        let rows = find.order_asc(Product::ID).limit(BATCH).all().await?;
        let Some(last) = rows.last() else { break };
        after = last.id;
        let batch = assemble(&read, rows).await?;
        let brand_ids: Vec<Uuid> = batch.iter().filter_map(|one| one.product.brand_id).collect();
        let found = read.find::<Brand>().filter(Brand::ID.is_in(brand_ids)).all().await?;
        let brands: HashMap<Uuid, String> =
            found.into_iter().map(|brand| (brand.id, brand.slug)).collect();
        let category_ids: BTreeSet<Uuid> =
            batch.iter().flat_map(|one| one.category_ids.iter().copied()).collect();
        let keys = keys_of(texts_of(&read, category_ids).await?, &shop.default_locale);
        let ids = batch.iter().map(|one| one.product.id).collect();
        let mut values = of_products(&read, ids).await?;
        for full in &batch {
            let values = values.remove(&full.product.id).unwrap_or_default();
            product(&mut file, shop, full, &values, &brands, &keys)?;
        }
    }
    Ok(file.done())
}

/// Các dòng của một sản phẩm: mỗi biến thể một dòng cho mỗi ngôn ngữ và mỗi tiền tệ. MỖI GIÁ TRỊ CHỈ GHI Ở MỘT DÒNG (ô
/// còn lại để trống, nhập là giữ nguyên): sửa một ô thì không dòng nào phía sau ghi giá trị cũ đè lại. Lặp lại chỉ có thứ
/// để khớp dòng (`sku`, `slug`, `locale`, lựa chọn, `version`) mà file không sửa được. Sản phẩm chưa có biến thể nào
/// không có SKU để khớp nên không vào file.
fn product(
    file: &mut File,
    shop: &Shop,
    full: &ProductFull,
    values: &[ValueFull],
    brands: &HashMap<Uuid, String>,
    keys: &HashMap<Uuid, String>,
) -> Result<(), Error> {
    if !full.variants.is_empty() {
        file.units.insert(full.product.org_id);
    }
    let texts: Vec<&ProductText> =
        default_first(full.texts.iter().collect(), &shop.default_locale, |text| &text.locale);
    let brand = text(full.product.brand_id.and_then(|id| brands.get(&id)));
    let categories: Vec<&str> =
        full.category_ids.iter().filter_map(|id| keys.get(id)).map(String::as_str).collect();
    let categories = categories.join("|");
    for (number, variant) in full.variants.iter().enumerate() {
        let count = texts.len().max(variant.prices.len());
        for at in 0..count {
            let Some(one) = texts.get(at).or(texts.first()) else { continue };
            // Dòng đầu của sản phẩm, dòng đầu của biến thể, dòng đầu của (sản phẩm, ngôn ngữ).
            let product_row = number == 0 && at == 0;
            let variant_row = at == 0;
            let text_row = number == 0 && at < texts.len();
            let once = |here: bool, value: String| if here { value } else { String::new() };
            let mut cells = vec![
                variant.row.sku.clone(),
                one.slug.clone(),
                one.locale.clone(),
                once(text_row, one.name.clone()),
                once(text_row, one.summary.clone()),
                once(text_row, one.description.clone()),
                once(text_row, one.unit.clone()),
                once(product_row, full.product.kind.clone()),
                once(product_row, brand.clone()),
                once(product_row, categories.clone()),
                once(product_row, text(full.product.tax_category.as_ref())),
                once(product_row, full.product.org_id.to_string()),
            ];
            option_cells(&mut cells, full, variant, &one.locale);
            let price = variant.prices.get(at);
            cells.extend([
                once(variant_row, text(variant.row.barcode.as_ref())),
                once(variant_row, variant.row.active.to_string()),
                once(variant_row, text(variant.row.weight_grams)),
                once(variant_row, text(variant.row.length_mm)),
                once(variant_row, text(variant.row.width_mm)),
                once(variant_row, text(variant.row.height_mm)),
                text(price.map(|price| &price.currency)),
                text(price.map(|price| price.amount_minor)),
                text(price.and_then(|price| price.compare_at_minor)),
                text(price.map(|price| price.tax_included)),
                once(product_row, attribute_cells::cell(values, full.product.id)),
                once(variant_row, attribute_cells::cell(values, variant.row.id)),
            ]);
            cells.extend(seo_cells(one.seo(), text_row));
            let here = (variant_row, product_row, text_row);
            cells.extend(measure_cells::cells(full, variant, &one.locale, here));
            cells.extend([version_cell(full.product.updated_at)]);
            file.row(&cells)?;
        }
    }
    Ok(())
}

/// Bốn ô SEO; chỉ ở dòng mang chữ của ngôn ngữ đó (`here`).
fn seo_cells(seo: Seo, here: bool) -> [String; 4] {
    if !here {
        return Default::default();
    }
    [seo.meta_title, seo.meta_description, seo.canonical_url, seo.noindex.to_string()]
}

fn option_cells(cells: &mut Vec<String>, full: &ProductFull, variant: &VariantFull, locale: &str) {
    for at in 0..crate::options::OPTIONS_MAX {
        let pair = full.options.get(at).and_then(|option| {
            let chosen = variant.choice.get(&option.code)?;
            let value = option.values.iter().find(|value| value.code == *chosen)?;
            Some((
                Named::cell(&option.code, option.names.get(locale)),
                Named::cell(&value.code, value.names.get(locale)),
            ))
        });
        let (option, value) = pair.unwrap_or_default();
        cells.extend([option, value]);
    }
}

async fn categories(
    tenant: &TenantContext,
    principal: &Principal,
    shop: &Shop,
    filter: &ExportFilter,
) -> Result<Built, Error> {
    const NO_OWNER: Option<Col<Category, Uuid>> = None;
    let scope = principal.scope(&CATALOG_READ, Category::ORG_ID, NO_OWNER)?;
    let read = tenant.db().read();
    let mut find = read.find::<Category>().filter(scope);
    if let Some(org) = filter.org_id {
        find = find.filter(Category::ORG_ID.eq(org));
    }
    let mut rows = find.limit(u64::try_from(ROWS_MAX).unwrap_or(u64::MAX) + 1).all().await?;
    // Cả cây (chỉ ID và cha) để xếp cha trước con, kể cả khi cha ở ngoài phạm vi.
    let all = read.find::<Category>().select((Category::ID, Category::PARENT_ID)).all().await?;
    let parents: HashMap<Uuid, Option<Uuid>> = all.into_iter().collect();
    let depth = |id: Uuid| {
        let mut at = id;
        let mut depth = 0;
        while let Some(Some(parent)) = parents.get(&at)
            && depth <= tree::READ_DEPTH
        {
            at = *parent;
            depth += 1;
        }
        depth
    };
    rows.sort_by_cached_key(|row| (depth(row.id), row.sort_order, row.id));
    let ids: BTreeSet<Uuid> =
        rows.iter().flat_map(|row| [Some(row.id), row.parent_id]).flatten().collect();
    let mut texts = texts_of(&read, ids).await?;
    let keys = keys_of(texts.clone(), &shop.default_locale);
    let mut file = File::new(&columns::names(&columns::CATEGORY));
    for row in rows {
        file.units.insert(row.org_id);
        let own = texts.remove(&row.id).unwrap_or_default();
        let own = default_first(own, &shop.default_locale, |text| &text.locale);
        for (at, one) in own.into_iter().enumerate() {
            let [meta_title, meta_description, canonical_url, noindex] = seo_cells(one.seo(), true);
            // Thứ của danh mục (không theo ngôn ngữ) chỉ ở dòng đầu: xem `product`.
            let once = |value: String| if at == 0 { value } else { String::new() };
            file.row(&[
                text(keys.get(&row.id)),
                one.locale,
                one.name,
                one.slug,
                one.description,
                once(text(row.parent_id.and_then(|id| keys.get(&id)))),
                once(row.sort_order.to_string()),
                once(row.visible.to_string()),
                once(row.org_id.to_string()),
                meta_title,
                meta_description,
                canonical_url,
                noindex,
            ])?;
        }
    }
    Ok(file.done())
}

async fn brands(
    tenant: &TenantContext,
    principal: &Principal,
    filter: &ExportFilter,
) -> Result<Built, Error> {
    const NO_OWNER: Option<Col<Brand, Uuid>> = None;
    let scope = principal.scope(&CATALOG_READ, Brand::ORG_ID, NO_OWNER)?;
    let read = tenant.db().read();
    let mut find = read.find::<Brand>().filter(scope);
    if let Some(org) = filter.org_id {
        find = find.filter(Brand::ORG_ID.eq(org));
    }
    let find = find.order_asc(Brand::NAME_FOLDED).order_asc(Brand::ID);
    let rows = find.limit(u64::try_from(ROWS_MAX).unwrap_or(u64::MAX) + 1).all().await?;
    let mut file = File::new(&columns::names(&columns::BRAND));
    for row in rows {
        file.units.insert(row.org_id);
        file.row(&[row.slug, row.name, row.org_id.to_string()])?;
    }
    Ok(file.done())
}
