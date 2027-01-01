//! Tên bản ghi của module cho phần còn lại của chương trình (`autoxide_kernel::resource`): nơi chỉ giữ khoá `catalog.<loại>:<id>` (file đang dùng
//! ở đâu, file của một bản ghi, trang hoạt động) hỏi ở đây xem người gọi có được biết bản ghi đó không, và nó tên gì.
//!
//! | Loại | Ai được biết | Tên |
//! | --- | --- | --- |
//! | `catalog.product`, `catalog.category` | như danh sách quản trị: `catalog.read` ở nút của nó | theo ngôn ngữ người hỏi |
//! | `catalog.brand` | như trên | tên riêng, không dịch |
//! | `catalog.document` | `catalog.documents.read` ở nút của giấy tờ | loại giấy và số |
//! | `catalog.digital_file` | `catalog.digital.read` ở nút của sản phẩm, như `digital/files.rs` | tên file bán |
//!
//! - Core không kiểm lại gì sau câu trả lời này: lọc thiếu là lộ tên, và lộ việc bản ghi có tồn tại. Nên mỗi loại dùng đúng điều kiện của danh sách
//!   của chính nó; ID sai dạng, không có, trong thùng rác, không được xem thì vắng như nhau, không báo lỗi.
//! - Thứ đang bị ẩn khỏi người mua (bản nháp, danh mục ẩn, lệnh hạn chế) vẫn có tên: danh sách quản trị cũng vẫn kể nó.
//! - Không có `url`: module chỉ biết địa chỉ trên website, mà nó tuỳ website và chỉ mở khi hàng đang bán.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::StartContext;
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::closing::{BRAND_KIND, CATEGORY_KIND, PRODUCT_KIND};
use crate::config::Shops;
use crate::digital::DigitalFile;
use crate::digital::files::RECORD_KIND as DIGITAL_FILE_KIND;
use crate::documents::entity::Document;
use crate::documents::files::RECORD_KIND as DOCUMENT_KIND;
use crate::entity::{Brand, Category, CategoryText, Product, ProductTextLine};
use crate::options;
use crate::permissions::{CATALOG_DIGITAL_READ, CATALOG_DOCUMENTS_READ, CATALOG_READ};
use crate::rules::pack;

pub(crate) fn start(context: &mut StartContext<'_>, shops: &Shops) -> Result<(), Error> {
    context.resource_type(PRODUCT_KIND, Arc::new(Products(shops.clone())))?;
    context.resource_type(CATEGORY_KIND, Arc::new(Categories(shops.clone())))?;
    context.resource_type(BRAND_KIND, Arc::new(Brands))?;
    context.resource_type(DOCUMENT_KIND, Arc::new(Documents(shops.clone())))?;
    context.resource_type(DIGITAL_FILE_KIND, Arc::new(DigitalFiles))
}

type Named = HashMap<String, Resource>;

/// ID đúng dạng trong `ids`, do người gọi gõ: sai dạng thì bỏ qua, như bản ghi không có.
fn asked(ids: &[String]) -> Vec<Uuid> {
    ids.iter().filter_map(|id| id.parse().ok()).collect()
}

fn listed(rows: Vec<(Uuid, String)>) -> Named {
    rows.into_iter().map(|(id, name)| (id.to_string(), Resource::new(name))).collect()
}

/// Mỗi bản ghi một tên từ các dòng (ID, ngôn ngữ, tên): ở ngôn ngữ người hỏi, không có thì ở ngôn ngữ mặc định của cửa hàng, rồi ngôn ngữ đầu.
fn in_language(mut rows: Vec<(Uuid, String, String)>, language: Language, default: &str) -> Named {
    let other = |locale: &str| (Language::from_tag(locale) != Some(language), locale != default);
    // Xếp từ hợp ít nhất tới hợp nhất: gom vào `HashMap` thì dòng sau đè dòng trước.
    rows.sort_by(|(_, a, _), (_, b, _)| (other(b), b).cmp(&(other(a), a)));
    listed(rows.into_iter().map(|(id, _, name)| (id, name)).collect())
}

struct Products(Shops);

// `#[async_trait]`: core gọi qua `dyn ResourceResolver`.
#[autoxide_kernel::async_trait]
impl ResourceResolver for Products {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        language: Language,
    ) -> Result<Named, Error> {
        let ids = asked(ids);
        // Lỗi ở đây là "không có quyền" hay "phải xác nhận lại": chỗ hỏi tên không đòi được gì, nên coi như không thấy bản ghi nào.
        let Ok(allowed) = caller.scope(&CATALOG_READ, Product::ORG_ID, None::<Col<Product, Uuid>>)
        else {
            return Ok(Named::new());
        };
        if ids.is_empty() {
            return Ok(Named::new());
        }
        let read = tenant.db().read_latest();
        // Thùng rác tự vắng: câu con chỉ thấy sản phẩm còn sống.
        let seen = read.sub(Product::ID).filter(Product::ID.is_in(ids.clone())).filter(allowed);
        let find = read.find::<ProductTextLine>();
        let find = find.filter(ProductTextLine::PRODUCT_ID.is_in(ids));
        let find = find.filter(ProductTextLine::PRODUCT_ID.in_sub(seen));
        let columns = (ProductTextLine::PRODUCT_ID, ProductTextLine::LOCALE, ProductTextLine::NAME);
        let rows = find.select(columns).all().await?;
        Ok(in_language(rows, language, &self.0.of(tenant).await?.default_locale))
    }
}

