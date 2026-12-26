//! Tool MCP sửa và xoá cấu trúc cửa hàng (danh mục, thương hiệu) và phần sửa sản phẩm mà `tools.rs` không có: thùng rác, ảnh, gỡ biến
//! thể, gỡ giá, gỡ bảo hành. Cùng service, permission, mã lỗi với REST; đầu vào phẳng, như `crate::tools`.
//!
//! Xoá không lấy lại được thì agent chờ người duyệt, ở tool lẫn ở REST (`server/tests/mcp.rs` so hai bên).

use std::future::Future;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{Deleted, PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use crate::brands::{BrandChanges, BrandService};
use crate::categories::{CategoryChanges, CategoryService, TextInput};
use crate::categories_http::{BrandResponse, CategoryResponse};
use crate::permissions::{
    CATALOG_DELETE, CATALOG_MANAGE, CATALOG_PRICES_WRITE, CATALOG_READ, CATALOG_WRITE,
    CATALOG_WRITE_OWN,
};
use crate::products::ProductService;
use crate::products_dto::{ProductResponse, TrashedProductResponse};
use crate::products_edit::Edit;
use crate::products_http::trashed_page;
use crate::tools::{IdInput, edit_tool, expected, invalid};
use crate::variants_warranty::WarrantyEdit;

/// The record to act on, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordInput {
    /// Its id.
    pub(crate) id: Uuid,
    /// Its `version` you read, or `*`. If someone changed it since, the error is `precondition_failed`.
    pub(crate) version: String,
}

/// Which page of a list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PageOnlyInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    pub(crate) limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    pub(crate) cursor: Option<String>,
    /// `desc` (newest first, the default) or `asc`.
    pub(crate) order: Option<String>,
}

/// Changes to a category; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCategoryInput {
    /// Id of the category.
    id: Uuid,
    /// The `version` you read (`get_category`), or `*`.
    version: String,
    /// Language of the texts below, a new one or one it has. Required when you send one.
    locale: Option<String>,
    /// Name in that language. Required when you send another text.
    name: Option<String>,
    /// Last part of the address in that language. The old address redirects to the new one.
    slug: Option<String>,
    /// Plain text, at most 2000 characters; an empty string clears it.
    description: Option<String>,
    /// Languages to remove. At least one stays.
    #[serde(default)]
    remove_locales: Vec<String>,
    /// New position, 0 to 1000000.
    sort_order: Option<i32>,
    /// `false` hides it from the website, with everything below it.
    visible: Option<bool>,
}

/// Where to put a category.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveCategoryInput {
    /// Id of the category.
    id: Uuid,
    /// The `version` you read (`get_category`), or `*`.
    version: String,
    /// The new category above it. Omitted: it becomes a root category.
    parent_id: Option<Uuid>,
}

/// Changes to a brand; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateBrandInput {
    /// Id of the brand.
    id: Uuid,
    /// The `version` you read (`list_brands`), or `*`.
    version: String,
    /// New name, 1 to 200 characters. The slug stays unless you send one.
    name: Option<String>,
    /// New slug: lower-case letters a-z and digits joined by `-`.
    slug: Option<String>,
}

/// The pictures of a product.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetImagesInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    /// Ids of image files (PNG, JPEG, GIF, WebP, AVIF) you may see, at most 20, in display order; the first one stands for the
    /// product. An empty list removes them all. Buyers see only files that are public.
    file_ids: Vec<Uuid>,
}

/// A variant of a product.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VariantIdInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` of the product you read (`get_product`), or `*`.
    version: String,
    /// Id of the variant.
    variant_id: Uuid,
}

/// Which price of a variant.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemovePriceInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` of the product you read (`get_product`), or `*`.
    version: String,
    /// Id of the variant.
    variant_id: Uuid,
    /// ISO 4217 code. Omitted: the currency you sell in.
    currency: Option<String>,
}

/// Tool xoá hẳn một bản ghi theo phiên bản đã đọc: agent chờ người duyệt. Người gọi `delete_tool` thêm permission.
pub(crate) fn delete_tool<S, F, Done>(
    service: &Arc<S>,
    name: &'static str,
    description: &'static str,
    delete: F,
) -> Tool
where
    S: Send + Sync + 'static,
    F: Fn(Arc<S>, TenantContext, Principal, Uuid, Option<Timestamp>) -> Done
        + Clone
        + Send
        + Sync
        + 'static,
    Done: Future<Output = Result<(), Error>> + Send,
{
    let service = service.clone();
    Tool::new(
        name,
        description,
        move |tenant: TenantContext, principal: Principal, input: RecordInput| {
            let (service, delete) = (service.clone(), delete.clone());
            async move {
                let expected = expected(&input.version)?;
                delete(service, tenant, principal, input.id, expected).await?;
                Ok::<_, Error>(Deleted::new(input.id))
            }
        },
    )
    .destructive()
    .requires_approval_for_agent()
}

fn category_changes(input: UpdateCategoryInput) -> Result<CategoryChanges, Error> {
    let upsert = match (input.locale, input.name) {
        (Some(locale), Some(name)) => vec![TextInput {
            locale,
            name,
            slug: input.slug,
            description: input.description,
            ai_label: None,
        }],
        (None, None) if input.slug.is_none() && input.description.is_none() => Vec::new(),
        _ => {
            return Err(invalid(FieldError::new(
                "locale",
                "required",
                "send `locale` and `name` with every text",
            )));
        }
    };
    Ok(CategoryChanges {
        sort_order: input.sort_order,
        visible: input.visible,
        upsert,
        remove_locales: input.remove_locales,
    })
}

