//! Tool MCP của bộ sưu tập: cùng service, permission, mã lỗi với REST. Đầu vào phẳng, như `crate::tools`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::http::CollectionResponse;
use super::rules::RulesInput;
use super::service::{CollectionChanges, CollectionService, NewCollection, TextInput};
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::tools::{IdInput, expected, invalid};
use crate::tools_manage::delete_tool;

/// Paging of a list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ListCollectionsInput {
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u32>,
    /// `pagination.next_cursor` of the previous page.
    cursor: Option<String>,
}

/// A new collection, named in one language. Send `product_ids`, or conditions, or neither and add products later.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCollectionInput {
    /// Language of the texts, e.g. `vi`.
    locale: String,
    /// 1 to 200 characters.
    name: String,
    /// Last part of the address. Omitted: made from the name.
    slug: Option<String>,
    /// Plain text, at most 2000 characters.
    description: Option<String>,
    /// Products chosen by hand, at most 500, in display order.
    #[serde(default)]
    product_ids: Vec<Uuid>,
    /// Condition: in one of these categories or in one below them.
    #[serde(default)]
    category_ids: Vec<Uuid>,
    /// Condition: of one of these brands.
    #[serde(default)]
    brand_ids: Vec<Uuid>,
    /// Condition: a buyer pays at least this for a variant, in the smallest unit of the currency you sell in.
    price_from_minor: Option<i64>,
    /// Condition: a buyer pays at most this for that variant.
    price_to_minor: Option<i64>,
    /// Condition: first put on sale within this many days, 1 to 365.
    new_days: Option<i32>,
    /// Condition: that variant has these filterable attributes (`list_attributes`), written `color:red,blue;size:m;weight:2..5`.
    attributes: Option<String>,
    /// `false`: hidden from the website for now.
    visible: Option<bool>,
    /// Show it from this moment.
    starts_at: Option<Timestamp>,
    /// Stop showing it at this moment.
    ends_at: Option<Timestamp>,
    /// Unit of the organization tree. Omitted: the only unit where you may manage collections.
    org_id: Option<Uuid>,
}

/// Changes to a collection; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCollectionInput {
    /// Id of the collection.
    id: Uuid,
    /// The `version` you read (`get_collection`), or `*`.
    version: String,
    /// Language of the texts below. Required when you send one.
    locale: Option<String>,
    /// Name in that language. Required when you send another text.
    name: Option<String>,
    description: Option<String>,
    visible: Option<bool>,
    /// Position among collections, lowest first.
    sort_order: Option<i32>,
    /// Show it from this moment.
    starts_at: Option<Timestamp>,
    /// Stop showing it at this moment.
    ends_at: Option<Timestamp>,
    /// Replaces the whole list of products chosen by hand, in display order. Not for a collection with conditions.
    product_ids: Option<Vec<Uuid>>,
}

/// The products of a collection, chosen by hand.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCollectionProductsInput {
    /// Id of the collection.
    id: Uuid,
    /// The `version` you read (`get_collection`), or `*`.
    version: String,
    /// At most 500, in display order. Replaces the whole list; an empty list removes them all.
    product_ids: Vec<Uuid>,
}

fn new_collection(input: CreateCollectionInput) -> NewCollection {
    let rules = RulesInput {
        category_ids: input.category_ids,
        brand_ids: input.brand_ids,
        price_from_minor: input.price_from_minor,
        price_to_minor: input.price_to_minor,
        new_days: input.new_days,
        attributes: input.attributes,
    };
    let texts = TextInput {
        locale: input.locale,
        name: input.name,
        slug: input.slug,
        description: input.description,
        ..TextInput::default()
    };
    NewCollection {
        org_id: input.org_id,
        rules: Some(rules).filter(|rules| *rules != RulesInput::default()),
        visible: input.visible.unwrap_or(true),
        starts_at: input.starts_at,
        ends_at: input.ends_at,
        sort_order: 0,
        texts: vec![texts],
        product_ids: input.product_ids,
    }
}

