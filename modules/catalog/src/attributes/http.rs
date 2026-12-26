//! Endpoint quản trị của thuộc tính: định nghĩa, và giá trị của sản phẩm / biến thể. Dòng `///` vào tài liệu OpenAPI (tiếng Anh).

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    NoContent, Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::definitions::{
    AttributeEdits, AttributeFull, AttributeService, ChoiceInput, Kind, NewAttribute,
};
use super::values::{AttributeChanges, ValueFull};
use crate::ai_label;
use crate::categories_http::version;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ, CATALOG_WRITE, CATALOG_WRITE_OWN};
use crate::products::ProductService;
use crate::products_dto::ProductResponse;
use crate::products_edit::Edit;

pub(crate) fn routes(service: Arc<AttributeService>) -> Routes {
    routes![list_attributes, create_attribute, get_attribute, update_attribute, delete_attribute]
        .with_state(service)
}

pub(crate) fn value_routes(service: Arc<ProductService>) -> Routes {
    routes![set_product_attributes, set_variant_attributes].with_state(service)
}

/// Kind of the values of an attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AttributeKindParam {
    /// Plain text per language.
    Text,
    /// A number, with a unit if you like.
    Number,
    /// Yes or no.
    Boolean,
    /// A date.
    Date,
    /// One of the choices.
    Choice,
    /// Any of the choices.
    Choices,
}

impl From<AttributeKindParam> for Kind {
    fn from(kind: AttributeKindParam) -> Self {
        match kind {
            AttributeKindParam::Text => Kind::Text,
            AttributeKindParam::Number => Kind::Number,
            AttributeKindParam::Boolean => Kind::Boolean,
            AttributeKindParam::Date => Kind::Date,
            AttributeKindParam::Choice => Kind::Choice,
            AttributeKindParam::Choices => Kind::Choices,
        }
    }
}

// ---- trả về ------------------------------------------------------------------------------------------------------------

/// The value of one attribute of a product or variant.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AttributeValueResponse {
    attribute_id: Uuid,
    /// Code of the attribute.
    #[schema(example = "material")]
    code: String,
    /// `text`, `number`, `boolean`, `date`, `choice` or `choices`.
    #[schema(example = "choice")]
    kind: String,
    /// By kind: texts by language, a number, `true` / `false`, a date (`2026-01-31`), the code of a choice, or a list of
    /// codes.
    #[schema(example = "cast-iron")]
    value: Value,
}

impl AttributeValueResponse {
    /// Giá trị của `owner` (sản phẩm hay biến thể) trong `values`.
    pub(crate) fn of(values: &[ValueFull], owner: Uuid) -> Vec<Self> {
        let own = values.iter().filter(|one| one.known && one.row.owner_id == owner);
        own.map(|one| AttributeValueResponse {
            attribute_id: one.row.attribute_id,
            code: one.row.code.clone(),
            kind: one.kind.as_str().to_owned(),
            value: one.value.clone(),
        })
        .collect()
    }
}

/// One choice of an attribute.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AttributeChoiceResponse {
    /// Stable key that values refer to.
    #[schema(example = "cast-iron")]
    code: String,
    /// Name per language.
    #[schema(example = json!({"vi": "Gang", "en": "Cast iron"}))]
    names: BTreeMap<String, String>,
}

