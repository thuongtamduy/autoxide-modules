//! Endpoint REST của tác giả, dưới `/api/v1/content`: `/authors` và `/entries/{id}/authors`. Handler: lấy dữ liệu vào →
//! kiểm permission → gọi service → trả envelope. Đọc cần `content.read`; tạo / sửa / xoá HỒ SƠ tác giả cần
//! `content.manage` (như chuyên mục: tên, ảnh hiện ngay trên mọi bài đã đăng); đặt tác giả cho bài cần `content.write`
//! (bài đang đăng cần thêm `content.publish`, service kiểm).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint};
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest};
use autoxide_kernel::response::{Created, Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version::{IfMatch, Tagged};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::authors::{Author, AuthorChanges, AuthorService, NewAuthor};
use crate::held_files::PublicPhoto;
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ, CONTENT_WRITE};

pub(crate) fn routes(service: Arc<AuthorService>) -> Routes {
    routes![
        list_authors,
        create_author,
        get_author,
        update_author,
        delete_author,
        get_entry_authors,
        set_entry_authors
    ]
    .with_state(service)
}

/// An author profile.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AuthorResponse {
    id: Uuid,
    /// Display name.
    #[schema(example = "Nguyễn Văn An", extensions(("x-data-class" = json!("personal"))))]
    name: String,
    /// Last part of the author's address; unique among authors.
    #[schema(example = "nguyen-van-an")]
    slug: String,
    /// Short biography; empty when not set.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    bio: String,
    /// Id of the photo in the `files` module; `null` when there is none.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    photo_file_id: Option<Uuid>,
    /// The user account this profile belongs to; `null` when not linked. The profile is deleted when that account is.
    /// In the authors of an entry it is also `null` for a profile of a unit where you may not read content (an author
    /// of a unit above, for example).
    user_id: Option<Uuid>,
    /// Unit of the organization tree (website) this belongs to; the tenant's root unit when shared by the whole tenant.
    org_id: Uuid,
    /// AI label of the profile: `none`, `ai_assisted` (an AI helped) or `ai_generated` (an AI wrote most of it). It
    /// shows at once on the website, with the profile.
    #[schema(example = "none")]
    ai_label: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    /// Version of the profile (changes with every edit): the `ETag` of the REST responses, without quotes.
    #[schema(example = "1796112000000000")]
    version: String,
}

impl From<Author> for AuthorResponse {
    fn from(author: Author) -> Self {
        AuthorResponse {
            id: author.id,
            name: author.name,
            slug: author.slug,
            bio: author.bio,
            photo_file_id: author.photo_file_id,
            user_id: author.user_id,
            org_id: author.org_id,
            ai_label: author.ai_label,
            created_at: author.created_at,
            updated_at: author.updated_at,
            version: autoxide_kernel::version::etag(author.updated_at).trim_matches('"').to_owned(),
        }
    }
}

fn tagged(author: Author) -> Tagged<AuthorResponse> {
    Tagged { version: author.updated_at, data: author.into() }
}

/// The result of deleting an author profile.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DeletedAuthorResponse {
    /// Id of the deleted profile.
    deleted: Uuid,
    /// The photo of the profile when anyone with its address can still open it. Deleting the profile stops its photo from
    /// being public, except when another record shows the same file, or when nobody who changed the profile could see the
    /// file of its uploader. Make it private with `DELETE /files/{file_id}/public`, unless something else on the website
    /// shows it. `null`: no photo, or not public any more.
    public_photo: Option<PublicPhotoResponse>,
}

/// A photo that is still public.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct PublicPhotoResponse {
    /// Id of the file in the `files` module.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    file_id: Uuid,
    /// The public address of the file.
    #[schema(extensions(("x-data-class" = json!("personal"))))]
    url: String,
}

impl DeletedAuthorResponse {
    pub(crate) fn new(deleted: Uuid, photo: Option<PublicPhoto>) -> Self {
        let public_photo =
            photo.map(|photo| PublicPhotoResponse { file_id: photo.file_id, url: photo.url });
        DeletedAuthorResponse { deleted, public_photo }
    }
}

/// A new author profile.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAuthorRequest {
    /// Display name, 1 to 200 characters, no line breaks or invisible characters.
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name without accents.
    slug: Option<String>,
    /// Short biography, at most 2000 characters, no invisible characters.
    bio: Option<String>,
    /// Id of the photo in the `files` module.
    photo_file_id: Option<Uuid>,
    /// The user account this profile belongs to (one profile per account).
    user_id: Option<Uuid>,
    /// Unit of the organization tree (website). Left out: the only unit where you may manage it (the tenant's root
    /// when you may everywhere); `org_required` when you work in several.
    org_id: Option<Uuid>,
    /// `none`, `ai_assisted` or `ai_generated`: say it when an AI helped or wrote the profile. Omitted: `none`; a
    /// profile made by an AI agent is always `ai_generated`.
    ai_label: Option<String>,
}