fn changes(input: UpdateCollectionInput) -> Result<CollectionChanges, Error> {
    let upsert = match (input.locale, input.name) {
        (Some(locale), Some(name)) => {
            let description = input.description;
            vec![TextInput { locale, name, description, ..TextInput::default() }]
        }
        (None, None) if input.description.is_none() => Vec::new(),
        _ => {
            return Err(invalid(FieldError::new(
                "locale",
                "required",
                "send `locale` and `name` with every text",
            )));
        }
    };
    Ok(CollectionChanges {
        visible: input.visible,
        sort_order: input.sort_order,
        starts_at: input.starts_at.map(Some),
        ends_at: input.ends_at.map(Some),
        product_ids: input.product_ids,
        upsert,
        ..CollectionChanges::default()
    })
}

pub(crate) fn all(service: &Arc<CollectionService>) -> Vec<Tool> {
    let (list, get) = (service.clone(), service.clone());
    let (create, update, products) = (service.clone(), service.clone(), service.clone());
    vec![
        Tool::new(
            "list_collections",
            "List collections of products (such as gifts for a holiday) in display order, hidden ones included; follow \
             `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: ListCollectionsInput| {
                let service = list.clone();
                async move {
                    let order = Some("asc".to_owned());
                    let request = PageInput::new(input.limit, input.cursor, order).page()?;
                    let page = service.list(&tenant, &principal, &request).await?;
                    Ok::<Page<CollectionResponse>, Error>(page.map(CollectionResponse::listed))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "get_collection",
            "Get one collection by id, with its texts in every language, its conditions or products, and its `version`.",
            move |tenant: TenantContext, principal: Principal, input: IdInput| {
                let service = get.clone();
                async move {
                    let full = service.get(&tenant, &principal, input.id).await?;
                    Ok::<_, Error>(CollectionResponse::whole(full))
                }
            },
        )
        .requires(CATALOG_READ)
        .read_only(),
        Tool::new(
            "create_collection",
            "Create a collection of products, chosen by hand or found by conditions. Its texts are labelled `ai_generated`. The \
             website shows it at once unless `visible` is `false` or `starts_at` is later.",
            move |tenant: TenantContext, principal: Principal, input: CreateCollectionInput| {
                let service = create.clone();
                async move {
                    let full = service.create(&tenant, &principal, new_collection(input)).await?;
                    Ok::<_, Error>(CollectionResponse::whole(full))
                }
            },
        )
        .requires(CATALOG_MANAGE),
        Tool::new(
            "update_collection",
            "Change a collection: a text in one language, visibility, position, time window, or the products chosen by hand. The \
             website shows it at once. Send the `version` you read. Returns the collection with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateCollectionInput| {
                let service = update.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let changes = changes(input)?;
                    let full = service.update(&tenant, &principal, id, changes, expected).await?;
                    Ok::<_, Error>(CollectionResponse::whole(full))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        Tool::new(
            "set_collection_products",
            "Replace the whole list of products of a collection chosen by hand. The website shows it at once. Send the `version` \
             you read. Returns the collection with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: SetCollectionProductsInput| {
                let service = products.clone();
                async move {
                    let (id, expected) = (input.id, expected(&input.version)?);
                    let changes = CollectionChanges {
                        product_ids: Some(input.product_ids),
                        ..CollectionChanges::default()
                    };
                    let full = service.update(&tenant, &principal, id, changes, expected).await?;
                    Ok::<_, Error>(CollectionResponse::whole(full))
                }
            },
        )
        .idempotent()
        .requires(CATALOG_MANAGE),
        delete_tool(
            service,
            "delete_collection",
            "Delete a collection for good. Its products stay; its address answers 410 from then on. Send the `version` you read.",
            |service: Arc<CollectionService>, tenant, principal: Principal, id, expected| async move {
                service.delete(&tenant, &principal, id, expected).await
            },
        )
        .requires(CATALOG_MANAGE),
    ]
}
