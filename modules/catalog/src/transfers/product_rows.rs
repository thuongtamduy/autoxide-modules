//! Một dòng của file sản phẩm (`product_line.rs` đã đọc các ô): ghi qua `ProductService` trong transaction của bên gọi.
//!
//! - **Khớp theo SKU.** Có rồi: sửa biến thể đó và sản phẩm của nó. Chưa có: thêm vào sản phẩm mang `slug` của dòng (ở
//!   ngôn ngữ của dòng), không có thì tạo sản phẩm mới.
//! - **Ô trống là giữ nguyên.** `compare_at_price` (giá gạch) chỉ có trong file XUẤT, khi nhập thì bỏ qua: người bán không
//!   tự gõ giá gạch.
//! - Không đổi gì thì không gọi lệnh ghi giá, nên người không có `catalog.prices.write` vẫn nhập lại được file xuất.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::attribute_cells;
use super::cells::Named;
use super::errors::{at_column, bad, located};
use super::memory::Memory;
use super::product_line::{ProductLine, version_cell};
use crate::addresses::Page;
use crate::attributes::values::AttributeChanges;
use crate::categories::{fail_if, texts_of};
use crate::codes;
use crate::entity::{Brand, Category, CategoryText, Product, ProductText, Variant};
use crate::options::{Choice, OptionInput, OptionValue, ProductOption};
use crate::permissions::CATALOG_WRITE;
use crate::prices::{self, PriceInput};
use crate::products::{
    Kind, NewProduct, ProductFull, ProductService, TextInput, VariantInput, assemble_one,
};
use crate::products_edit::{Details, Edit, VariantChanges};
use crate::products_new::prepare;
use crate::products_write::{self as write, Clash};
use crate::seo::meta::HasSeo as _;
use crate::{scope, text};

/// Danh mục mang khoá `key`. Khoá của một danh mục là slug ở ngôn ngữ mặc định, không có thì ở ngôn ngữ đầu theo mã (đúng
/// như file xuất ghi): đúng một danh mục có khoá đó thì là nó, hơn một thì báo, không chọn bừa. Không danh mục nào thì
/// `key` là slug ở ngôn ngữ khác: ngôn ngữ của dòng, rồi ngôn ngữ nào cũng được nếu chỉ một danh mục dùng.
pub(super) async fn category_by_key(
    transaction: &TenantTx,
    key: &str,
    default_locale: &str,
    locale: &str,
    column: &'static str,
) -> Result<Option<Uuid>, Error> {
    let find = transaction.find::<CategoryText>().filter(CategoryText::SLUG.eq(key.to_owned()));
    let found = find.all().await?;
    if found.is_empty() {
        return Ok(None);
    }
    let ids: Vec<Uuid> = found.iter().map(|text| text.category_id).collect();
    let keyed: Vec<Uuid> = texts_of(transaction, ids.clone())
        .await?
        .into_iter()
        .filter(|(_, texts)| {
            let own = texts.iter().find(|text| text.locale == default_locale);
            own.or_else(|| texts.first()).is_some_and(|text| text.slug == key)
        })
        .map(|(id, _)| id)
        .collect();
    let chosen = match keyed.as_slice() {
        [one] => Some(*one),
        [] => found
            .iter()
            .find(|text| text.locale == locale)
            .map(|text| text.category_id)
            .or_else(|| ids.first().copied().filter(|first| ids.iter().all(|id| id == first))),
        _ => None,
    };
    chosen.map(Some).ok_or_else(|| {
        bad(FieldError::new(
            column,
            "ambiguous",
            "several categories have this slug in different languages: give one of them another slug first",
        ))
    })
}

async fn brand_id(transaction: &TenantTx, slug: &str) -> Result<Uuid, Error> {
    let find = transaction.find::<Brand>().filter(Brand::SLUG.eq(slug.to_owned()));
    let brand = find.one().await?;
    brand.map(|brand| brand.id).ok_or_else(|| {
        bad(FieldError::new(
            "brand",
            "not_found",
            "no brand has this slug: import the brands first, or add it",
        ))
    })
}

