//! Tool MCP cho AI agent: cùng service, cùng permission, cùng mã lỗi với REST. Đầu vào của tool không được lồng kiểu schema khác
//! (client MCP không hiểu `$ref`), nên tool tạo nhận một biến thể ở dạng phẳng; sản phẩm nhiều biến thể thì thêm từng biến thể.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::IfMatch;
use serde::Deserialize;
use uuid::Uuid;

use crate::brands::{BrandService, NewBrand};
use crate::categories::{self, CategoryFilter, CategoryService, NewCategory};
use crate::categories_http::{BrandResponse, CategoryResponse};
use crate::permissions::{
    CATALOG_DELETE, CATALOG_DELETE_OWN, CATALOG_MANAGE, CATALOG_PRICES_WRITE, CATALOG_PUBLISH,
    CATALOG_READ, CATALOG_WRITE, CATALOG_WRITE_OWN,
};
use crate::prices::PriceInput;
use crate::products::{
    Kind, NewProduct, ProductFilter, ProductService, Size, Status, TextInput, VariantInput,
};
use crate::products_dto::{ProductResponse, ProductSummary};
use crate::products_edit::{Details, Edit};
use crate::stock::StockChoice;
use crate::text;

/// The record to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdInput {
    /// Its id.
    pub(crate) id: Uuid,
}

/// The product to act on, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VersionInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`. If someone changed the product since, the error is
    /// `precondition_failed`.
    version: String,
}

/// Filters of the list of products.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListProductsInput {
    /// Only products with this text in a name, a SKU or a barcode, ignoring case and Vietnamese diacritics.
    q: Option<String>,
    /// `draft`, `active` (on sale) or `inactive`.
    status: Option<String>,
    brand_id: Option<Uuid>,
    /// Only products of this category or of one below it.
    category_id: Option<Uuid>,
    /// Only products with this tax category (`list_tax_categories`); empty: only those without one.
    tax_category: Option<String>,
    /// `in_stock`: an active variant is in some open warehouse. `out_of_stock`: it was in a warehouse and none has it now. Of the
    /// warehouses of units you may read; goods that never were in one are in neither.
    stock: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    order: Option<String>,
}

/// A new product with at most one variant.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateProductInput {
    /// `physical` (the default), `digital`, `service` or `bundle` (then `set_bundle_components`).
    kind: Option<String>,
    /// Language of the texts, e.g. `vi`.
    locale: String,
    /// 1 to 200 characters.
    name: String,
    /// At most 1000 characters.
    summary: Option<String>,
    /// Plain text, at most 20000 characters.
    description: Option<String>,
    /// Unit of sale, such as `piece`.
    unit: Option<String>,
    /// Ids of its categories, the main one first.
    #[serde(default)]
    category_ids: Vec<Uuid>,
    brand_id: Option<Uuid>,
    /// Label of its tax rate group.
    tax_category: Option<String>,
    /// SKU of its variant. Omitted: one is made.
    sku: Option<String>,
    barcode: Option<String>,
    /// List price in the smallest unit of the currency you sell in, tax included: 690,000 VND is `690000`. Needs
    /// `catalog.prices.write`. Omitted: no price yet.
    amount_minor: Option<i64>,
    /// Unit of the organization tree. Omitted: the only unit where you may create products.
    org_id: Option<Uuid>,
}

/// Changes to a product; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateProductInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    /// Language of the texts below. Required when you send one.
    locale: Option<String>,
    /// Name in that language. Required when you send another text.
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    unit: Option<String>,
    /// Replaces the whole list of categories.
    category_ids: Option<Vec<Uuid>>,
    brand_id: Option<Uuid>,
    tax_category: Option<String>,
}

/// A new variant of a product.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddVariantInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    /// One value of every option of the product, by their codes, e.g. `{"size": "26-cm"}`.
    #[serde(default)]
    options: BTreeMap<String, String>,
    /// Omitted: one is made.
    sku: Option<String>,
    barcode: Option<String>,
    /// List price in the smallest unit of the currency you sell in, tax included. Needs `catalog.prices.write`.
    amount_minor: Option<i64>,
}

