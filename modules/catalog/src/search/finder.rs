//! Tìm kiếm chung của core (`GET /api/v1/kernel/find`): sản phẩm, danh mục, thương hiệu, cho người của cửa hàng.
//!
//! - Cùng bảng, cùng quyền `catalog.read`, cùng phạm vi nút với danh sách quản trị của từng loại: gồm bản nháp, hàng ngừng bán, danh mục ẩn; không
//!   gồm thùng rác. Chỉ trả tên, SKU, slug: thứ danh sách đó đã cho thấy.
//! - Khoá tìm ở cột `search_key` của chính bảng ấy, ghi cùng transaction với thứ nó chép, có chỉ mục (m0027). Khác khoá của website (`search.rs`): chỉ tên
//!   và mã, gồm mã của biến thể đã tắt, không tóm tắt, thương hiệu, từ đồng nghĩa.
//! - Mỗi từ gõ phải là đầu một từ, theo thứ tự nào cũng được; ô `q` của danh sách thì khớp chuỗi liền ở bất kỳ đâu.

use std::collections::HashMap;

use autoxide_kernel::access::Permission;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::search::{TextQuery, TextSearch, word_key};
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::categories::texts_of;
use crate::config::Shops;
use crate::entity::{Brand, Category, Product, ProductTextLine, Variant};
use crate::permissions::CATALOG_READ;

const PRODUCTS: TextSearch<Product> = TextSearch::new(Product::SEARCH_KEY, Product::ID);
const CATEGORIES: TextSearch<Category> = TextSearch::new(Category::SEARCH_KEY, Category::ID);
const BRANDS: TextSearch<Brand> = TextSearch::new(Brand::SEARCH_KEY, Brand::ID);

/// Khoá tìm từ các tên.
pub(crate) fn key_of<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    word_key(&names.into_iter().collect::<Vec<_>>().join(" "))
}

/// Khoá tìm của sản phẩm: tên mọi ngôn ngữ, SKU, mã vạch. Mã có thêm dạng viết liền: gõ `cg26` ra `CG-26`.
pub(crate) fn product_key<'a>(
    names: impl IntoIterator<Item = &'a str>,
    codes: impl IntoIterator<Item = &'a str>,
) -> String {
    let mut words: Vec<String> = names.into_iter().map(str::to_owned).collect();
    for code in codes {
        words.push(code_words(code));
    }
    key_of(words.iter().map(String::as_str))
}

/// Mã như người bán gõ, và viết liền khi khác đi.
fn code_words(code: &str) -> String {
    let whole: String = code.chars().filter(|one| one.is_alphanumeric()).collect();
    if whole == code { whole } else { format!("{code} {whole}") }
}

/// Trang đầu của lượt tìm; `None`: không có chữ nào để tìm (`TextSearch::page` khi đó liệt kê tất cả).
fn first_page(query: &SearchQuery) -> Option<PageRequest> {
    TextQuery::parse(&query.text)?;
    Some(PageRequest::first(u32::from(query.limit), Order::Desc))
}

/// Tên ở ngôn ngữ mặc định, không có thì ở ngôn ngữ đầu.
fn preferred<T>(texts: Vec<T>, default: &str, locale: impl Fn(&T) -> &str) -> Option<T> {
    texts.into_iter().min_by_key(|text| (locale(text) != default, locale(text).to_owned()))
}

pub(super) struct Products(pub Shops);

