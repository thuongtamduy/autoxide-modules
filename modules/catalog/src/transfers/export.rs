//! Xuất file qua khung xuất của core (`POST /api/v1/kernel/exports`, tool `kernel.create_export`): `catalog.products`, `catalog.categories`,
//! `catalog.brands`. Core lo job, kiểm lại người xuất trước mỗi trang, giữ và xoá file, chỉ người tạo tải được. Ở đây chỉ dựng dòng.
//!
//! - Cùng cột với file nhập (`columns.rs`), nên xuất rồi nhập lại không đổi gì.
//! - Chỉ lấy thứ trong phạm vi đọc của người xuất; bộ lọc là điều kiện THÊM bên cạnh phạm vi đó, không bao giờ thay nó. ID lạ hay của chi nhánh
//!   khác thì ra file không dòng nào, không phải lỗi.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::exports::{
    ExportColumn, ExportContext, ExportFilter, ExportHandler, ExportRow, Exporter,
};
use autoxide_kernel::imports::ImportColumn;
use autoxide_kernel::pagination::{Page, PageRequest, Pagination};
use modules_common::csv;
use uuid::Uuid;

use super::cells::Named;
use super::product_line::version_cell;
use super::{attribute_cells, columns, measure_cells};
use crate::attributes::values::{ValueFull, of_products};
use crate::categories::texts_of;
use crate::config::{Shop, Shops};
use crate::entity::{Brand, Category, CategoryText, Product, ProductCategory, ProductText};
use crate::permissions::CATALOG_READ;
use crate::products::{ProductFull, Status, VariantFull, assemble};
use crate::seo::meta::{HasSeo as _, Seo};
use crate::tree;

/// Số danh mục tối đa của một file: chúng phải xếp cha trước con nên đọc cả một lượt.
const CATEGORIES_MAX: u64 = 100_000;

/// Cột của file xuất: đúng tên và lời tả của cột file nhập.
const fn exported<const N: usize>(columns: &[ImportColumn; N]) -> [ExportColumn; N] {
    let mut out = [ExportColumn::text("", ""); N];
    // `while`: trong `const fn` chưa dùng được vòng `for`.
    let mut at = 0;
    while at < N {
        out[at] = ExportColumn::text(columns[at].name(), columns[at].description());
        at += 1;
    }
    out
}

const PRODUCT: [ExportColumn; columns::PRODUCT.len()] = exported(&columns::PRODUCT);
const CATEGORY: [ExportColumn; columns::CATEGORY.len()] = exported(&columns::CATEGORY);
const BRAND: [ExportColumn; columns::BRAND.len()] = exported(&columns::BRAND);

const STATUSES: [&str; 3] =
    [Status::Draft.as_str(), Status::Active.as_str(), Status::Inactive.as_str()];

const ORG: ExportFilter = ExportFilter::uuid(
    "org_id",
    "Only what belongs to exactly this unit, not to the ones below it.",
);
const PRODUCT_FILTERS: [ExportFilter; 4] = [
    ORG,
    ExportFilter::choice("status", &STATUSES, "Only products in this status."),
    ExportFilter::uuid("brand_id", "Only products of this brand."),
    ExportFilter::uuid(
        "category_id",
        "Only products of this category or of one below it, at any depth.",
    ),
];

pub(super) const PRODUCTS: Exporter = Exporter::new(
    "catalog.products",
    "The products you may read, one row for each variant, language and currency. The importer `catalog.products` reads the file back.",
    CATALOG_READ.permission(),
    &PRODUCT,
)
.filters(&PRODUCT_FILTERS);

pub(super) const CATEGORIES: Exporter = Exporter::new(
    "catalog.categories",
    "The categories you may read, one row for each language, parents before the ones below them. The importer `catalog.categories` reads the file back.",
    CATALOG_READ.permission(),
    &CATEGORY,
)
.filters(&[ORG]);

