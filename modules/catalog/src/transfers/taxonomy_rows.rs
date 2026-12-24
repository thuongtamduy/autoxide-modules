//! Một dòng của file danh mục hay thương hiệu: khớp theo khoá (slug), ghi qua `CategoryService` / `BrandService` trong
//! transaction của bên gọi. Ô trống là giữ nguyên; dòng không đổi gì thì không gọi lệnh ghi (không đổi phiên bản).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::imports::ImportRow;
use uuid::Uuid;

use super::cells;
use super::columns;
use super::errors::{at_column, bad, located};
use super::product_line::{cell, locale_cell, plain_cells, uuid_cell};
use super::product_rows::category_by_key;
use super::seo_cells::SeoCells;
use crate::addresses::Page;
use crate::brands::{BrandChanges, BrandService, NewBrand};
use crate::categories::{CategoryChanges, CategoryService, NewCategory, TextInput, fail_if};
use crate::config::Shop;
use crate::entity::{Brand, Category, CategoryText};
use crate::permissions::CATALOG_MANAGE;
use crate::scope;
use crate::seo::meta::HasSeo as _;
use crate::seo::service::write_category_seo;

#[derive(Debug, Clone)]
pub(super) struct CategoryLine {
    shop: Shop,
    pub(super) key: String,
    locale: String,
    name: Option<String>,
    slug: Option<String>,
    description: Option<String>,
    pub(super) parent: Option<String>,
    sort_order: Option<i32>,
    visible: Option<bool>,
    org_id: Option<Uuid>,
    seo: SeoCells,
}

#[derive(Debug, Clone)]
pub(super) struct BrandLine {
    slug: String,
    name: Option<String>,
    org_id: Option<Uuid>,
}

pub(super) fn parse_category(
    row: &ImportRow,
    shop: Shop,
    seo: SeoCells,
) -> Result<CategoryLine, Error> {
    plain_cells(row, &columns::CATEGORY)?;
    let mut problems = Vec::new();
    let sort_order = cells::whole("sort_order", cell(row, "sort_order").as_deref(), &mut problems)
        .map(|value| i32::try_from(value).unwrap_or(i32::MAX));
    let line = CategoryLine {
        key: cell(row, "category").unwrap_or_default(),
        locale: locale_cell(row, &shop),
        name: cell(row, "name"),
        slug: cell(row, "slug"),
        description: cell(row, "description"),
        parent: cell(row, "parent"),
        sort_order,
        visible: cells::yes_no("visible", cell(row, "visible").as_deref(), &mut problems),
        org_id: uuid_cell(row, "org_id", &mut problems),
        seo,
        shop,
    };
    fail_if(problems)?;
    Ok(line)
}

pub(super) fn parse_brand(row: &ImportRow) -> Result<BrandLine, Error> {
    plain_cells(row, &columns::BRAND)?;
    let mut problems = Vec::new();
    let line = BrandLine {
        slug: cell(row, "brand").unwrap_or_default(),
        name: cell(row, "name"),
        org_id: uuid_cell(row, "org_id", &mut problems),
    };
    fail_if(problems)?;
    Ok(line)
}

/// File thương hiệu không có cột `slug`: lỗi của slug là lỗi của cột `brand`.
fn on_brand(error: Error) -> Error {
    let fields = error.fields().iter().map(|field| {
        let mut field = field.clone();
        if field.field == "slug" {
            "brand".clone_into(&mut field.field);
        }
        field
    });
    let fields: Vec<_> = fields.collect();
    if fields.is_empty() { error } else { Error::validation(fields) }
}

fn unit_mismatch() -> Error {
    bad(FieldError::new(
        "org_id",
        "unit_mismatch",
        "this belongs to another unit, and a file cannot move it: leave the cell empty",
    ))
}

/// Của nhánh khác hay không được sửa: một câu như nhau, trước mọi so sánh.
fn no_access(column: &'static str) -> Error {
    bad(FieldError::new(
        column,
        "no_access",
        "belongs to something you cannot change; use another value or ask someone who manages it",
    ))
}

/// Trong một lượt CHẠY THỬ, các dòng phía trên của file sẽ tạo gì (chúng không được ghi nên dòng này không thấy).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Planned {
    /// Danh mục của dòng này: dòng này là thêm một ngôn ngữ cho nó.
    pub itself: bool,
    pub parent: bool,
}

