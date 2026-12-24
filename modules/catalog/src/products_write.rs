//! Các bước ghi dùng chung của tạo, sửa, khôi phục sản phẩm. Mọi hàm chạy TRONG transaction đã khoá dòng sản phẩm.
//!
//! Thứ tự khoá: dòng sản phẩm → danh mục, thương hiệu (khoá chia sẻ) → dòng con. Khoá danh mục TRƯỚC khi chạm bảng nối: lệnh xoá
//! danh mục giữ danh mục rồi mới xoá dòng nối, làm ngược lại thì PostgreSQL báo kẹt khoá.

use std::collections::{BTreeMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::{
    Brand, Category, Price, Product, ProductCategory, ProductImage, ProductText, Variant,
};
use crate::price_plans::entity::PricePlan;
use crate::products::VariantFull;
use crate::products_check::CheckedText;
use crate::seo::edit::Alts;
use crate::seo::former;
use crate::{options, scope, text};

/// Số lần làm lại cả lệnh khi slug tự sinh bị request khác giành mất giữa lúc chọn và lúc ghi.
pub(crate) const SLUG_RETRIES: usize = 20;
const SLUG_BATCHES: u32 = 50;

/// Vì sao một bước ghi hỏng. Tách khỏi `Error` vì trùng khoá thì transaction của PostgreSQL đã hỏng: tìm xem trùng cái gì, hay làm
/// lại với slug khác, phải ở NGOÀI transaction.
pub(crate) enum Clash {
    /// Slug tự sinh vừa bị lấy: làm lại cả lệnh.
    AutoSlug(Error),
    /// SKU hay mã vạch của một trong các biến thể này đã có.
    Codes(Vec<VariantFull>),
    Other(Error),
}

/// Tách lỗi thường ra ngoài: `write_with_retry` chỉ nhìn thấy `Error`, và phải thấy lỗi gốc của database mới biết là hai lệnh kẹt
/// khoá nhau (PostgreSQL `40P01`) để chạy lại. Trùng khoá thì chạy lại y nguyên vô ích, nên đi đường `Ok`.
pub(crate) fn settle<T>(result: Result<T, Clash>) -> Result<Result<T, Clash>, Error> {
    match result {
        Err(Clash::Other(error)) => Err(error),
        settled => Ok(settled),
    }
}

// `?` trên một `Result<_, Error>` trong hàm trả `Clash` tự gọi hàm này.
impl From<Error> for Clash {
    fn from(error: Error) -> Self {
        Clash::Other(error)
    }
}

/// Chọn slug còn trống cho các chữ có slug tự sinh rồi ghi mọi chữ. Bên gọi đã xoá dòng cũ của các ngôn ngữ này.
pub(crate) async fn insert_texts(
    transaction: &TenantTx,
    mut texts: Vec<CheckedText>,
) -> Result<Vec<ProductText>, Clash> {
    let mut rows = Vec::with_capacity(texts.len());
    // Thứ tự cố định: hai lệnh cùng tên ở hai ngôn ngữ không chờ vòng nhau trên index slug.
    texts.sort_by(|a, b| a.row.locale.cmp(&b.row.locale));
    for CheckedText { mut row, auto_slug, .. } in texts {
        if auto_slug {
            row.slug = free_slug(transaction, &row).await?;
        }
        if let Err(error) = transaction.insert(row.clone()).exec().await {
            return Err(match (is_unique_violation(&error), auto_slug) {
                (true, true) => Clash::AutoSlug(slug_taken(&row)),
                (true, false) => Clash::Other(slug_taken(&row)),
                (false, _) => Clash::Other(error),
            });
        }
        rows.push(row);
    }
    Ok(rows)
}

async fn free_slug(transaction: &TenantTx, row: &ProductText) -> Result<String, Error> {
    for batch in 0..SLUG_BATCHES {
        let candidates = text::slug_candidates(&row.slug, batch);
        let taken = transaction
            .find::<ProductText>()
            .filter(ProductText::LOCALE.eq(row.locale.clone()))
            .filter(ProductText::SLUG.is_in(candidates.clone()))
            .select((ProductText::SLUG,))
            .all()
            .await?;
        let mut taken: HashSet<String> = taken.into_iter().map(|(slug,)| slug).collect();
        let former = candidates.clone();
        taken.extend(
            former::taken_by_others(transaction, row.product_id, &row.locale, former).await?,
        );
        if let Some(free) = candidates.into_iter().find(|slug| !taken.contains(slug)) {
            return Ok(free);
        }
    }
    Err(slug_taken(row))
}

pub(crate) fn slug_taken(row: &ProductText) -> Error {
    Error::conflict(
        "catalog.slug_taken",
        "Another product already uses the slug `{slug}` in language `{locale}`.",
    )
    .with_param("slug", &row.slug)
    .with_param("locale", &row.locale)
}

pub(crate) async fn insert_variant(
    transaction: &TenantTx,
    variant: &VariantFull,
) -> Result<(), Clash> {
    transaction.insert(variant.row.clone()).exec().await.map_err(codes_clash([variant]))?;
    if !variant.prices.is_empty() {
        transaction.insert_many(variant.prices.clone()).exec().await?;
    }
    Ok(())
}

/// Trùng khoá khi ghi các biến thể `writing` là trùng SKU hay mã vạch: tổ hợp tuỳ chọn đã được kiểm khi giữ khoá dòng sản phẩm.
// `impl FnOnce`: trả một closure giữ mượn `writing`, chỉ chép khi thật sự trùng.
pub(crate) fn codes_clash<'a>(
    writing: impl IntoIterator<Item = &'a VariantFull>,
) -> impl FnOnce(Error) -> Clash {
    move |error| {
        if is_unique_violation(&error) {
            Clash::Codes(writing.into_iter().cloned().collect())
        } else {
            Clash::Other(error)
        }
    }
}