/// The new list price of a variant.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetPriceInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` of the product you read (`get_product`), or `*`.
    version: String,
    /// Id of the variant.
    variant_id: Uuid,
    /// In the smallest unit of the currency: 690,000 VND is `690000`, $10.50 is `1050`.
    amount_minor: i64,
    /// ISO 4217 code. Omitted: the currency you sell in.
    currency: Option<String>,
    /// Defaults to `true`; a product sold in VND needs prices that include tax.
    tax_included: Option<bool>,
}

/// Filters of the list of categories.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCategoriesInput {
    /// Only the direct children of this category. Not together with `root`.
    parent_id: Option<Uuid>,
    /// `true`: only the root categories.
    root: Option<bool>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// A new category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCategoryInput {
    /// Language of the name, e.g. `vi`.
    locale: String,
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name; when it is taken, the call fails with
    /// `catalog.category_slug_taken` and you choose one.
    slug: Option<String>,
    /// Plain text, at most 2000 characters.
    description: Option<String>,
    /// The category to put it under.
    parent_id: Option<Uuid>,
    /// `false`: the website does not show it yet. Defaults to `true`.
    visible: Option<bool>,
    /// Unit of the organization tree. Omitted: the only unit where you may manage categories.
    org_id: Option<Uuid>,
}

/// Filters of the list of brands.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListBrandsInput {
    /// Only brands whose name contains this text, ignoring case and Vietnamese diacritics.
    q: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// A new brand.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateBrandInput {
    /// 1 to 200 characters.
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name; when it is taken, the call fails with
    /// `catalog.brand_slug_taken` and you choose one.
    slug: Option<String>,
    /// Unit of the organization tree. Omitted: the only unit where you may manage brands.
    org_id: Option<Uuid>,
}

pub(crate) fn invalid(problem: FieldError) -> Error {
    Error::validation(vec![problem])
}

/// `version` của tool ghi, đọc như `If-Match`. Chuỗi rỗng là lỗi đầu vào, không phải "đã có người sửa".
pub(crate) fn expected(version: &str) -> Result<Option<Timestamp>, Error> {
    if version.trim().is_empty() {
        return Err(invalid(FieldError::new(
            "version",
            "required",
            "must be the `version` you read, or `*`",
        )));
    }
    IfMatch::from_value(version).expected()
}

fn price(amount_minor: Option<i64>) -> Option<PriceInput> {
    amount_minor.map(|amount_minor| PriceInput {
        currency: None,
        amount_minor,
        compare_at_minor: None,
        tax_included: true,
    })
}

fn new_product(input: CreateProductInput) -> Result<NewProduct, Error> {
    let kind = Kind::parse(input.kind.as_deref().unwrap_or("physical")).ok_or_else(|| {
        invalid(FieldError::new(
            "kind",
            "invalid",
            "must be `physical`, `digital`, `service` or `bundle`",
        ))
    })?;
    Ok(NewProduct {
        org_id: input.org_id,
        kind,
        brand_id: input.brand_id,
        tax_category: input.tax_category,
        category_ids: input.category_ids,
        options: Vec::new(),
        texts: vec![TextInput {
            locale: input.locale,
            name: input.name,
            slug: None,
            summary: input.summary,
            description: input.description,
            unit: input.unit,
            ai_label: None,
        }],
        variants: vec![VariantInput {
            sku: input.sku,
            barcode: input.barcode,
            choice: BTreeMap::new(),
            active: true,
            size: Size::default(),
            facts: Default::default(),
            price: price(input.amount_minor),
        }],
    })
}

fn details(input: UpdateProductInput) -> Result<Details, Error> {
    let texts = [&input.name, &input.summary, &input.description, &input.unit];
    let upsert = match (input.locale, &input.name) {
        (Some(locale), Some(name)) => vec![TextInput {
            locale,
            name: name.clone(),
            slug: None,
            summary: input.summary,
            description: input.description,
            unit: input.unit,
            ai_label: None,
        }],
        (None, _) if texts.iter().all(|text| text.is_none()) => Vec::new(),
        _ => {
            return Err(invalid(FieldError::new(
                "locale",
                "required",
                "send `locale` and `name` with every text",
            )));
        }
    };
    Ok(Details {
        brand_id: input.brand_id.map(Some),
        tax_category: input.tax_category.map(Some),
        category_ids: input.category_ids,
        upsert,
        ..Details::default()
    })
}