struct Categories(Shops);

#[autoxide_kernel::async_trait]
impl ResourceResolver for Categories {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        language: Language,
    ) -> Result<Named, Error> {
        let ids = asked(ids);
        let Ok(allowed) =
            caller.scope(&CATALOG_READ, Category::ORG_ID, None::<Col<Category, Uuid>>)
        else {
            return Ok(Named::new());
        };
        if ids.is_empty() {
            return Ok(Named::new());
        }
        let read = tenant.db().read_latest();
        let seen = read.sub(Category::ID).filter(Category::ID.is_in(ids.clone())).filter(allowed);
        let find = read.find::<CategoryText>().filter(CategoryText::CATEGORY_ID.is_in(ids));
        let find = find.filter(CategoryText::CATEGORY_ID.in_sub(seen));
        let columns = (CategoryText::CATEGORY_ID, CategoryText::LOCALE, CategoryText::NAME);
        let rows = find.select(columns).all().await?;
        Ok(in_language(rows, language, &self.0.of(tenant).await?.default_locale))
    }
}

struct Brands;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Brands {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<Named, Error> {
        let ids = asked(ids);
        let Ok(allowed) = caller.scope(&CATALOG_READ, Brand::ORG_ID, None::<Col<Brand, Uuid>>)
        else {
            return Ok(Named::new());
        };
        if ids.is_empty() {
            return Ok(Named::new());
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Brand>().filter(Brand::ID.is_in(ids)).filter(allowed);
        Ok(listed(find.select((Brand::ID, Brand::NAME)).all().await?))
    }
}

/// Không bao giờ nêu giấy cấp cho ai: đó có thể là tên một người hành nghề.
struct Documents(Shops);

#[autoxide_kernel::async_trait]
impl ResourceResolver for Documents {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        language: Language,
    ) -> Result<Named, Error> {
        let ids = asked(ids);
        // Quyền riêng, không phải `catalog.read`: người chỉ xem hàng không được biết có giấy tờ này.
        let Ok(allowed) =
            caller.scope(&CATALOG_DOCUMENTS_READ, Document::ORG_ID, None::<Col<Document, Uuid>>)
        else {
            return Ok(Named::new());
        };
        if ids.is_empty() {
            return Ok(Named::new());
        }
        let read = tenant.db().read_latest();
        let find = read.find::<Document>().filter(Document::ID.is_in(ids)).filter(allowed);
        let rows = find.select((Document::ID, Document::KIND, Document::NUMBER)).all().await?;
        let (law, shop) = (pack::law()?, self.0.of(tenant).await?);
        let titled = rows.into_iter().map(|(id, kind, number)| {
            // Loại do cửa hàng tự đặt chỉ có mã, không có tên: số giấy đứng một mình.
            let title = law.document_kind(&kind).map_or(number.clone(), |known| {
                let name = options::name_in(&known.names, language.tag(), &shop.default_locale);
                format!("{name} {number}")
            });
            (id, title)
        });
        Ok(listed(titled.collect()))
    }
}

struct DigitalFiles;

#[autoxide_kernel::async_trait]
impl ResourceResolver for DigitalFiles {
    async fn resolve(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        ids: &[String],
        _language: Language,
    ) -> Result<Named, Error> {
        let ids = asked(ids);
        // Như route xem file bán: quyền riêng, ở nút của sản phẩm chứa nó, và sản phẩm không ở trong thùng rác.
        let Ok(allowed) =
            caller.scope(&CATALOG_DIGITAL_READ, Product::ORG_ID, None::<Col<Product, Uuid>>)
        else {
            return Ok(Named::new());
        };
        if ids.is_empty() {
            return Ok(Named::new());
        }
        let read = tenant.db().read_latest();
        let goods = read.sub(Product::ID).filter(allowed);
        let find = read.find::<DigitalFile>().filter(DigitalFile::ID.is_in(ids));
        let find = find.filter(DigitalFile::PRODUCT_ID.exists_in(goods, Product::ID));
        Ok(listed(find.select((DigitalFile::ID, DigitalFile::NAME)).all().await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_theo_ngon_ngu_co_duong_lui() {
        let id = Uuid::from_u128(1);
        let name = |locales: &[&str], language, default: &str| {
            let rows = locales.iter().map(|one| (id, (*one).to_owned(), format!("in {one}")));
            in_language(rows.collect(), language, default).remove(&id.to_string()).unwrap().title
        };
        assert_eq!(name(&["en", "fr", "vi"], Language::En, "vi"), "in en");
        assert_eq!(name(&["vi", "fr", "en"], Language::Vi, "fr"), "in vi");
        // Không có ngôn ngữ người hỏi: ngôn ngữ mặc định, rồi ngôn ngữ đầu.
        assert_eq!(name(&["de", "fr"], Language::En, "fr"), "in fr");
        assert_eq!(name(&["ja", "de", "fr"], Language::En, "vi"), "in de");
        // Cùng một tiếng ở hai vùng: bản mặc định của cửa hàng trước.
        assert_eq!(name(&["en-GB", "en-US"], Language::En, "en-US"), "in en-US");
    }
}