// `#[async_trait]`: core gọi nguồn qua `dyn FinderSource`.
#[autoxide_kernel::async_trait]
impl FinderSource for Products {
    fn kind(&self) -> &'static str {
        "catalog.product"
    }

    fn permission(&self) -> Permission {
        CATALOG_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let Some(page) = first_page(query) else { return Ok(Vec::new()) };
        let allowed = scope.filter(Product::ORG_ID, None::<Col<Product, Uuid>>)?;
        let read = scope.tenant().db().read();
        let select = read.find::<Product>().filter(allowed);
        let rows = PRODUCTS.page(select, Some(&query.text), &page).await?.data;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let shop = self.0.of(scope.tenant()).await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let mut texts: HashMap<Uuid, Vec<ProductTextLine>> = HashMap::new();
        let find = read.find::<ProductTextLine>();
        for text in find.filter(ProductTextLine::PRODUCT_ID.is_in(ids.clone())).all().await? {
            texts.entry(text.product_id).or_default().push(text);
        }
        let mut variants: HashMap<Uuid, Vec<Variant>> = HashMap::new();
        let find = read.find::<Variant>().filter(Variant::PRODUCT_ID.is_in(ids));
        for variant in find.order_asc(Variant::ID).all().await? {
            variants.entry(variant.product_id).or_default().push(variant);
        }
        let found = rows.into_iter().filter_map(|row| {
            let texts = texts.remove(&row.id)?;
            let name = preferred(texts, &shop.default_locale, |text| &text.locale)?.name;
            let sku = shown_sku(variants.remove(&row.id).unwrap_or_default(), &query.text);
            Some(Found::new(row.id, name).subtitle(sku.unwrap_or_default()))
        });
        Ok(found.collect())
    }
}

/// SKU của biến thể có mã khớp nhiều từ gõ nhất, không thì của biến thể đầu.
fn shown_sku(variants: Vec<Variant>, typed: &str) -> Option<String> {
    let words = word_key(typed);
    let hits = |variant: &Variant| {
        let codes = [Some(&variant.sku), variant.barcode.as_ref()].into_iter().flatten();
        let key = product_key([], codes.map(String::as_str));
        words.split_whitespace().filter(|word| key.contains(&format!(" {word}"))).count()
    };
    // `max_by_key` lấy phần tử SAU CÙNG trong các phần tử bằng nhau: đi ngược để được biến thể đầu.
    variants.into_iter().rev().max_by_key(hits).map(|variant| variant.sku)
}

pub(super) struct Categories(pub Shops);

#[autoxide_kernel::async_trait]
impl FinderSource for Categories {
    fn kind(&self) -> &'static str {
        "catalog.category"
    }

    fn permission(&self) -> Permission {
        CATALOG_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let Some(page) = first_page(query) else { return Ok(Vec::new()) };
        let allowed = scope.filter(Category::ORG_ID, None::<Col<Category, Uuid>>)?;
        let read = scope.tenant().db().read();
        let select = read.find::<Category>().filter(allowed);
        let rows = CATEGORIES.page(select, Some(&query.text), &page).await?.data;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let shop = self.0.of(scope.tenant()).await?;
        let mut texts = texts_of(&read, rows.iter().map(|row| row.id)).await?;
        let found = rows.into_iter().filter_map(|row| {
            let text =
                preferred(texts.remove(&row.id)?, &shop.default_locale, |text| &text.locale)?;
            // Slug phân biệt hai danh mục cùng tên; tên danh mục cha thì không: cha có thể ở ngoài phạm vi của người gọi.
            Some(Found::new(row.id, text.name).subtitle(text.slug))
        });
        Ok(found.collect())
    }
}

pub(super) struct Brands;

#[autoxide_kernel::async_trait]
impl FinderSource for Brands {
    fn kind(&self) -> &'static str {
        "catalog.brand"
    }

    fn permission(&self) -> Permission {
        CATALOG_READ.permission()
    }

    async fn find(
        &self,
        scope: &CallerScope<'_>,
        query: &SearchQuery,
    ) -> Result<Vec<Found>, Error> {
        let Some(page) = first_page(query) else { return Ok(Vec::new()) };
        let allowed = scope.filter(Brand::ORG_ID, None::<Col<Brand, Uuid>>)?;
        let read = scope.tenant().db().read();
        let select = read.find::<Brand>().filter(allowed);
        let rows = BRANDS.page(select, Some(&query.text), &page).await?.data;
        Ok(rows.into_iter().map(|row| Found::new(row.id, row.name).subtitle(row.slug)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn khoa_cua_san_pham() {
        let key = product_key(["Chảo gang", "Iron pan"], ["CG-26", "4006381333931"]);
        assert_eq!(key, " chao gang iron pan cg 26 cg26 4006381333931 ");
        assert_eq!(product_key([], []), "");
    }
}
