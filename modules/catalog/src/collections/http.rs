//! Endpoint REST của bộ sưu tập, dưới `/api/v1/catalog/collections`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::rules::{Rules, RulesInput};
use super::service::{
    CollectionChanges, CollectionFull, CollectionService, NewCollection, TextInput,
};
use crate::categories_http::version;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::prices::AMOUNT_MAX;
use crate::products_dto::patch;
use crate::products_edit::Patch;

pub(crate) fn routes(service: Arc<CollectionService>) -> Routes {
    routes![
        list_collections,
        create_collection,
        get_collection,
        update_collection,
        set_collection_products,
        delete_collection,
    ]
    .with_state(service)
}

fn tagged(full: CollectionFull) -> Tagged<CollectionResponse> {
    Tagged { version: full.row.updated_at, data: CollectionResponse::whole(full) }
}

// ---- trả về ------------------------------------------------------------------------------------------------------------

/// Texts of a collection in one language. Everything is plain text: escape it when you put it in HTML.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CollectionTextResponse {
    /// Language (BCP 47).
    #[schema(example = "vi")]
    locale: String,
    #[schema(example = "Quà Tết")]
    name: String,
    /// Last part of the address; unique among collections in the same language.
    #[schema(example = "qua-tet")]
    slug: String,
    /// An empty line separates paragraphs; empty when not set.
    description: String,
    /// Title for search engines; empty: the name.
    meta_title: String,
    /// Summary for search results; empty: the description.
    meta_description: String,
    /// `true` asks search engines not to index the page.
    noindex: bool,
    /// Whether an AI made these texts: `none`, `ai_assisted` or `ai_generated`. What an AI agent writes in this language makes
    /// it `ai_generated`.
    #[schema(example = "none")]
    ai_label: String,
}

/// Which products belong to a collection: a product must meet every condition set.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CollectionRulesResponse {
    /// It is in one of these categories, or in one below them; empty: any.
    category_ids: Vec<Uuid>,
    /// It is of one of these brands; empty: any.
    brand_ids: Vec<Uuid>,
    /// Currency of the two prices below; `null` without a price condition. When you sell in another currency now, nothing
    /// matches: set the prices again.
    currency: Option<String>,
    /// A buyer pays at least this for one of its variants, at the website that asks; `null`: no lower limit.
    price_from_minor: Option<i64>,
    /// A buyer pays at most this for that variant; `null`: no upper limit.
    price_to_minor: Option<i64>,
    /// It was first put on sale within this many days; `null`: any time.
    new_days: Option<i32>,
    /// That variant also has these attributes, written as in `attributes` of `GET /public/products`; `null`: any.
    #[schema(example = "color:red,blue;size:m")]
    attributes: Option<String>,
}

impl From<Rules> for CollectionRulesResponse {
    fn from(rules: Rules) -> Self {
        let price = rules.price.as_ref();
        CollectionRulesResponse {
            currency: price.map(|range| range.currency.clone()),
            price_from_minor: price.map(|range| range.from_minor).filter(|from| *from > 0),
            price_to_minor: price.map(|range| range.to_minor).filter(|to| *to < AMOUNT_MAX),
            category_ids: rules.category_ids,
            brand_ids: rules.brand_ids,
            new_days: rules.new_days,
            attributes: Some(rules.attributes).filter(|raw| !raw.is_empty()),
        }
    }
}

/// A collection: a page of products chosen by hand, or found by conditions.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CollectionResponse {
    id: Uuid,
    /// Unit of the organization tree (website) it belongs to; the tenant's root unit when shared by the whole tenant.
    org_id: Uuid,
    /// Ordered by language.
    translations: Vec<CollectionTextResponse>,
    /// The conditions; `null`: its products are chosen by hand.
    rules: Option<CollectionRulesResponse>,
    /// The products chosen by hand, in display order; not used while it has `rules`. `null` in a list: read the collection.
    product_ids: Option<Vec<Uuid>>,
    /// `false`: hidden from the website.
    visible: bool,
    /// The website shows it from this moment; `null`: at once.
    starts_at: Option<Timestamp>,
    /// The website stops showing it at this moment; `null`: never.
    ends_at: Option<Timestamp>,
    /// Position among collections, lowest first.
    sort_order: i32,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the collection: the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl CollectionResponse {
    /// Bộ đọc đủ mọi phần.
    pub(crate) fn whole(full: CollectionFull) -> Self {
        let ids = full.product_ids.clone();
        CollectionResponse { product_ids: Some(ids), ..CollectionResponse::listed(full) }
    }

    /// Một mục của danh sách: không kèm sản phẩm.
    pub(crate) fn listed(full: CollectionFull) -> Self {
        let translations = full.texts.into_iter().map(|text| CollectionTextResponse {
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            description: text.description,
            meta_title: text.meta_title,
            meta_description: text.meta_description,
            noindex: text.noindex,
            ai_label: text.ai_label,
        });
        CollectionResponse {
            id: full.row.id,
            org_id: full.row.org_id,
            translations: translations.collect(),
            rules: full.rules.map(CollectionRulesResponse::from),
            product_ids: None,
            visible: full.row.visible,
            starts_at: full.row.starts_at,
            ends_at: full.row.ends_at,
            sort_order: full.row.sort_order,
            created_at: full.row.created_at,
            updated_at: full.row.updated_at,
            version: version(full.row.updated_at),
        }
    }
}