/// An attribute products can have.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AttributeResponse {
    id: Uuid,
    /// Unit of the organization tree (website) it belongs to; the tenant's root unit when shared by the whole tenant.
    org_id: Uuid,
    /// Stable key; it never changes. A product option with the same code is filtered together with it.
    #[schema(example = "material")]
    code: String,
    /// `text`, `number`, `boolean`, `date`, `choice` or `choices`; it never changes.
    #[schema(example = "choice")]
    kind: String,
    /// Name per language.
    #[schema(example = json!({"vi": "Chất liệu", "en": "Material"}))]
    names: BTreeMap<String, String>,
    /// Unit of the number per language; empty when it has none.
    units: BTreeMap<String, String>,
    /// In display order; empty for the kinds without choices.
    choices: Vec<AttributeChoiceResponse>,
    /// Whether buyers can filter products by it.
    filterable: bool,
    /// Whether the product page shows it.
    visible: bool,
    /// Position among attributes, lowest first; equal positions are in order of creation.
    sort_order: i32,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the attribute (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<AttributeFull> for AttributeResponse {
    fn from(full: AttributeFull) -> Self {
        let choices = full
            .choices
            .into_iter()
            .map(|choice| AttributeChoiceResponse { code: choice.code, names: choice.names });
        AttributeResponse {
            id: full.row.id,
            org_id: full.row.org_id,
            code: full.row.code,
            kind: full.row.kind,
            names: full.names,
            units: full.units,
            choices: choices.collect(),
            filterable: full.row.filterable,
            visible: full.row.visible,
            sort_order: full.row.sort_order,
            created_at: full.row.created_at,
            updated_at: full.row.updated_at,
            version: version(full.row.updated_at),
        }
    }
}

fn tagged(full: AttributeFull) -> Tagged<AttributeResponse> {
    Tagged { version: full.row.updated_at, data: full.into() }
}

// ---- gửi lên -----------------------------------------------------------------------------------------------------------

/// One choice of an attribute, as you send it.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AttributeChoiceRequest {
    /// Stable key: lower-case letters a-z and digits joined by `-`, at most 50 characters. Omitted: made from the first name.
    code: Option<String>,
    /// Name per language, at most 100 characters each.
    #[schema(example = json!({"vi": "Gang", "en": "Cast iron"}))]
    names: BTreeMap<String, String>,
}

pub(super) fn choices(choices: Vec<AttributeChoiceRequest>) -> Vec<ChoiceInput> {
    choices.into_iter().map(|choice| (choice.code, choice.names)).collect()
}

fn default_true() -> bool {
    true
}

/// A new attribute.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAttributeRequest {
    /// Stable key: lower-case letters a-z and digits joined by `-`, at most 30 characters. Omitted: made from the first name.
    /// Give it the code of a product option (`size`) to filter by that option.
    #[schema(example = "material")]
    code: Option<String>,
    kind: AttributeKindParam,
    /// Name per language, at most 100 characters each.
    #[schema(example = json!({"vi": "Chất liệu", "en": "Material"}))]
    names: BTreeMap<String, String>,
    /// Unit per language, for the kind `number`.
    #[serde(default)]
    #[schema(example = json!({}))]
    units: BTreeMap<String, String>,
    /// At most 500, in display order, for the kinds `choice` and `choices`.
    #[serde(default)]
    choices: Vec<AttributeChoiceRequest>,
    /// `true`: buyers can filter products by it. For the kinds `choice`, `choices`, `boolean` and `number`; needs `visible`.
    #[serde(default)]
    filterable: bool,
    /// `false`: the website never shows it.
    #[serde(default = "default_true")]
    visible: bool,
    /// Position among attributes, 0 to 1000000, lowest first.
    #[serde(default)]
    sort_order: i32,
    /// Unit of the organization tree (website). Left out: the only unit where you may manage attributes (the tenant's root
    /// when you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
}

/// Changes to an attribute; omitted fields stay as they are. Its code and kind cannot change.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateAttributeRequest {
    /// Replaces the names of every language.
    names: Option<BTreeMap<String, String>>,
    /// Replaces the units of every language; `{}` removes them.
    units: Option<BTreeMap<String, String>>,
    /// Replaces the whole list (matched by `code`, so send the codes you read). A choice some product has cannot be removed
    /// (`catalog.attribute_choice_in_use`).
    choices: Option<Vec<AttributeChoiceRequest>>,
    filterable: Option<bool>,
    visible: Option<bool>,
    /// 0 to 1000000.
    sort_order: Option<i32>,
}