async fn category_ids(
    transaction: &TenantTx,
    line: &ProductLine,
    keys: &[String],
) -> Result<Vec<Uuid>, Error> {
    let mut ids = Vec::with_capacity(keys.len());
    for key in keys.iter().take(crate::products::CATEGORIES_MAX + 1) {
        let default = &line.shop.default_locale;
        let found = category_by_key(transaction, key, default, &line.locale, "categories").await?;
        ids.push(found.ok_or_else(|| {
            Error::validation(vec![
                FieldError::new(
                    "categories",
                    "not_found",
                    "no category has the slug `{key}`: import the categories first, or add it",
                )
                .with_param("key", key),
            ])
        })?);
    }
    Ok(ids)
}

/// Lỗi của [`Clash`] thành lỗi theo cột. `write::which_code` đọc ngoài transaction đã hỏng.
async fn refused(tenant: &TenantContext, clash: Clash) -> Error {
    let error = match clash {
        Clash::Codes(writing) => {
            let product = writing.first().map(|one| one.row.product_id).unwrap_or_default();
            write::which_code(tenant, product, &writing).await
        }
        Clash::AutoSlug(error) | Clash::Other(error) => error,
    };
    located(error)
}

/// Khoá nhớ SKU mà dòng tạo nó đã hỏng.
pub(super) fn failed_key(sku: &str) -> String {
    format!("failed/{}", codes::sku_key(sku))
}

fn version_key(product: Uuid, updated_at: Timestamp) -> String {
    format!("{product}/{}", updated_at.as_unix_micros())
}

/// Bên ghi một dòng: service, khách, người chạy lượt nhập và transaction đang mở.
pub(super) struct Writer<'a> {
    pub products: &'a ProductService,
    pub transaction: &'a TenantTx,
    pub tenant: &'a TenantContext,
    pub principal: &'a Principal,
    pub import_id: Uuid,
    /// Phiên bản sản phẩm mà chính lượt này đã ghi, kèm phiên bản gốc: dòng sau của cùng sản phẩm mang đúng bản gốc đó
    /// vẫn qua. Mất
    /// (job chạy lại sau sự cố) thì dòng đó bị báo `stale`, không ghi đè.
    pub written: &'a Memory,
}