/// Hai biến thể của cùng lệnh, cùng sản phẩm trùng SKU hay mã vạch.
pub(crate) fn ensure_codes_distinct(variants: &[VariantFull]) -> Result<(), Error> {
    let (mut skus, mut barcodes) = (HashSet::new(), HashSet::new());
    for VariantFull { row, .. } in variants {
        if !skus.insert(&row.sku_key) {
            return Err(sku_taken(&row.sku));
        }
        if let Some(barcode) = &row.barcode
            && !barcodes.insert(barcode)
        {
            return Err(barcode_taken(barcode));
        }
    }
    Ok(())
}

/// Sau khi ghi `variants` của sản phẩm `product_id` hỏng vì trùng khoá (transaction đã bỏ): nói rõ SKU hay mã vạch nào.
pub(crate) async fn which_code(
    tenant: &TenantContext,
    product_id: Uuid,
    variants: &[VariantFull],
) -> Error {
    let keys: Vec<String> = variants.iter().map(|full| full.row.sku_key.clone()).collect();
    let barcodes: Vec<Option<String>> = variants
        .iter()
        .filter(|full| full.row.barcode.is_some())
        .map(|full| full.row.barcode.clone())
        .collect();
    let read = tenant.db().read_latest();
    let others = || read.find::<Variant>().filter(Variant::PRODUCT_ID.ne(product_id));
    match others().filter(Variant::SKU_KEY.is_in(keys)).one().await {
        Err(error) => return error,
        Ok(Some(row)) => return sku_taken(&row.sku),
        Ok(None) => {}
    }
    match others().filter(Variant::BARCODE.is_in(barcodes)).one().await {
        Err(error) => error,
        Ok(Some(row)) => barcode_taken(row.barcode.as_deref().unwrap_or_default()),
        // Bên giành được vừa đổi hay xoá nó: lệnh gửi lại sẽ qua.
        Ok(None) => {
            sku_taken(variants.first().map(|full| full.row.sku.as_str()).unwrap_or_default())
        }
    }
}

fn sku_taken(sku: &str) -> Error {
    Error::conflict("catalog.sku_taken", "Another variant already uses the SKU `{sku}`.")
        .with_param("sku", sku)
}

fn barcode_taken(barcode: &str) -> Error {
    Error::conflict(
        "catalog.barcode_taken",
        "Another variant already uses the barcode `{barcode}`.",
    )
    .with_param("barcode", barcode)
}

