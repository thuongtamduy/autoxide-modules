//! Tool MCP của thuộc tính: cùng service, permission, mã lỗi với REST. Đầu vào phẳng, như `crate::tools`.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use super::definitions::{AttributeEdits, AttributeService, Kind, NewAttribute};
use super::http::{AttributeChoiceRequest, AttributeResponse, choices};
use super::values::AttributeChanges;
use crate::options::Names;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ, CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;
use crate::products_edit::Edit;
use crate::tools::{IdInput, edit_tool, expected, invalid};
use crate::tools_manage::delete_tool;

/// Which attributes to list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListAttributesInput {
    /// Every attribute a product of this unit can have (`org_id` of the product). Omitted: those of the units you may read.
    usable_in: Option<Uuid>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// A new attribute, named in one language.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAttributeInput {
    /// `text`, `number`, `boolean`, `date`, `choice` (one of `choices`) or `choices` (any of them).
    kind: String,
    /// Language of the names below, e.g. `vi`.
    locale: String,
    /// At most 100 characters.
    name: String,
    /// Stable key, at most 30 lower-case letters a-z, digits and `-`. Omitted: made from the name. Use the code of a product
    /// option (`size`) to let buyers filter by that option.
    code: Option<String>,
    /// Unit of a number, such as `kg`.
    unit: Option<String>,
    /// Names of the choices in display order; their codes are made from the names.
    #[serde(default)]
    choices: Vec<String>,
    /// `true`: buyers can filter products by it. Not for the kinds `text` and `date`.
    filterable: Option<bool>,
    /// Unit of the organization tree. Omitted: the only unit where you may manage attributes.
    org_id: Option<Uuid>,
}

/// Changes to an attribute; omitted fields stay as they are. Its code and kind cannot change.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateAttributeInput {
    /// Id of the attribute.
    id: Uuid,
    /// The `version` you read (`get_attribute`), or `*`.
    version: String,
    /// Name by language (`{"en": "Material"}`). Replaces the names of every language.
    names: Option<BTreeMap<String, String>>,
    /// Unit by language. Replaces the units of every language; `{}` removes them.
    units: Option<BTreeMap<String, String>>,
    /// Replaces the whole list, in display order: send the `code` of every choice you keep. A choice some product has cannot be
    /// removed (`catalog.attribute_choice_in_use`).
    #[schema(inline)]
    choices: Option<Vec<AttributeChoiceRequest>>,
    /// `true`: buyers can filter products by it. Not for the kinds `text` and `date`.
    filterable: Option<bool>,
    /// `false`: buyers do not see it.
    visible: Option<bool>,
    /// 0 to 1000000.
    sort_order: Option<i32>,
}

/// New values of attributes of a product or variant.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetAttributesInput {
    /// Id of the product.
    id: Uuid,
    /// The `version` you read (`get_product`), or `*`.
    version: String,
    /// Set them for this variant only: they replace those of the product. Omitted: for the product.
    variant_id: Option<Uuid>,
    /// Value by code (or id) of the attribute; `null` removes it, and attributes you leave out keep theirs. By kind: texts by
    /// language (`{"vi": "…"}`), a number, `true` / `false`, a date (`"2026-01-31"`), the code of a choice, or a list of codes.
    values: BTreeMap<String, Value>,
}

fn new_attribute(input: CreateAttributeInput) -> Result<NewAttribute, Error> {
    let kind = Kind::parse(&input.kind).ok_or_else(|| {
        invalid(FieldError::new(
            "kind",
            "invalid",
            "must be `text`, `number`, `boolean`, `date`, `choice` or `choices`",
        ))
    })?;
    let locale = input.locale;
    let named = |name: String| Names::from([(locale.clone(), name)]);
    Ok(NewAttribute {
        org_id: input.org_id,
        code: input.code,
        kind,
        names: named(input.name),
        units: input.unit.map(named).unwrap_or_default(),
        choices: input.choices.into_iter().map(|name| (None, named(name))).collect(),
        filterable: input.filterable.unwrap_or(false),
        visible: true,
        sort_order: 0,
    })
}

pub(crate) fn definitions(service: &Arc<AttributeService>) -> Vec<Tool> {
    let (list, get, create, update) =
        (service.clone(), service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_attributes",
            "List the attributes products can have (material, origin, weight…) with their kinds and choices, in display order; \
             follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListAttributesInput| {
                let service = list.clone();
                async move {
                    let order = Some("asc".to_owned());
                    let request = PageInput::new(input.limit, input.cursor, order).page()?;
                    let page =
                        service.list(&tenant, &principal, input.usable_in, &request).await?;
                    Ok::<Page<AttributeResponse>, Error>(page.map(AttributeResponse::from))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_attribute",
            "Get one attribute by id, with its names and choices in every language and its `version`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let full = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(AttributeResponse::from(full))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "create_attribute",
            "Create an attribute products can have. Its code and kind cannot change later. List the attributes first: use one \
             that exists rather than a second one with the same meaning.",
            move |tenant: TenantContext, principal: Principal, input: CreateAttributeInput| {
                let service = create.clone();
                async move {
                    let full =
                        service.create(&tenant, &principal, new_attribute(input)?).await?;
                    Ok::<_, Error>(AttributeResponse::from(full))
                }
            },
        )
        .requires(CATALOG_MANAGE),
        Tool::new(
            "update_attribute",
            "Change the names, units, choices, position or visibility of an attribute. Products on sale show the change at \
             once. Send the `version` you read. Returns the attribute with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateAttributeInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let edits = AttributeEdits {
                        names: input.names,
                        units: input.units,
                        choices: input.choices.map(choices),
                        filterable: input.filterable,
                        visible: input.visible,
                        sort_order: input.sort_order,
                    };
                    let full = service.update(&tenant, &principal, id, edits, expected).await?;
                    Ok::<_, Error>(AttributeResponse::from(full))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        delete_tool(
            service,
            "delete_attribute",
            "Delete an attribute for good. No product may have a value of it. Send the `version` you read.",
            |service: Arc<AttributeService>, tenant, principal: Principal, id, expected| async move {
                service.delete(&tenant, &principal, id, expected).await
            },
        )
        .requires(CATALOG_MANAGE),
    ]
}

pub(crate) fn values(service: &Arc<ProductService>) -> Vec<Tool> {
    vec![
        edit_tool(
            service,
            "set_attributes",
            "Set, change or remove values of attributes of a product or of one variant. `list_attributes` has the codes, kinds \
             and choices. A product on sale shows the change at once. Send the `version` you read. Returns the product with \
             its new `version`.",
            |input: SetAttributesInput| {
                let changes =
                    AttributeChanges { variant_id: input.variant_id, values: input.values };
                Ok((input.id, input.version, Edit::Attributes(changes)))
            },
        )
        .idempotent()
        .requires(CATALOG_WRITE)
        .or_requires(CATALOG_WRITE_OWN),
    ]
}
