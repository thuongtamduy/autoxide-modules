//! Sửa SEO và chữ mô tả ảnh của sản phẩm: các bước ghi mà `ProductService::edit` gọi, trong transaction đã khoá sản phẩm.

use std::collections::BTreeMap;

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, FieldError};
use uuid::Uuid;

use super::meta::{self, Seo};
use crate::categories::{check_locales, fail_if};
use crate::config::Shop;
use crate::entity::{ProductImage, ProductText};
use crate::options;
use crate::products::ProductFull;

/// Chữ mô tả một ảnh theo ngôn ngữ; ngôn ngữ không có chữ thì không có trong đây.
pub(crate) type Alts = BTreeMap<String, String>;
pub(crate) const ALT_MAX: usize = 300;

/// Kiểm chữ mô tả gửi lên; chữ trống là bỏ. Ngôn ngữ mới (không có trong `known`) phải đang bật.
pub(crate) fn check_alts(shop: &Shop, given: Alts, known: &[String]) -> Result<Alts, Error> {
    let mut problems = Vec::new();
    let locales = check_locales(given.keys().map(String::as_str), &mut problems);
    let words: Vec<String> =
        given.values().map(|alt| meta::words("alts", alt, ALT_MAX, &mut problems)).collect();
    fail_if(problems)?;
    let alts: Alts = locales.into_iter().zip(words).filter(|(_, alt)| !alt.is_empty()).collect();
    let refused = alts.keys().find(|locale| !shop.allows(locale) && !known.contains(locale));
    refused.map_or(Ok(()), |locale| Err(shop.not_allowed(locale)))?;
    Ok(alts)
}

/// Thay SEO của sản phẩm trong ngôn ngữ `locale`; `seo` đã kiểm và ở dạng lưu.
pub(crate) async fn set_seo(
    transaction: &TenantTx,
    full: &mut ProductFull,
    locale: &str,
    seo: Seo,
) -> Result<(), Error> {
    let text = full.texts.iter_mut().find(|text| text.locale == locale);
    let text = text.ok_or_else(no_such_language)?;
    text.meta_title = seo.meta_title;
    text.meta_description = seo.meta_description;
    text.canonical_url = seo.canonical_url;
    text.noindex = seo.noindex;
    transaction
        .update::<ProductText>()
        .set(ProductText::META_TITLE, text.meta_title.clone())
        .set(ProductText::META_DESCRIPTION, text.meta_description.clone())
        .set(ProductText::CANONICAL_URL, text.canonical_url.clone())
        .set(ProductText::NOINDEX, text.noindex)
        .filter(ProductText::ID.eq(text.id))
        .exec()
        .await?;
    Ok(())
}

/// Thay chữ mô tả, ở mọi ngôn ngữ, của ảnh `file` của sản phẩm.
pub(crate) async fn set_alts(
    transaction: &TenantTx,
    shop: &Shop,
    full: &mut ProductFull,
    file: Uuid,
    alts: Alts,
) -> Result<(), Error> {
    if !full.image_file_ids.contains(&file) {
        return Err(Error::validation(vec![FieldError::new(
            "file_id",
            "not_found",
            "must be one of the pictures of the product",
        )]));
    }
    let known: Vec<String> =
        full.image_alts.get(&file).into_iter().flat_map(|alts| alts.keys().cloned()).collect();
    let alts = check_alts(shop, alts, &known)?;
    transaction
        .update::<ProductImage>()
        .set(ProductImage::ALTS, options::to_json(&alts)?)
        .filter(ProductImage::PRODUCT_ID.eq(full.product.id))
        .filter(ProductImage::FILE_ID.eq(file))
        .exec()
        .await?;
    if alts.is_empty() {
        full.image_alts.remove(&file);
    } else {
        full.image_alts.insert(file, alts);
    }
    Ok(())
}

pub(crate) fn no_such_language() -> Error {
    Error::validation(vec![FieldError::new(
        "locale",
        "not_found",
        "there is no text in this language",
    )])
}