impl Writer<'_> {
    pub(super) async fn apply(&self, line: &ProductLine) -> Result<(), Error> {
        let sku_key = codes::sku_key(&line.sku);
        let find = self.transaction.find::<Variant>().filter(Variant::SKU_KEY.eq(sku_key.clone()));
        let by_sku = find.one().await?.map(|variant| (variant.product_id, "sku"));
        let target = match (by_sku, &line.slug) {
            (Some(found), _) => Some(found),
            (None, Some(slug)) => {
                let find = self.transaction.find::<ProductText>();
                let find = find.filter(ProductText::LOCALE.eq(line.locale.clone()));
                let text = find.filter(ProductText::SLUG.eq(slug.clone())).one().await?;
                text.map(|text| (text.product_id, "slug"))
            }
            (None, None) => None,
        };
        match target {
            Some((id, column)) => self.change(line, id, column, &sku_key).await,
            None => {
                let failed = self.written.get(self.import_id, &failed_key(&line.sku));
                if let Some(row) = failed.filter(|row| *row != line.number.to_string()) {
                    return Err(bad(FieldError::new(
                        "sku",
                        "first_row_failed",
                        "row {row} of this SKU failed, so it was not created from this row: fix that row and import again",
                    )
                    .with_param("row", row)));
                }
                let made = self.create(line).await;
                if made.is_err() {
                    self.failed(&line.sku, line.number);
                }
                made
            }
        }
    }

    /// Dòng `number` của SKU này không tạo được gì.
    fn failed(&self, sku: &str, number: u64) {
        let key = failed_key(sku);
        if self.written.get(self.import_id, &key).is_none() {
            self.written.put(self.import_id, key, number.to_string());
        }
    }

    /// Nhớ phiên bản lượt này vừa ghi ([`Writer::written`]).
    fn wrote(&self, product: &Product, origin: String) {
        let key = version_key(product.id, product.updated_at);
        self.written.put(self.import_id, key, origin);
    }

    async fn create(&self, line: &ProductLine) -> Result<(), Error> {
        let Some(name) = line.name.clone() else {
            return Err(bad(FieldError::new("name", "required", "a new product needs a name")));
        };
        let mut options: Vec<ProductOption> = Vec::new();
        let choice = merge_options(&mut options, line, true)?;
        let brand = match &line.brand {
            Some(slug) => Some(brand_id(self.transaction, slug).await?),
            None => None,
        };
        let categories = match &line.categories {
            Some(keys) => category_ids(self.transaction, line, keys).await?,
            None => Vec::new(),
        };
        let price = line.price.map(|amount_minor| PriceInput {
            currency: line.currency.clone(),
            amount_minor,
            compare_at_minor: None,
            tax_included: line.tax_included.unwrap_or(true),
        });
        let input = NewProduct {
            org_id: line.org_id,
            kind: line.kind.unwrap_or(Kind::Physical),
            brand_id: brand,
            tax_category: line.tax_category.clone(),
            category_ids: categories,
            options: options.into_iter().map(option_input).collect(),
            texts: vec![TextInput {
                locale: line.locale.clone(),
                name,
                slug: line.slug.clone(),
                summary: line.summary.clone(),
                description: line.description.clone(),
                unit: line.unit.clone(),
                ai_label: None,
            }],
            variants: vec![VariantInput {
                sku: Some(line.sku.clone()),
                barcode: line.barcode.clone(),
                choice,
                active: line.active.unwrap_or(true),
                size: line.size,
                facts: line.facts.clone(),
                price,
            }],
        };
        let (transaction, tenant, principal) = (self.transaction, self.tenant, self.principal);
        let prepared =
            prepare(transaction, tenant, principal, &line.shop, input).await.map_err(located)?;
        let made = self.products.insert_within(transaction, tenant, principal, &prepared).await;
        // Lỗi quyền không nói trường: dòng có giá thì người thiếu quyền giá thấy lỗi ở cột giá.
        let column = if line.price.is_some() { "price" } else { "sku" };
        match made {
            Ok(full) => {
                self.wrote(&full.product, String::new());
                let sku_key = codes::sku_key(&line.sku);
                let full = self.extras(line, full, &sku_key).await?;
                self.wrote(&full.product, String::new());
                Ok(())
            }
            Err(clash) => Err(at_column(column, refused(tenant, clash).await)),
        }
    }

    /// Một lệnh sửa; lỗi quyền (không nói trường) gắn vào `column`.
    async fn edit(
        &self,
        line: &ProductLine,
        id: Uuid,
        edit: Edit,
        column: &'static str,
    ) -> Result<ProductFull, Error> {
        let (transaction, tenant, principal) = (self.transaction, self.tenant, self.principal);
        let edited = self
            .products
            .edit_within(transaction, tenant, principal, &line.shop, id, edit, None)
            .await;
        match edited {
            Ok(full) => Ok(full),
            Err(Clash::Other(error) | Clash::AutoSlug(error)) => {
                Err(at_column(column, located(error)))
            }
            Err(clash) => Err(refused(tenant, clash).await),
        }
    }

    /// Phần thuộc tính và SEO của dòng, sau khi sản phẩm và biến thể đã có.
    async fn extras(
        &self,
        line: &ProductLine,
        mut full: ProductFull,
        sku_key: &str,
    ) -> Result<ProductFull, Error> {
        let id = full.product.id;
        let variant = full.variants.iter().find(|variant| variant.row.sku_key == sku_key);
        let variant_id = variant.map(|variant| variant.row.id);
        let owners = [
            ("attributes", &line.attributes, None),
            ("variant_attributes", &line.variant_attributes, variant_id),
        ];
        for (column, given, variant_id) in owners {
            let Some(given) = given else { continue };
            let owner = variant_id.unwrap_or(id);
            let values = attribute_cells::changed(given, &full.attributes, owner);
            if values.is_empty() {
                continue;
            }
            let changes = AttributeChanges { variant_id, values };
            full = self
                .edit(line, id, Edit::Attributes(changes), column)
                .await
                .map_err(|error| attribute_cells::located(column, error))?;
        }
        if let Some(edit) = line.warranty.edit(&line.locale) {
            full = self.edit(line, id, Edit::Warranty(edit), "warranty").await?;
        }
        if let Some(current) = full.texts.iter().find(|text| text.locale == line.locale) {
            let seo = line
                .seo
                .changed(
                    self.transaction,
                    Page::Product,
                    id,
                    &line.locale,
                    &current.slug,
                    current.seo(),
                    &current.canonical_url,
                )
                .await
                .map_err(located)?;
            if let Some(seo) = seo {
                let edit = Edit::Seo(line.locale.clone(), seo);
                full = self.edit(line, id, edit, "meta_title").await?;
            }
        }
        Ok(full)
    }

    async fn change(
        &self,
        line: &ProductLine,
        id: Uuid,
        key_column: &'static str,
        sku_key: &str,
    ) -> Result<(), Error> {
        let transaction = self.transaction;
        // Của nhánh khác hay không được sửa: một câu như nhau, và TRƯỚC mọi so sánh — không thì "dòng này không đổi gì"
        // cho đoán được giá, mã của hàng nhánh khác.
        let hidden = || {
            bad(FieldError::new(
                key_column,
                "no_access",
                "belongs to a product you cannot change; use another value or ask someone who manages it",
            ))
        };
        let find = transaction.find::<Product>().filter(Product::ID.eq(id)).for_update();
        let product = find.one().await?.ok_or_else(hidden)?;
        scope::write(self.principal, transaction, &CATALOG_WRITE, product.org_id, hidden)
            .await
            .map_err(|error| at_column(key_column, error))?;
        if line.org_id.is_some_and(|org| org != product.org_id) {
            return Err(bad(FieldError::new(
                "org_id",
                "unit_mismatch",
                "the product belongs to another unit, and a file cannot move it: leave the cell empty",
            )));
        }
        // Giá hẹn đã tới giờ là một phần của sản phẩm mà dòng này so với.
        let product = self.products.settled(transaction, self.tenant, product).await?;
        let before = product.updated_at;
        let mut full = assemble_one(transaction, product).await?;
        // Địa chỉ là khoá để dòng khác khớp vào sản phẩm (nhiều dòng cùng ghi nó): file không đổi địa chỉ đã có.
        let current = full.texts.iter().find(|text| text.locale == line.locale);
        if let (Some(slug), Some(current)) = (&line.slug, current)
            && *slug != current.slug
        {
            return Err(bad(FieldError::new(
                "slug",
                "cannot_change",
                "a file does not change an address that exists: change it in the product, then export again",
            )));
        }

        let mut options = full.options.clone();
        let choice = merge_options(&mut options, line, false)?;
        let details = self.details(line, &full, options).await?;
        if let Some(details) = details {
            full = self.edit(line, id, Edit::Details(details), "name").await?;
        }
        let variant = full.variants.iter().find(|variant| variant.row.sku_key == sku_key);
        match variant {
            Some(variant) => {
                let variant_id = variant.row.id;
                let current_choice = variant.choice.clone();
                if let Some(price) = changed_price(line, variant)? {
                    self.edit(line, id, Edit::SetPrice(variant_id, price), "price").await?;
                }
                // Cùng lý do với `slug`: các dòng ngôn ngữ khác ghi lại lựa chọn cũ sẽ đè giá trị vừa sửa.
                for ((code, value), column) in choice.iter().zip(["value1", "value2", "value3"]) {
                    if current_choice.get(code) != Some(value) {
                        return Err(bad(FieldError::new(
                            column,
                            "cannot_change",
                            "a file does not change the option values of an existing variant: change them in the product",
                        )));
                    }
                }
                let changes = VariantChanges {
                    sku: None,
                    barcode: line.barcode.clone().map(Some),
                    choice: None,
                    active: line.active,
                    weight_grams: line.size.weight_grams.map(Some),
                    length_mm: line.size.length_mm.map(Some),
                    width_mm: line.size.width_mm.map(Some),
                    height_mm: line.size.height_mm.map(Some),
                    image_file_id: None,
                    facts: line.facts.clone(),
                };
                full = self.edit(line, id, Edit::Variant(variant_id, changes), "sku").await?;
            }
            None => {
                let price = line.price.map(|amount_minor| PriceInput {
                    currency: line.currency.clone(),
                    amount_minor,
                    compare_at_minor: None,
                    tax_included: line.tax_included.unwrap_or(true),
                });
                let column = if price.is_some() { "price" } else { "sku" };
                let input = VariantInput {
                    sku: Some(line.sku.clone()),
                    barcode: line.barcode.clone(),
                    choice,
                    active: line.active.unwrap_or(true),
                    size: line.size,
                    facts: line.facts.clone(),
                    price,
                };
                full = self.edit(line, id, Edit::AddVariant(input), column).await?;
            }
        }
        full = self.extras(line, full, sku_key).await?;
        // Chỉ từ chối dòng thật sự đổi thứ gì: nhập lại file cũ không đổi gì thì không sao.
        let changed = full.product.updated_at != before;
        // `origin`: phiên bản trước lần ghi ĐẦU của lượt này (rỗng: lượt này tạo ra sản phẩm). Dòng sau của cùng sản phẩm
        // chỉ qua khi file của nó được xuất đúng ở phiên bản đó.
        let ours = self.written.get(self.import_id, &version_key(id, before));
        let stale = changed
            && line.version.as_ref().is_some_and(|given| {
                *given != version_cell(before)
                    && ours.as_ref().is_none_or(|origin| !origin.is_empty() && origin != given)
            });
        if changed && !stale {
            self.wrote(&full.product, ours.unwrap_or_else(|| version_cell(before)));
        }
        if stale {
            return Err(bad(FieldError::new(
                "version",
                "stale",
                "the product was changed after the file was exported: export again, or clear this cell to overwrite",
            )));
        }
        Ok(())
    }

    /// Phần của chính sản phẩm mà dòng này muốn đổi; `None` khi không có ô nào như vậy.
    async fn details(
        &self,
        line: &ProductLine,
        full: &ProductFull,
        options: Vec<ProductOption>,
    ) -> Result<Option<Details>, Error> {
        let mut details = Details { kind: line.kind, ..Details::default() };
        details.tax_category = line.tax_category.clone().map(Some);
        if let Some(slug) = &line.brand {
            details.brand_id = Some(Some(brand_id(self.transaction, slug).await?));
        }
        if let Some(keys) = &line.categories {
            let ids = category_ids(self.transaction, line, keys).await?;
            // Dòng nối trỏ vào danh mục không còn ở khách này (sau tách khách) không tính là khác.
            let find = self.transaction.find::<Category>();
            let find = find.filter(Category::ID.is_in(full.category_ids.clone()));
            let live: Vec<(Uuid,)> = find.select((Category::ID,)).all().await?;
            let kept: Vec<Uuid> = full
                .category_ids
                .iter()
                .copied()
                .filter(|id| live.iter().any(|(live,)| live == id))
                .collect();
            if kept != ids {
                details.category_ids = Some(ids);
            }
        }
        if options != full.options {
            details.options = Some(options.into_iter().map(option_input).collect());
        }
        let texts = [&line.name, &line.summary, &line.description, &line.unit, &line.slug];
        if texts.iter().any(|one| one.is_some()) {
            let current = full.texts.iter().find(|text| text.locale == line.locale);
            let name = line.name.clone().or_else(|| current.map(|text| text.name.clone()));
            details.upsert.push(TextInput {
                locale: line.locale.clone(),
                name: name.unwrap_or_default(),
                slug: line.slug.clone(),
                summary: line.summary.clone(),
                description: line.description.clone(),
                unit: line.unit.clone(),
                ai_label: None,
            });
        }
        let nothing = details.kind.is_none()
            && details.tax_category.is_none()
            && details.brand_id.is_none()
            && details.category_ids.is_none()
            && details.options.is_none()
            && details.upsert.is_empty();
        Ok((!nothing).then_some(details))
    }
}