pub(super) const BRANDS: Exporter = Exporter::new(
    "catalog.brands",
    "The brands you may read, one per row. The importer `catalog.brands` reads the file back.",
    CATALOG_READ.permission(),
    &BRAND,
)
.filters(&[ORG]);

/// Các ô `cells`, theo thứ tự cột, thành một dòng. Mọi cột là chữ, như file nhập.
fn row(columns: &[ExportColumn], cells: Vec<String>) -> ExportRow {
    let cells = columns.iter().zip(cells).filter(|(_, cell)| !cell.is_empty());
    cells
        .fold(ExportRow::new(), |row, (column, cell)| row.with(column.name(), csv::exported(&cell)))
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

/// Bốn ô SEO; chỉ ở dòng mang chữ của ngôn ngữ đó (`here`).
fn seo_cells(seo: Seo, here: bool) -> [String; 4] {
    if !here {
        return Default::default();
    }
    [seo.meta_title, seo.meta_description, seo.canonical_url, seo.noindex.to_string()]
}

pub(super) struct ProductExport(pub(super) Shops);

#[autoxide_kernel::async_trait]
impl ExportHandler for ProductExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        const NO_OWNER: Option<Col<Product, Uuid>> = None;
        let principal: &Principal = context.principal();
        let scope = principal.scope(&CATALOG_READ, Product::ORG_ID, NO_OWNER)?;
        let shop = self.0.of(context.tenant()).await?;
        let read = context.tenant().db().read();
        let filters = context.filters();
        let mut wanted = Cond::all().with(scope);
        if let Some(org) = filters.uuid("org_id")? {
            wanted = wanted.with(Product::ORG_ID.eq(org));
        }
        if let Some(status) = filters.text("status")? {
            wanted = wanted.with(Product::STATUS.eq(status.to_owned()));
        }
        if let Some(brand) = filters.uuid("brand_id")? {
            wanted = wanted.with(Product::BRAND_ID.eq(Some(brand)));
        }
        if let Some(category) = filters.uuid("category_id")? {
            let below = tree::subtree(&read, category, false).await?;
            let listed = read
                .sub(ProductCategory::PRODUCT_ID)
                .filter(ProductCategory::CATEGORY_ID.is_in(below));
            wanted = wanted.with(Product::ID.in_sub(listed));
        }
        let found = read.find::<Product>().filter(wanted).page(Product::ID, page).await?;
        let batch = assemble(&read, found.data).await?;
        let brand_ids: Vec<Uuid> = batch.iter().filter_map(|one| one.product.brand_id).collect();
        let brands = read.find::<Brand>().filter(Brand::ID.is_in(brand_ids)).all().await?;
        let brands: HashMap<Uuid, String> =
            brands.into_iter().map(|brand| (brand.id, brand.slug)).collect();
        let category_ids: BTreeSet<Uuid> =
            batch.iter().flat_map(|one| one.category_ids.iter().copied()).collect();
        let keys = keys_of(texts_of(&read, category_ids).await?, &shop.default_locale);
        let ids = batch.iter().map(|one| one.product.id).collect();
        let mut values = of_products(&read, ids).await?;
        let mut data = Vec::new();
        for full in &batch {
            let values = values.remove(&full.product.id).unwrap_or_default();
            product(&mut data, &shop, full, &values, &brands, &keys);
        }
        Ok(Page { data, pagination: found.pagination })
    }
}

/// Các dòng của một sản phẩm: mỗi biến thể một dòng cho mỗi ngôn ngữ và mỗi tiền tệ. MỖI GIÁ TRỊ CHỈ GHI Ở MỘT DÒNG (ô
/// còn lại để trống, nhập là giữ nguyên): sửa một ô thì không dòng nào phía sau ghi giá trị cũ đè lại. Lặp lại chỉ có thứ
/// để khớp dòng (`sku`, `slug`, `locale`, lựa chọn, `version`) mà file không sửa được. Sản phẩm chưa có biến thể nào
/// không có SKU để khớp nên không vào file.
fn product(
    rows: &mut Vec<ExportRow>,
    shop: &Shop,
    full: &ProductFull,
    values: &[ValueFull],
    brands: &HashMap<Uuid, String>,
    keys: &HashMap<Uuid, String>,
) {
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
            rows.push(row(&PRODUCT, cells));
        }
    }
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