// ---- gửi lên -----------------------------------------------------------------------------------------------------------

/// Texts of a collection in one language, as you send them. Plain text. When you edit: a field left out stays, an empty string
/// clears it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CollectionTextRequest {
    /// Language code (BCP 47), one enabled for the catalog (`catalog.locales`).
    #[schema(example = "vi")]
    locale: String,
    /// 1 to 200 characters. Always required, also when you only change another text of the language.
    #[schema(example = "Quà Tết")]
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name (when you edit a language that already
    /// exists: the slug stays). Its former address redirects.
    slug: Option<String>,
    /// At most 2000 characters; an empty line separates paragraphs.
    description: Option<String>,
    /// Title for search engines, at most 300 characters.
    meta_title: Option<String>,
    /// Summary for search results, at most 1000 characters.
    meta_description: Option<String>,
    /// `true` asks search engines not to index the page.
    noindex: Option<bool>,
    /// AI label of the texts of this language: `none`, `ai_assisted` or `ai_generated`. Omitted: stays (what an AI agent sends
    /// is `ai_generated`). Lowering it takes a person with `catalog.publish` (`catalog.ai_label_locked`).
    #[schema(example = "ai_assisted")]
    ai_label: Option<String>,
}

impl From<CollectionTextRequest> for TextInput {
    fn from(text: CollectionTextRequest) -> Self {
        TextInput {
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            description: text.description,
            meta_title: text.meta_title,
            meta_description: text.meta_description,
            noindex: text.noindex,
            ai_label: text.ai_label,
        }
    }
}

/// Conditions of a collection: at least one. A product on sale belongs to it when it meets all of them.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CollectionRulesRequest {
    /// In one of these categories or in one below them; at most 20, of the same unit or of units above it.
    #[serde(default)]
    category_ids: Vec<Uuid>,
    /// Of one of these brands; at most 20, of the same unit or of units above it.
    #[serde(default)]
    brand_ids: Vec<Uuid>,
    /// A buyer pays at least this for one of its variants, in the smallest unit of the currency you sell in. It is the price
    /// the website shows: the one of a store or a temporary one counts, not the list price behind it.
    #[schema(example = 100000)]
    price_from_minor: Option<i64>,
    /// A buyer pays at most this for that same variant.
    #[schema(example = 500000)]
    price_to_minor: Option<i64>,
    /// First put on sale within this many days, 1 to 365.
    #[schema(example = 30)]
    new_days: Option<i32>,
    /// One of its variants on sale has all of these (the same variant the price conditions look at): codes of filterable
    /// attributes of the same unit or of units above it, written as in `attributes` of `GET /public/products`. When an
    /// attribute is deleted or loses its filter, nothing matches.
    #[schema(example = "color:red,blue;size:m")]
    attributes: Option<String>,
}

impl From<CollectionRulesRequest> for RulesInput {
    fn from(rules: CollectionRulesRequest) -> Self {
        RulesInput {
            category_ids: rules.category_ids,
            brand_ids: rules.brand_ids,
            price_from_minor: rules.price_from_minor,
            price_to_minor: rules.price_to_minor,
            new_days: rules.new_days,
            attributes: rules.attributes,
        }
    }
}

fn default_true() -> bool {
    true
}

/// A new collection. Send `rules`, or `product_ids`, or neither and add products later.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateCollectionRequest {
    /// Unit of the organization tree (website). Left out: the only unit where you may manage collections (the tenant's root
    /// when you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
    /// 1 to 20 languages.
    translations: Vec<CollectionTextRequest>,
    /// Find its products by conditions.
    rules: Option<CollectionRulesRequest>,
    /// Its products chosen by hand, at most 500, in display order; of the same unit or of units above it. Not together with
    /// `rules`.
    #[serde(default)]
    product_ids: Vec<Uuid>,
    /// `false`: hidden from the website for now.
    #[serde(default = "default_true")]
    visible: bool,
    /// Show it from this moment.
    starts_at: Option<Timestamp>,
    /// Stop showing it at this moment.
    ends_at: Option<Timestamp>,
    /// Position among collections, 0 to 1000000, lowest first.
    #[serde(default)]
    sort_order: i32,
}

/// Changes to a collection; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCollectionRequest {
    /// Languages to add or change (matched by `locale`).
    #[serde(default)]
    translations: Vec<CollectionTextRequest>,
    /// Languages to remove. At least one stays.
    #[serde(default)]
    remove_locales: Vec<String>,
    /// Replaces all conditions; `null` goes back to the products chosen by hand.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<CollectionRulesRequest>)]
    rules: Patch<CollectionRulesRequest>,
    visible: Option<bool>,
    /// `null`: show it at once.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<Timestamp>)]
    starts_at: Patch<Timestamp>,
    /// `null`: never stop showing it.
    #[serde(default, deserialize_with = "patch")]
    #[schema(value_type = Option<Timestamp>)]
    ends_at: Patch<Timestamp>,
    /// 0 to 1000000.
    sort_order: Option<i32>,
}