/// Tool sửa sản phẩm: đọc phiên bản, làm một [`Edit`], trả cả sản phẩm.
pub(crate) fn edit_tool<I, F>(
    service: &Arc<ProductService>,
    name: &'static str,
    description: &'static str,
    parts: F,
) -> Tool
where
    I: for<'de> Deserialize<'de> + Validate + Schema + Send + 'static,
    F: Fn(I) -> Result<(Uuid, String, Edit), Error> + Clone + Send + Sync + 'static,
{
    let service = service.clone();
    Tool::new(name, description, move |tenant: TenantContext, principal: Principal, input: I| {
        let (service, parts) = (service.clone(), parts.clone());
        async move {
            let (id, version, edit) = parts(input)?;
            let expected = expected(&version)?;
            let full = service.edit(&tenant, &principal, id, edit, expected).await?;
            Ok::<_, Error>(ProductResponse::from(full))
        }
    })
}

pub(crate) fn products(service: &Arc<ProductService>) -> Vec<Tool> {
    let (list, get, create, delete) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_products",
            "List products, drafts included, newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListProductsInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let status = match input.status.as_deref() {
                        None => None,
                        Some(status) => Some(Status::parse(status).ok_or_else(|| {
                            invalid(FieldError::new("status", "invalid", "must be `draft`, `active` or `inactive`"))
                        })?),
                    };
                    let filter = ProductFilter {
                        status,
                        brand_id: input.brand_id,
                        category_id: input.category_id,
                        tax_category: input.tax_category,
                        q: text::query(input.q.as_deref())?,
                        stock: input.stock.as_deref().map(StockChoice::parse).transpose()?,
                        ..ProductFilter::default()
                    };
                    let page = service.list(&tenant, &principal, &filter, &request).await?;
                    Ok::<Page<ProductSummary>, Error>(page.map(ProductSummary::from))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_product",
            "Get one product by id with its texts, options, variants, prices, categories, pictures and `version`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let full = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(ProductResponse::from(full))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "create_product",
            "Create a product as a draft, with one variant. Its texts are labelled `ai_generated`, so a person must put it on \
             sale. Returns the product with \
             its `version`.",
            move |tenant: TenantContext, principal: Principal, input: CreateProductInput| {
                let service = create.clone();
                async move {
                    let full = service.create(&tenant, &principal, new_product(input)?).await?;
                    Ok::<_, Error>(ProductResponse::from(full))
                }
            },
        )
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
        edit_tool(
            service,
            "update_product",
            "Change the texts of a product in one language, its categories, brand or tax label. A product on sale shows \
             the change at once. Send the `version` you read. Returns the product with its new `version`.",
            |input: UpdateProductInput| {
                let (id, version) = (input.id, input.version.clone());
                Ok((id, version, Edit::Details(details(input)?)))
            },
        )
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
        edit_tool(
            service,
            "add_variant",
            "Add a variant to a product with options. Send the `version` you read.",
            |input: AddVariantInput| {
                let variant = VariantInput {
                    sku: input.sku,
                    barcode: input.barcode,
                    choice: input.options,
                    active: true,
                    size: Size::default(),
            facts: Default::default(),
                    price: price(input.amount_minor),
                };
                Ok((input.id, input.version, Edit::AddVariant(variant)))
            },
        )
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
        edit_tool(
            service,
            "set_price",
            "Set the list price of a variant; buyers see it at once when the product is on sale. Send the `version` of the \
             product you read.",
            |input: SetPriceInput| {
                let price = PriceInput {
                    currency: input.currency,
                    amount_minor: input.amount_minor,
                    compare_at_minor: None,
                    tax_included: input.tax_included.unwrap_or(true),
                };
                Ok((input.id, input.version, Edit::SetPrice(input.variant_id, price)))
            },
        )
        .idempotent()
        .requires(CATALOG_PRICES_WRITE),
        edit_tool(
            service,
            "put_on_sale",
            "Put a product on sale: the website shows it. One with texts labelled `ai_generated` needs a person \
             (`catalog.ai_review_required`). `catalog.not_ready` lists what is missing. From then on it cannot \
             be deleted. Send the `version` you read.",
            |input: VersionInput| Ok((input.id, input.version, Edit::Sale(true))),
        )
        .idempotent()
        .requires(CATALOG_PUBLISH),
        edit_tool(
            service,
            "stop_selling",
            "Stop selling a product: the website takes it out of its lists and marks its page as no longer sold. Send the `version` you read.",
            |input: VersionInput| Ok((input.id, input.version, Edit::Sale(false))),
        )
        .idempotent()
        .requires(CATALOG_PUBLISH),
        Tool::new(
            "delete_product",
            "Move a product that has never been on sale to the trash. Send the `version` you read.",
            move |tenant: TenantContext, principal: Principal, input: VersionInput| {
                let service = delete.clone();
                async move {
                    let expected = expected(&input.version)?;
                    service.delete(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .destructive()
        .requires(CATALOG_DELETE)
        .or_requires(CATALOG_DELETE_OWN),
    ]
}

pub(crate) fn categories(service: &Arc<CategoryService>) -> Vec<Tool> {
    let (list, get, create) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_categories",
            "List product categories in display order. `root` lists the root categories, `parent_id` the direct children of \
             one; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListCategoriesInput| {
                let service = list.clone();
                async move {
                    let order = Some("asc".to_owned());
                    let request = PageInput::new(input.limit, input.cursor, order).page()?;
                    let filter = CategoryFilter {
                        parent_id: input.parent_id,
                        root: input.root.unwrap_or(false),
                    };
                    let page = service.list(&tenant, &principal, &filter, &request).await?;
                    Ok::<Page<CategoryResponse>, Error>(page.map(CategoryResponse::from))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_category",
            "Get one product category by id, with its texts in every language and its `version`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let full = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(CategoryResponse::from(full))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "create_category",
            "Create a product category. The website shows it at once unless `visible` is `false`.",
            move |tenant: TenantContext, principal: Principal, input: CreateCategoryInput| {
                let service = create.clone();
                async move {
                    let new = NewCategory {
                        org_id: input.org_id,
                        parent_id: input.parent_id,
                        sort_order: 0,
                        visible: input.visible.unwrap_or(true),
                        texts: vec![categories::TextInput {
                            locale: input.locale,
                            name: input.name,
                            slug: input.slug,
                            description: input.description,
                            ai_label: None,
                        }],
                    };
                    let full = service.create(&tenant, &principal, new).await?;
                    Ok::<_, Error>(CategoryResponse::from(full))
                }
            },
        )
        .requires(CATALOG_MANAGE),
    ]
}

pub(crate) fn brands(service: &Arc<BrandService>) -> Vec<Tool> {
    let (list, create) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "list_brands",
            "List brands from A to Z; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListBrandsInput| {
                let service = list.clone();
                async move {
                    let order = Some("asc".to_owned());
                    let request = PageInput::new(input.limit, input.cursor, order).page()?;
                    let q = text::query(input.q.as_deref())?;
                    let page = service.list(&tenant, &principal, q.as_deref(), &request).await?;
                    Ok::<Page<BrandResponse>, Error>(page.map(BrandResponse::from))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "create_brand",
            "Create a brand.",
            move |tenant: TenantContext, principal: Principal, input: CreateBrandInput| {
                let service = create.clone();
                async move {
                    let new = NewBrand { org_id: input.org_id, name: input.name, slug: input.slug };
                    let brand = service.create(&tenant, &principal, new).await?;
                    Ok::<_, Error>(BrandResponse::from(brand))
                }
            },
        )
        .requires(CATALOG_MANAGE),
    ]
}