pub(super) async fn apply_category(
    service: &CategoryService,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    line: &CategoryLine,
    planned: Planned,
) -> Result<(), Error> {
    let default = &line.shop.default_locale;
    let found = category_by_key(transaction, &line.key, default, &line.locale, "category").await?;
    let parent = match &line.parent {
        Some(key) => {
            let parent = category_by_key(transaction, key, default, &line.locale, "parent").await?;
            if parent.is_none() && !planned.parent {
                return Err(bad(FieldError::new(
                    "parent",
                    "not_found",
                    "no category has this slug: put the row of the parent above its subcategories",
                )));
            }
            parent
        }
        None => None,
    };
    let Some(id) = found else {
        let Some(name) = line.name.clone() else {
            return Err(bad(FieldError::new("name", "required", "a new category needs a name")));
        };
        if !planned.itself && line.slug.as_ref().is_some_and(|slug| *slug != line.key) {
            return Err(bad(FieldError::new(
                "slug",
                "differs_from_key",
                "for a new category leave `slug` empty or make it equal to `category`",
            )));
        }
        let input = NewCategory {
            org_id: line.org_id,
            parent_id: parent,
            sort_order: line.sort_order.unwrap_or(0),
            visible: line.visible.unwrap_or(true),
            texts: vec![TextInput {
                locale: line.locale.clone(),
                name,
                // Chạy thử, dòng ngôn ngữ thứ hai: thử đúng slug của nó.
                slug: line
                    .slug
                    .clone()
                    .filter(|_| planned.itself)
                    .or_else(|| Some(line.key.clone())),
                description: line.description.clone(),
                ai_label: None,
            }],
        };
        let made = service
            .create_within(transaction, tenant, principal, &line.shop, input)
            .await
            .map_err(|error| at_column("category", located(error)))?;
        return category_seo(service, transaction, tenant, principal, line, made.category.id).await;
    };
    let find = transaction.find::<Category>().filter(Category::ID.eq(id)).for_update();
    let category = find.one().await?.ok_or_else(|| no_access("category"))?;
    let hidden = || no_access("category");
    scope::write(principal, transaction, &CATALOG_MANAGE, category.org_id, hidden)
        .await
        .map_err(|error| at_column("category", error))?;
    if line.org_id.is_some_and(|org| org != category.org_id) {
        return Err(unit_mismatch());
    }
    let find = transaction.find::<CategoryText>().filter(CategoryText::CATEGORY_ID.eq(id));
    let texts = find.all().await?;
    let current = texts.iter().find(|text| text.locale == line.locale);
    let differs = |given: &Option<String>, kept: fn(&CategoryText) -> &String| {
        given.as_ref().is_some_and(|given| {
            current.is_none_or(|text| *kept(text) != given.replace("\r\n", "\n"))
        })
    };
    let text_changes = differs(&line.name, |text| &text.name)
        || differs(&line.slug, |text| &text.slug)
        || differs(&line.description, |text| &text.description);
    let moved_order = line.sort_order.is_some_and(|order| order != category.sort_order);
    let shown = line.visible.is_some_and(|visible| visible != category.visible);
    if text_changes || moved_order || shown {
        let mut changes = CategoryChanges {
            sort_order: line.sort_order,
            visible: line.visible,
            ..CategoryChanges::default()
        };
        if text_changes {
            let name = line.name.clone().or_else(|| current.map(|text| text.name.clone()));
            changes.upsert.push(TextInput {
                locale: line.locale.clone(),
                name: name.unwrap_or_default(),
                slug: line.slug.clone(),
                description: line.description.clone(),
                ai_label: None,
            });
        }
        service
            .update_within(transaction, tenant, principal, &line.shop, id, &changes, None)
            .await
            .map_err(|error| at_column("category", located(error)))?;
    }
    if let Some(parent) = parent
        && category.parent_id != Some(parent)
    {
        service
            .move_within(transaction, tenant, principal, id, Some(parent), None)
            .await
            .map_err(|error| at_column("parent", located(error)))?;
    }
    category_seo(service, transaction, tenant, principal, line, id).await
}

/// SEO của danh mục ở ngôn ngữ của dòng.
async fn category_seo(
    service: &CategoryService,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    line: &CategoryLine,
    id: Uuid,
) -> Result<(), Error> {
    let find = transaction.find::<CategoryText>().filter(CategoryText::CATEGORY_ID.eq(id));
    let texts = find.all().await?;
    let Some(text) = texts.iter().find(|text| text.locale == line.locale) else { return Ok(()) };
    let shown = text.seo();
    let seo = line
        .seo
        .changed(
            transaction,
            Page::Category,
            id,
            &line.locale,
            &text.slug,
            shown,
            &text.canonical_url,
        )
        .await
        .map_err(located)?;
    if let Some(seo) = seo {
        write_category_seo(service, transaction, tenant, principal, id, &line.locale, seo, None)
            .await
            .map_err(|error| at_column("meta_title", located(error)))?;
    }
    Ok(())
}

pub(super) async fn apply_brand(
    service: &BrandService,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    line: &BrandLine,
) -> Result<(), Error> {
    let find = transaction.find::<Brand>().filter(Brand::SLUG.eq(line.slug.clone()));
    let Some(brand) = find.for_update().one().await? else {
        let Some(name) = line.name.clone() else {
            return Err(bad(FieldError::new("name", "required", "a new brand needs a name")));
        };
        let input = NewBrand { org_id: line.org_id, name, slug: Some(line.slug.clone()) };
        service
            .create_within(transaction, tenant, principal, input)
            .await
            .map_err(|error| on_brand(at_column("brand", located(error))))?;
        return Ok(());
    };
    let hidden = || no_access("brand");
    scope::write(principal, transaction, &CATALOG_MANAGE, brand.org_id, hidden)
        .await
        .map_err(|error| at_column("brand", error))?;
    if line.org_id.is_some_and(|org| org != brand.org_id) {
        return Err(unit_mismatch());
    }
    if let Some(name) = &line.name
        && *name != brand.name
    {
        let changes = BrandChanges { name: Some(name.clone()), slug: None };
        service
            .update_within(transaction, tenant, principal, brand.id, changes, None)
            .await
            .map_err(|error| at_column("brand", located(error)))?;
    }
    Ok(())
}