/// Đặt danh mục của sản phẩm (thay cả danh sách, theo thứ tự). Danh mục phải ở nút của sản phẩm hay nút trên; của nhánh khác báo
/// như không có.
pub(crate) async fn set_categories(
    transaction: &TenantTx,
    tenant: &TenantContext,
    product: &Product,
    category_ids: &[Uuid],
) -> Result<(), Error> {
    if !category_ids.is_empty() {
        // Khoá chia sẻ, theo thứ tự ID để hai lệnh không chờ vòng nhau.
        let found = transaction
            .find::<Category>()
            .filter(Category::ID.is_in(category_ids.to_vec()))
            .order_asc(Category::ID)
            .for_share()
            .all()
            .await?;
        let units = found.iter().map(|row| row.org_id);
        if found.len() != category_ids.len()
            || !all_visible(transaction, tenant, product.org_id, units).await?
        {
            return Err(Error::validation(vec![FieldError::new(
                "category_ids",
                "not_found",
                "lists a category that does not exist",
            )]));
        }
    }
    transaction
        .delete::<ProductCategory>()
        .filter(ProductCategory::PRODUCT_ID.eq(product.id))
        .exec()
        .await?;
    let rows = category_ids.iter().zip(0..).map(|(category_id, sort_order)| ProductCategory {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        product_id: product.id,
        category_id: *category_id,
        sort_order,
    });
    let rows: Vec<ProductCategory> = rows.collect();
    if !rows.is_empty() {
        transaction.insert_many(rows).exec().await?;
    }
    Ok(())
}

/// Thương hiệu `brand_id` dùng được cho sản phẩm ở nút `org`; giữ khoá chia sẻ để nó không bị xoá giữa chừng.
pub(crate) async fn ensure_brand(
    transaction: &TenantTx,
    tenant: &TenantContext,
    org: Uuid,
    brand_id: Uuid,
) -> Result<(), Error> {
    let found =
        transaction.find::<Brand>().filter(Brand::ID.eq(brand_id)).for_share().one().await?;
    let usable = match found {
        Some(brand) => all_visible(transaction, tenant, org, [brand.org_id]).await?,
        None => false,
    };
    if usable {
        return Ok(());
    }
    Err(Error::validation(vec![FieldError::new("brand_id", "not_found", "no brand has this id")]))
}

/// Mọi nút trong `units` nhìn thấy được từ nút `org`.
async fn all_visible(
    transaction: &TenantTx,
    tenant: &TenantContext,
    org: Uuid,
    units: impl IntoIterator<Item = Uuid>,
) -> Result<bool, Error> {
    let others: Vec<Uuid> = units.into_iter().filter(|unit| *unit != org).collect();
    if others.is_empty() {
        return Ok(true);
    }
    let chain = scope::chain(transaction, tenant, org).await?;
    Ok(others.iter().all(|unit| chain.contains(unit)))
}

pub(crate) async fn set_images(
    transaction: &TenantTx,
    tenant: &TenantContext,
    product_id: Uuid,
    file_ids: &[Uuid],
    alts: &BTreeMap<Uuid, Alts>,
) -> Result<(), Error> {
    transaction
        .delete::<ProductImage>()
        .filter(ProductImage::PRODUCT_ID.eq(product_id))
        .exec()
        .await?;
    let rows = file_ids.iter().zip(0..).map(|(file_id, sort_order)| {
        Ok(ProductImage {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            product_id,
            file_id: *file_id,
            sort_order,
            alts: options::to_json(&alts.get(file_id).cloned().unwrap_or_default())?,
        })
    });
    let rows: Vec<ProductImage> = rows.collect::<Result<_, Error>>()?;
    if !rows.is_empty() {
        transaction.insert_many(rows).exec().await?;
    }
    Ok(())
}

/// Xoá hẳn biến thể `ids` cùng giá và giá đặt riêng. Sổ lịch sử giá ở lại: nó chỉ thêm.
pub(crate) async fn delete_variants(transaction: &TenantTx, ids: Vec<Uuid>) -> Result<(), Error> {
    let plans = PricePlan::VARIANT_ID.is_in(ids.clone());
    transaction.delete::<PricePlan>().filter(plans).exec().await?;
    transaction.delete::<Price>().filter(Price::VARIANT_ID.is_in(ids.clone())).exec().await?;
    transaction.delete::<Variant>().filter(Variant::ID.is_in(ids)).exec().await?;
    Ok(())
}