/// Changes to an author profile; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateAuthorRequest {
    /// New display name.
    name: Option<String>,
    /// New slug, same rules as on creation.
    slug: Option<String>,
    /// New biography (empty string clears it).
    bio: Option<String>,
    /// New photo (id of a file in the `files` module).
    photo_file_id: Option<Uuid>,
    /// `true` removes the photo. Not together with `photo_file_id`.
    #[serde(default)]
    clear_photo: bool,
    /// Link the profile to this user account.
    user_id: Option<Uuid>,
    /// `true` unlinks the profile from its user account. Not together with `user_id`.
    #[serde(default)]
    clear_user: bool,
    /// New AI label: `none`, `ai_assisted` or `ai_generated`. Only a person with `content.publish` can lower it
    /// (`content.ai_label_locked`). A change of the name, slug, biography or photo by an AI agent raises it to
    /// `ai_generated`.
    ai_label: Option<String>,
}

/// The authors of an entry, in display order.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetEntryAuthorsRequest {
    /// Author ids in display order; at most 20, no repeats. An empty list removes every author.
    author_ids: Vec<Uuid>,
}

/// List author profiles.
///
/// Requires `content.read`. Newest first unless `order=asc`.
#[endpoint(
    get,
    path = "/authors",
    permission = "content.read",
    params(PageQuery),
    responses(
        (status = 200, description = "One page of authors.", body = Page<AuthorResponse>),
        (status = 422, description = "A paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_authors(
    State(service): State<Arc<AuthorService>>,
    tenant: TenantContext,
    principal: Principal,
    Query(page): Query<PageQuery>,
) -> Result<Page<AuthorResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let request = PageRequest::try_from(page)?;
    Ok(service.list(&tenant, &principal, &request).await?.map(AuthorResponse::from))
}

/// Create an author profile.
///
/// Requires `content.manage`. Retry safely with an `Idempotency-Key` header.
#[endpoint(
    post,
    path = "/authors",
    permission = "content.manage",
    request_body = CreateAuthorRequest,
    responses(
        (status = 201, description = "Created.", body = Data<AuthorResponse>),
        (status = 403, description = "An AI agent sent an `ai_label` below `ai_generated`; code `content.ai_label_locked`.", body = Problem),
        (status = 409, description = "The slug or the user account is already used by another author; code `content.author_conflict`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn create_author(
    State(service): State<Arc<AuthorService>>,
    tenant: TenantContext,
    principal: Principal,
    ValidJson(input): ValidJson<CreateAuthorRequest>,
) -> Result<Created<AuthorResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let input = NewAuthor {
        name: input.name,
        slug: input.slug,
        bio: input.bio,
        photo_file_id: input.photo_file_id,
        user_id: input.user_id,
        org_id: input.org_id,
        ai_label: input.ai_label,
    };
    let author = service.create(&tenant, &principal, input).await?;
    Ok(Created::new(format!("/content/authors/{}", author.id), author.into()))
}

/// Get an author profile.
///
/// Requires `content.read`. The `ETag` header is the version to send back in `If-Match`.
#[endpoint(
    get,
    path = "/authors/{id}",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the author.")),
    responses(
        (status = 200, description = "The author.", body = Data<AuthorResponse>, etag),
        (status = 404, description = "No author with this id; code `content.author_not_found`.", body = Problem),
    )
)]
async fn get_author(
    State(service): State<Arc<AuthorService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Tagged<AuthorResponse>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    Ok(tagged(service.get(&tenant, &principal, id).await?))
}