pub(crate) fn categories(service: &Arc<CategoryService>) -> Vec<Tool> {
    let (update, moving) = (service.clone(), service.clone());
    vec![
        Tool::new(
            "update_category",
            "Change a product category: its texts in one language, its position, or whether the website shows it. The website \
             shows the change at once. Send the `version` you read. Returns the category with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateCategoryInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let changes = category_changes(input)?;
                    let full = service.update(&tenant, &principal, id, changes, expected).await?;
                    Ok::<_, Error>(CategoryResponse::from(full))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        Tool::new(
            "move_category",
            "Put a product category, with everything below it, under another one or at the top. Send the `version` you read. \
             Returns the category with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: MoveCategoryInput| {
                let service = moving.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let parent = input.parent_id;
                    let full = service.move_to(&tenant, &principal, id, parent, expected).await?;
                    Ok::<_, Error>(CategoryResponse::from(full))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        delete_tool(
            service,
            "delete_category",
            "Delete a product category for good. It must have no categories below it and no rules; products in it just lose it. \
             Send the `version` you read.",
            |service: Arc<CategoryService>, tenant, principal: Principal, id, expected| async move {
                service.delete(&tenant, &principal, id, expected).await
            },
        )
        .requires(CATALOG_MANAGE),
    ]
}

pub(crate) fn brands(service: &Arc<BrandService>) -> Vec<Tool> {
    let update = service.clone();
    vec![
        Tool::new(
            "update_brand",
            "Rename a brand or change its slug. The website shows it at once. Send the `version` you read. Returns the brand \
             with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateBrandInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let changes = BrandChanges { name: input.name, slug: input.slug };
                    let brand = service.update(&tenant, &principal, id, changes, expected).await?;
                    Ok::<_, Error>(BrandResponse::from(brand))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        delete_tool(
            service,
            "delete_brand",
            "Delete a brand for good. No product may have it. Send the `version` you read.",
            |service: Arc<BrandService>, tenant, principal: Principal, id, expected| async move {
                service.delete(&tenant, &principal, id, expected).await
            },
        )
        .requires(CATALOG_MANAGE),
    ]
}

/// Thùng rác sản phẩm.
fn trash(service: &Arc<ProductService>) -> Vec<Tool> {
    let (list, restore, purge) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_trashed_products",
            "List the products in the trash, with who deleted each one, when, and when it is deleted for good; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageOnlyInput| {
                let service = list.clone();
                async move {
                    let request = PageInput::new(input.limit, input.cursor, input.order).page()?;
                    let page = service.list_trash(&tenant, &principal, &request).await?;
                    Ok::<Page<TrashedProductResponse>, Error>(trashed_page(&service, page))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "restore_product",
            "Take a product out of the trash. Returns the product with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = restore.clone();
                async move {
                    let full = service.restore(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(ProductResponse::from(full))
                }
            },
        )
        .requires(CATALOG_DELETE),
        Tool::new(
            "purge_product",
            "Delete a product in the trash for good. It cannot be restored.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = purge.clone();
                async move {
                    service.purge_one(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(Deleted::new(input.id))
                }
            },
        )
        .destructive()
        .requires_approval_for_agent()
        .requires(CATALOG_DELETE),
    ]
}

pub(crate) fn products(service: &Arc<ProductService>) -> Vec<Tool> {
    let images = service.clone();
    let mut tools = trash(service);
    tools.extend([
        Tool::new(
            "set_images",
            "Replace the whole list of pictures of a product, in display order. A product on sale shows it at once. Send the \
             `version` you read. Returns the product with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetImagesInput| {
                let service = images.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let files = input.file_ids;
                    let set = service.put_images(&tenant, &principal, id, files, expected);
                    Ok::<_, Error>(ProductResponse::from(set.await?))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
        edit_tool(
            service,
            "delete_variant",
            "Delete a variant of a product for good, with its prices. Send the `version` of the product you read. Returns the \
             product with its new `version`.",
            |input: VariantIdInput| {
                Ok((input.id, input.version, Edit::RemoveVariant(input.variant_id)))
            },
        )
        .destructive()
        .requires_approval_for_agent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
        // Hai việc dưới gỡ một giá trị đặt lại được bằng `set_price`, `set_warranty`: không phải chờ duyệt, như hai tool đó.
        edit_tool(
            service,
            "remove_price",
            "Remove the list price of a variant in one currency (`set_price` sets one again). Send the `version` of the \
             product you read. Returns the product with its new `version`.",
            |input: RemovePriceInput| {
                let edit = Edit::RemovePrice(input.variant_id, input.currency);
                Ok((input.id, input.version, edit))
            },
        )
        .destructive()
        .requires(CATALOG_PRICES_WRITE),
        edit_tool(
            service,
            "remove_warranty",
            "Remove what a product says about its warranty (`set_warranty` sets it again). Send the `version` you read. \
             Returns the product with its new `version`.",
            |input: RecordInput| {
                Ok((input.id, input.version, Edit::Warranty(WarrantyEdit::Remove)))
            },
        )
        .destructive()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
    ]);
    tools
}