/// Giá mới của biến thể đã có, `None` khi dòng không nêu giá hay nêu đúng giá đang có.
fn changed_price(
    line: &ProductLine,
    variant: &crate::products::VariantFull,
) -> Result<Option<PriceInput>, Error> {
    let Some(amount_minor) = line.price else { return Ok(None) };
    let mut problems = Vec::new();
    let currency = prices::currency(line.currency.as_deref(), line.shop.currency, &mut problems);
    fail_if(problems).map_err(located)?;
    let current = variant.price_in(currency);
    let tax_included =
        line.tax_included.unwrap_or_else(|| current.is_none_or(|price| price.tax_included));
    let same = current.is_some_and(|price| {
        price.amount_minor == amount_minor && price.tax_included == tax_included
    });
    Ok((!same).then(|| PriceInput {
        currency: Some(currency.code().to_owned()),
        amount_minor,
        compare_at_minor: None,
        tax_included,
    }))
}

fn option_input(option: ProductOption) -> OptionInput {
    let values = option.values.into_iter().map(|value| (Some(value.code), value.names)).collect();
    OptionInput { code: Some(option.code), names: option.names, values }
}

/// Vị trí của tuỳ chọn hay giá trị ô `named` nói tới: theo mã; không nêu mã thì theo tên ở ngôn ngữ của dòng, rồi theo
/// mã làm từ tên.
fn position<'a>(
    mut known: impl Iterator<Item = (&'a String, &'a crate::options::Names)> + Clone,
    named: &Named,
    locale: &str,
) -> Option<usize> {
    if let Some(code) = &named.code {
        return known.position(|(known, _)| known == code);
    }
    let name = named.name.as_ref()?;
    let slug = text::slug_from(name);
    known
        .clone()
        .position(|(_, names)| names.get(locale) == Some(name))
        .or_else(|| known.position(|(code, _)| Some(code) == slug.as_ref()))
}