pub(super) struct CategoryExport(pub(super) Shops);

#[autoxide_kernel::async_trait]
impl ExportHandler for CategoryExport {
    /// Mọi danh mục trong một trang: file nhập ghi từng dòng theo thứ tự nên cha phải đứng trước con, mà thứ tự đó chỉ biết khi đã có cả cây.
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        const NO_OWNER: Option<Col<Category, Uuid>> = None;
        let principal: &Principal = context.principal();
        let scope = principal.scope(&CATALOG_READ, Category::ORG_ID, NO_OWNER)?;
        let shop = self.0.of(context.tenant()).await?;
        let read = context.tenant().db().read();
        let mut find = read.find::<Category>().filter(scope);
        if let Some(org) = context.filters().uuid("org_id")? {
            find = find.filter(Category::ORG_ID.eq(org));
        }
        let mut found = find.limit(CATEGORIES_MAX + 1).all().await?;
        if u64::try_from(found.len()).unwrap_or(u64::MAX) > CATEGORIES_MAX {
            return Err(Error::conflict(
                "catalog.export_too_large",
                "There are more than {max} categories for one file. Export them unit by unit.",
            )
            .with_param("max", CATEGORIES_MAX));
        }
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
        found.sort_by_cached_key(|row| (depth(row.id), row.sort_order, row.id));
        let ids: BTreeSet<Uuid> =
            found.iter().flat_map(|row| [Some(row.id), row.parent_id]).flatten().collect();
        let mut texts = texts_of(&read, ids).await?;
        let keys = keys_of(texts.clone(), &shop.default_locale);
        let mut data = Vec::new();
        for category in found {
            let own = texts.remove(&category.id).unwrap_or_default();
            let own = default_first(own, &shop.default_locale, |text| &text.locale);
            for (at, one) in own.into_iter().enumerate() {
                let [meta_title, meta_description, canonical_url, noindex] =
                    seo_cells(one.seo(), true);
                // Thứ của danh mục (không theo ngôn ngữ) chỉ ở dòng đầu: xem [`product`].
                let once = |value: String| if at == 0 { value } else { String::new() };
                let cells = vec![
                    text(keys.get(&category.id)),
                    one.locale,
                    one.name,
                    one.slug,
                    one.description,
                    once(text(category.parent_id.and_then(|id| keys.get(&id)))),
                    once(category.sort_order.to_string()),
                    once(category.visible.to_string()),
                    once(category.org_id.to_string()),
                    meta_title,
                    meta_description,
                    canonical_url,
                    noindex,
                ];
                data.push(row(&CATEGORY, cells));
            }
        }
        Ok(Page { data, pagination: Pagination::new(page.limit(), None) })
    }
}

pub(super) struct BrandExport;

#[autoxide_kernel::async_trait]
impl ExportHandler for BrandExport {
    async fn page(
        &self,
        context: &ExportContext,
        page: &PageRequest,
    ) -> Result<Page<ExportRow>, Error> {
        const NO_OWNER: Option<Col<Brand, Uuid>> = None;
        let principal: &Principal = context.principal();
        let scope = principal.scope(&CATALOG_READ, Brand::ORG_ID, NO_OWNER)?;
        let read = context.tenant().db().read();
        let mut find = read.find::<Brand>().filter(scope);
        if let Some(org) = context.filters().uuid("org_id")? {
            find = find.filter(Brand::ORG_ID.eq(org));
        }
        let found = find.page(Brand::ID, page).await?;
        Ok(found.map(|brand| row(&BRAND, vec![brand.slug, brand.name, brand.org_id.to_string()])))
    }
}