/// Change an author profile.
///
/// Requires `content.manage` (the name and photo show at once on every published entry of the author) and the
/// `If-Match` header (the `ETag` you read, or `*`). `user_id` is `null` in the answer when you may not read the profile
/// (`content.read`). A photo you replace or remove stops being public, unless another record shows the same file.
#[endpoint(
    patch,
    path = "/authors/{id}",
    permission = "content.manage",
    params(("id" = Uuid, Path, description = "Id of the author."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the author since: `412`.")),
    request_body = UpdateAuthorRequest,
    responses(
        (status = 200, description = "The author after the change.", body = Data<AuthorResponse>, etag),
        (status = 403, description = "Lowering `ai_label` without being a person with `content.publish`; code `content.ai_label_locked`.", body = Problem),
        (status = 404, description = "No author with this id; code `content.author_not_found`.", body = Problem),
        (status = 409, description = "The slug or the user account is already used by another author; code `content.author_conflict`.", body = Problem),
        (status = 412, description = "The author changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn update_author(
    State(service): State<Arc<AuthorService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<UpdateAuthorRequest>,
) -> Result<Tagged<AuthorResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let expected = if_match.required()?;
    let changes = AuthorChanges {
        name: input.name,
        slug: input.slug,
        bio: input.bio,
        photo_file_id: input.photo_file_id,
        clear_photo: input.clear_photo,
        user_id: input.user_id,
        clear_user: input.clear_user,
        ai_label: input.ai_label,
    };
    Ok(tagged(service.update(&tenant, &principal, id, changes, expected).await?))
}

/// Delete an author profile.
///
/// Requires `content.manage` and the `If-Match` header. The profile is removed from every entry, published ones
/// included; the entries stay. Its photo stops being public; when it is still open because something else uses the file, the
/// answer names it (`public_photo`), so that you can make it private.
#[endpoint(
    delete,
    path = "/authors/{id}",
    permission = "content.manage",
    params(("id" = Uuid, Path, description = "Id of the author."), ("If-Match" = String, Header, description = "The `ETag` you read (`*`: whatever the version). Missing: `428`; someone changed the author since: `412`.")),
    responses(
        (status = 200, description = "Deleted; `public_photo` is the photo that is still public, if any.", body = Data<DeletedAuthorResponse>),
        (status = 404, description = "No author with this id; code `content.author_not_found`.", body = Problem),
        (status = 412, description = "The author changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn delete_author(
    State(service): State<Arc<AuthorService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
) -> Result<Data<DeletedAuthorResponse>, Error> {
    principal.may_attempt(&CONTENT_MANAGE)?;
    let expected = if_match.required()?;
    let photo = service.delete(&tenant, &principal, id, expected).await?;
    Ok(Data { data: DeletedAuthorResponse::new(id, photo) })
}

/// The authors of an entry, in display order.
///
/// Requires `content.read`.
#[endpoint(
    get,
    path = "/entries/{id}/authors",
    permission = "content.read",
    params(("id" = Uuid, Path, description = "Id of the entry.")),
    responses(
        (status = 200, description = "The authors in display order.", body = Data<Vec<AuthorResponse>>),
        (status = 404, description = "No entry with this id; code `content.entry_not_found`.", body = Problem),
    )
)]
async fn get_entry_authors(
    State(service): State<Arc<AuthorService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
) -> Result<Data<Vec<AuthorResponse>>, Error> {
    principal.may_attempt(&CONTENT_READ)?;
    let authors = service.entry_authors(&tenant, &principal, id).await?;
    Ok(Data { data: authors.into_iter().map(AuthorResponse::from).collect() })
}

/// Set the authors of an entry.
///
/// Requires `content.write`, plus `content.publish` when the entry is published (the authors show at once on the
/// published version), and the `If-Match` header with the entry's `ETag`. The list replaces the current authors; its
/// order is the display order. The entry gets a new version: the `ETag` of this response.
#[endpoint(
    put,
    path = "/entries/{id}/authors",
    permission = "content.write",
    params(("id" = Uuid, Path, description = "Id of the entry."), ("If-Match" = String, Header, description = "The `ETag` of the entry you read (`*`: whatever the version). Missing: `428`; someone changed the entry since: `412`.")),
    request_body = SetEntryAuthorsRequest,
    responses(
        (status = 200, description = "The authors in display order; `ETag` is the new version of the entry.", body = Data<Vec<AuthorResponse>>, etag),
        (status = 403, description = "The entry is published and you lack `content.publish`; code `permission_denied`, or `org_out_of_scope` when you hold it in other units only.", body = Problem),
        (status = 404, description = "No entry or author with an id of the list; code `content.entry_not_found` or `content.author_not_found`.", body = Problem),
        (status = 412, description = "The entry changed since you read it; code `precondition_failed`.", body = Problem),
        (status = 422, description = "More than 20 authors, or an author repeated; see `errors`.", body = Problem),
        (status = 428, description = "`If-Match` is missing; code `precondition_required`.", body = Problem),
    )
)]
async fn set_entry_authors(
    State(service): State<Arc<AuthorService>>,
    tenant: TenantContext,
    principal: Principal,
    Path(id): Path<Uuid>,
    if_match: IfMatch,
    ValidJson(input): ValidJson<SetEntryAuthorsRequest>,
) -> Result<Tagged<Vec<AuthorResponse>>, Error> {
    principal.may_attempt(&CONTENT_WRITE)?;
    let expected = if_match.required()?;
    let (authors, version) =
        service.set_entry_authors(&tenant, &principal, id, input.author_ids, expected).await?;
    Ok(Tagged { version, data: authors.into_iter().map(AuthorResponse::from).collect() })
}