/// Đưa tuỳ chọn và giá trị của dòng vào `options` (thêm giá trị mới, đổi tên ở ngôn ngữ của dòng), trả lựa chọn của
/// biến thể. `creating`: sản phẩm mới, được thêm cả tuỳ chọn.
fn merge_options(
    options: &mut Vec<ProductOption>,
    line: &ProductLine,
    creating: bool,
) -> Result<Choice, Error> {
    const COLUMNS: [(&str, &str); 3] =
        [("option1", "value1"), ("option2", "value2"), ("option3", "value3")];
    let mut choice = Choice::new();
    for ((option, value), (option_column, value_column)) in line.options.iter().zip(COLUMNS) {
        let locale = &line.locale;
        let found = position(options.iter().map(|o| (&o.code, &o.names)), option, locale);
        let at = match found {
            Some(at) => at,
            None if creating => {
                let (code, name) = new_entry(option, option_column)?;
                let names = [(locale.clone(), name)].into();
                options.push(ProductOption { code, names, values: Vec::new() });
                options.len() - 1
            }
            None => {
                return Err(bad(FieldError::new(
                    option_column,
                    "not_found",
                    "the product has no such option: add it to the product first (a file only adds values)",
                )));
            }
        };
        let Some(target) = options.get_mut(at) else { continue };
        if let Some(name) = &option.name {
            add_name(&mut target.names, locale, name, creating, option_column)?;
        }
        let found = position(target.values.iter().map(|v| (&v.code, &v.names)), value, locale);
        let code = match found.and_then(|at| target.values.get_mut(at)) {
            Some(known) => {
                if let Some(name) = &value.name {
                    add_name(&mut known.names, locale, name, creating, value_column)?;
                }
                known.code.clone()
            }
            None => {
                let (code, name) = new_entry(value, value_column)?;
                let names = [(locale.clone(), name)].into();
                target.values.push(OptionValue { code: code.clone(), names });
                code
            }
        };
        choice.insert(target.code.clone(), code);
    }
    Ok(choice)
}

/// Thêm tên ở ngôn ngữ còn thiếu. Tên đã có thì file không đổi (nó lặp ở nhiều dòng, dòng sau sẽ đè dòng vừa sửa).
fn add_name(
    names: &mut crate::options::Names,
    locale: &str,
    name: &str,
    creating: bool,
    column: &'static str,
) -> Result<(), Error> {
    match names.get(locale) {
        Some(current) if current != name && !creating => Err(bad(FieldError::new(
            column,
            "cannot_change",
            "a file does not rename an option or a value that has a name: change it in the product",
        ))),
        Some(_) => Ok(()),
        None => {
            names.insert(locale.to_owned(), name.to_owned());
            Ok(())
        }
    }
}

/// Mã và tên của tuỳ chọn hay giá trị mới: thiếu cái này thì lấy từ cái kia.
fn new_entry(named: &Named, column: &'static str) -> Result<(String, String), Error> {
    let code = named.code.clone().or_else(|| named.name.as_deref().and_then(text::slug_from));
    let Some(code) = code else {
        return Err(bad(FieldError::new(
            column,
            "format",
            "write `code|name`, or a name with letters or digits",
        )));
    };
    let name = named.name.clone().unwrap_or_else(|| code.clone());
    Ok((code, name))
}