/// The products of a collection.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCollectionProductsRequest {
    /// At most 500, in display order; of the unit of the collection or of units above it. Replaces the whole list. The website
    /// shows only those on sale; the others come back by themselves when they are sold again.
    product_ids: Vec<Uuid>,
}

// ---- endpoint ----------------------------------------------------------------------------------------------------------

/// List collections.
///
/// Requires `catalog.read`. In display order (`sort_order`), hidden ones and those outside their time window included.
#[endpoint(
    get,
    path = "/collections",
    permission = "catalog.read",
    params(NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of collections.", body = Page<CollectionResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_collections(
    State(service): State<Arc<CollectionService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<CollectionResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list(&tenant, &principal, &request).await?.map(CollectionResponse::listed))
}

/// Create a collection.
///
/// Requires `catalog.manage`. The website shows it at once unless `visible` is `false` or `starts_at` is later. Retry safely
/// with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/collections",
    permission = "catalog.manage",
    request_body = CreateCollectionRequest,
    responses(
        (status = 201, description = "Created.", body = Data<CollectionResponse>),
        (status = 400, description = "A language is not enabled for the catalog; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 409, description = "A slug is taken; code `catalog.collection_slug_taken`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_collection(
    State(service): State<Arc<CollectionService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateCollectionRequest>,
) -> Result<Created<CollectionResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let new = NewCollection {
        org_id: input.org_id,
        rules: input.rules.map(RulesInput::from),
        visible: input.visible,
        starts_at: input.starts_at,
        ends_at: input.ends_at,
        sort_order: input.sort_order,
        texts: input.translations.into_iter().map(TextInput::from).collect(),
        product_ids: input.product_ids,
    };
    let full = service.create(&tenant, &principal, new).await?;
    let location = format!("/catalog/collections/{}", full.row.id);
    Ok(Created::new(location, CollectionResponse::whole(full)))
}

/// Get a collection.
///
/// Requires `catalog.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/collections/{id}",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the collection.")),
    responses(
        (status = 200, description = "The collection.", body = Data<CollectionResponse>, etag),
        (status = 404, description = "No collection with this id; code `catalog.collection_not_found`.", body = Problem),
    )
)]
async fn get_collection(
    State(service): State<Arc<CollectionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<CollectionResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change a collection: texts, conditions, time window, position.
///
/// Requires `catalog.manage` and the `If-Match` header. The website shows the change at once.
#[endpoint(
    patch,
    path = "/collections/{id}",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the collection."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateCollectionRequest,
    responses(
        (status = 200, description = "The collection after the change.", body = Data<CollectionResponse>, etag),
        (status = 400, description = "A language the collection does not have yet is not enabled; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 403, description = "You may not lower an AI label; code `catalog.ai_label_locked`.", body = Problem),
        (status = 404, description = "No collection with this id; code `catalog.collection_not_found`.", body = Problem),
        (status = 409, description = "A slug is taken; code `catalog.collection_slug_taken`.", body = Problem),
        (status = 412, description = "The collection changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_collection(
    State(service): State<Arc<CollectionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateCollectionRequest>,
) -> Result<Tagged<CollectionResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let changes = CollectionChanges {
        rules: input.rules.map(|rules| rules.map(RulesInput::from)),
        visible: input.visible,
        starts_at: input.starts_at,
        ends_at: input.ends_at,
        sort_order: input.sort_order,
        upsert: input.translations.into_iter().map(TextInput::from).collect(),
        remove_locales: input.remove_locales,
        product_ids: None,
    };
    Ok(tagged(service.update(&tenant, &principal, id, changes, expected).await?))
}

/// Set the products of a collection, in display order.
///
/// Requires `catalog.manage` and the `If-Match` header. Not for a collection with `rules`.
#[endpoint(
    put,
    path = "/collections/{id}/products",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the collection."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = SetCollectionProductsRequest,
    responses(
        (status = 200, description = "The collection after the change.", body = Data<CollectionResponse>, etag),
        (status = 404, description = "No collection with this id; code `catalog.collection_not_found`.", body = Problem),
        (status = 412, description = "The collection changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid, or the collection has `rules`; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_collection_products(
    State(service): State<Arc<CollectionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetCollectionProductsRequest>,
) -> Result<Tagged<CollectionResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let changes =
        CollectionChanges { product_ids: Some(input.product_ids), ..CollectionChanges::default() };
    Ok(tagged(service.update(&tenant, &principal, id, changes, expected).await?))
}

/// Delete a collection.
///
/// Requires `catalog.manage` and the `If-Match` header. Its products stay. Its address answers 410 from then on.
///
/// An AI agent's call waits for a person to approve it.
#[endpoint(
    delete,
    path = "/collections/{id}",
    permission = "catalog.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the collection."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No collection with this id; code `catalog.collection_not_found`.", body = Problem),
        (status = 412, description = "The collection changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_collection(
    State(service): State<Arc<CollectionService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<NoContent, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    service.delete(&tenant, &principal, id, expected).await?;
    Ok(NoContent)
}