/// Which attributes to list.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct AttributeListQuery {
    /// Every attribute a product of this unit can have: those of the unit and of the units above it. Omitted: the
    /// attributes of the units you may read.
    usable_in: Option<Uuid>,
}

/// New values of attributes.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetAttributesRequest {
    /// Value by id or code of the attribute, at most 100; `null` removes it, and attributes you leave out keep theirs. By
    /// kind: texts by language (`{"vi": "…"}`, at most 2000 characters each), a number (at most 6 decimal places),
    /// `true` / `false`, a date (`"2026-01-31"`), the code of a choice, or a list of codes.
    #[schema(example = json!({"material": "cast-iron", "weight": 2.5, "waterproof": null}))]
    values: BTreeMap<String, Value>,
}

// ---- endpoint: định nghĩa ----------------------------------------------------------------------------------------------

/// List attributes.
///
/// Requires `catalog.read`. In display order (`sort_order`).
#[endpoint(
    get,
    path = "/attributes",
    permission = "catalog.read",
    params(AttributeListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of attributes.", body = Page<AttributeResponse>),
        (status = 403, description = "You may not read the unit `usable_in`; code `org_out_of_scope`.", body = Problem),
        (status = 422, description = "A paging or filter parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_attributes(
    State(service): State<Arc<AttributeService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(filter): Query<AttributeListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<Page<AttributeResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    let request = PageRequest::try_from(page)?;
    let page = service.list(&tenant, &principal, filter.usable_in, &request).await?;
    Ok(page.map(AttributeResponse::from))
}

/// Create an attribute.
///
/// Requires `catalog.manage`. Products of its unit and of the units below it can have it. Retry safely with an
/// `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/attributes",
    permission = "catalog.manage",
    request_body = CreateAttributeRequest,
    responses(
        (status = 201, description = "Created.", body = Data<AttributeResponse>),
        (status = 400, description = "A language is not enabled for the catalog; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 409, description = "The unit or one above it has an attribute with this code; code `catalog.attribute_code_taken`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_attribute(
    State(service): State<Arc<AttributeService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateAttributeRequest>,
) -> Result<Created<AttributeResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let new = NewAttribute {
        org_id: input.org_id,
        code: input.code,
        kind: input.kind.into(),
        names: input.names,
        units: input.units,
        choices: choices(input.choices),
        filterable: input.filterable,
        visible: input.visible,
        sort_order: input.sort_order,
    };
    let full = service.create(&tenant, &principal, new).await?;
    Ok(Created::new(format!("/catalog/attributes/{}", full.row.id), full.into()))
}

/// Get an attribute.
///
/// Requires `catalog.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/attributes/{id}",
    permission = "catalog.read",
    params(("id" = Uuid, Path, description = "Id of the attribute.")),
    responses(
        (status = 200, description = "The attribute.", body = Data<AttributeResponse>, etag),
        (status = 404, description = "No attribute with this id; code `catalog.attribute_not_found`.", body = Problem),
    )
)]
async fn get_attribute(
    State(service): State<Arc<AttributeService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<AttributeResponse>, Error> {
    principal.may_attempt(&CATALOG_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change an attribute.
///
/// Requires `catalog.manage` and the `If-Match` header. Shows on the website at once; the versions of products stay.
#[endpoint(
    patch,
    path = "/attributes/{id}",
    permission = "catalog.manage",
    params(("id" = Uuid, Path, description = "Id of the attribute."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    request_body = UpdateAttributeRequest,
    responses(
        (status = 200, description = "The attribute after the change.", body = Data<AttributeResponse>, etag),
        (status = 400, description = "A language the attribute does not have yet is not enabled; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No attribute with this id; code `catalog.attribute_not_found`.", body = Problem),
        (status = 409, description = "Products still have a choice you removed; code `catalog.attribute_choice_in_use`.", body = Problem),
        (status = 412, description = "The attribute changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_attribute(
    State(service): State<Arc<AttributeService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateAttributeRequest>,
) -> Result<Tagged<AttributeResponse>, Error> {
    principal.may_attempt(&CATALOG_MANAGE)?;
    let expected = if_match.required()?;
    let edits = AttributeEdits {
        names: input.names,
        units: input.units,
        choices: input.choices.map(choices),
        filterable: input.filterable,
        visible: input.visible,
        sort_order: input.sort_order,
    };
    Ok(tagged(service.update(&tenant, &principal, id, edits, expected).await?))
}

/// Delete an attribute no product has a value of.
///
/// Requires `catalog.manage` and the `If-Match` header. Products in the trash lose their value of it.
///
/// An AI agent's call waits for a person to approve it.
#[endpoint(
    delete,
    path = "/attributes/{id}",
    permission = "catalog.manage",
    approval = "agent",
    params(("id" = Uuid, Path, description = "Id of the attribute."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed it since: `412`.")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No attribute with this id; code `catalog.attribute_not_found`.", body = Problem),
        (status = 409, description = "Products still have a value of it; code `catalog.attribute_in_use`.", body = Problem),
        (status = 412, description = "The attribute changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_attribute(
    State(service): State<Arc<AttributeService>>,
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

// ---- endpoint: giá trị -------------------------------------------------------------------------------------------------

/// Set attributes of a product.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. The attributes are those of the unit of the product and of the units
/// above it (`GET /attributes?usable_in=<org_id of the product>`). A product on sale shows the change at once.
#[endpoint(
    patch,
    path = "/products/{id}/attributes",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetAttributesRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 400, description = "The language of a text is not enabled; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No product with this id; code `catalog.product_not_found`.", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_product_attributes(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetAttributesRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let edit = Edit::Attributes(AttributeChanges { variant_id: None, values: input.values });
    let full = service.edit(&tenant, &principal, id, edit, expected).await?;
    Ok(Tagged { version: full.product.updated_at, data: full.into() })
}

/// Set attributes of one variant.
///
/// Requires `catalog.write` (or `catalog.write_own` for a product you created yourself that has never been on sale) and the
/// `If-Match` header. Only for what differs between variants: a value here replaces that of
/// the product for this variant, and `null` brings it back.
#[endpoint(
    patch,
    path = "/products/{id}/variants/{variant_id}/attributes",
    permission = ["catalog.write", "catalog.write_own"],
    params(("id" = Uuid, Path, description = "Id of the product."), ("variant_id" = Uuid, Path, description = "Id of the variant."), ("If-Match" = String, Header, description = "The `ETag` of the product you read (`*`: whatever the version). Missing: `428`; someone changed the product since: `412`.")),
    request_body = SetAttributesRequest,
    responses(
        (status = 200, description = "The product after the change.", body = Data<ProductResponse>, etag),
        (status = 400, description = "The language of a text is not enabled; code `catalog.locale_not_allowed`.", body = Problem),
        (status = 404, description = "No product with this id (`catalog.product_not_found`), or it has no such variant (`catalog.variant_not_found`).", body = Problem),
        (status = 412, description = "The product changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_variant_attributes(
    State(service): State<Arc<ProductService>>,
    tenant: TenantContext,
    principal: Principal,
    Path((id, variant_id)): Path<(Uuid, Uuid)>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetAttributesRequest>,
) -> Result<Tagged<ProductResponse>, Error> {
    ai_label::may_attempt(&principal, &CATALOG_WRITE, &CATALOG_WRITE_OWN)?;
    let expected = if_match.required()?;
    let changes = AttributeChanges { variant_id: Some(variant_id), values: input.values };
    let edit = Edit::Attributes(changes);
    let full = service.edit(&tenant, &principal, id, edit, expected).await?;
    Ok(Tagged { version: full.product.updated_at, data: full.into() })
}
