//! Tool MCP cho hồ sơ tác giả: `list_authors`, `get_author` (`content.read`), `create_author`, `update_author`,
//! `delete_author` (`content.manage`: tên, ảnh hiện ngay trên mọi bài đã đăng của tác giả). Cùng service, phạm vi nút tổ
//! chức và mã lỗi với REST (`authors_http.rs`); `version` của tool sửa / xoá là `If-Match` của REST. Hồ sơ tạo / sửa qua
//! MCP mang nhãn `ai_generated` (`via_tool`, `ai_label.rs`).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::{PageInput, Tool};
use autoxide_kernel::pagination::Page;
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;
use uuid::Uuid;

use crate::ai_label::via_tool;
use crate::authors::{AuthorChanges, AuthorService, NewAuthor};
use crate::authors_http::{AuthorResponse, DeletedAuthorResponse};
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ};
use crate::tools::expected_version;

/// An author to read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuthorId {
    /// Id of the author.
    id: Uuid,
}

/// An author to act on, at the version you read.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuthorVersion {
    /// Id of the author.
    id: Uuid,
    /// The `version` of the author you read (`get_author`), or `*` to act whatever its version. If someone changed
    /// the author since, the error is `precondition_failed`.
    version: String,
}

/// A new author profile.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAuthorInput {
    /// Display name, 1 to 200 characters.
    name: String,
    /// Lower-case letters a-z and digits joined by `-`. Omitted: made from the name without accents.
    slug: Option<String>,
    /// Short biography, at most 2000 characters.
    bio: Option<String>,
    /// Id of the photo in the `files` module.
    photo_file_id: Option<Uuid>,
    /// The user account this profile belongs to (one profile per account).
    user_id: Option<Uuid>,
    /// Unit of the organization tree (website). Omitted: the only unit where you may manage authors; `org_required`
    /// when you work in several.
    org_id: Option<Uuid>,
}

/// Changes to an author profile; omitted fields stay as they are.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateAuthorInput {
    /// Id of the author.
    id: Uuid,
    /// The `version` of the author you read (`get_author`), or `*`. If someone changed the author since, the error is
    /// `precondition_failed`: read it again and reapply.
    version: String,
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
}

pub(crate) fn all(authors: &Arc<AuthorService>) -> Vec<Tool> {
    // Mỗi tool giữ một `Arc` riêng tới service (sao `Arc` chỉ tăng bộ đếm).
    let (list, get, create, update, delete) =
        (authors.clone(), authors.clone(), authors.clone(), authors.clone(), authors.clone());
    vec![
        Tool::new(
            "list_authors",
            "List author profiles, newest first; follow `pagination.next_cursor` for more.",
            move |tenant: TenantContext, principal: Principal, input: PageInput| {
                let service = list.clone();
                async move {
                    let page = service.list(&tenant, &principal, &input.page()?).await?;
                    Ok::<Page<AuthorResponse>, Error>(page.map(AuthorResponse::from))
                }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "get_author",
            "Get one author profile by id, with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: AuthorId| {
                let service = get.clone();
                async move { Ok::<_, Error>(AuthorResponse::from(service.get(&tenant, &principal, input.id).await?)) }
            },
        )
        .requires(CONTENT_READ)
        .read_only(),
        Tool::new(
            "create_author",
            "Create an author profile, to put on posts and pages with `set_entry_authors`. A slug or user account \
             another author already uses: `content.author_conflict`. The profile is labelled `ai_generated` \
             (`ai_label`), and the website shows the AI notice with it. Returns the author with its `version`.",
            move |tenant: TenantContext, principal: Principal, input: CreateAuthorInput| {
                let service = create.clone();
                let principal = via_tool(principal);
                async move {
                    let new = NewAuthor {
                        name: input.name,
                        slug: input.slug,
                        bio: input.bio,
                        photo_file_id: input.photo_file_id,
                        user_id: input.user_id,
                        org_id: input.org_id,
                        ai_label: None,
                    };
                    Ok::<_, Error>(AuthorResponse::from(service.create(&tenant, &principal, new).await?))
                }
            },
        )
        .requires(CONTENT_MANAGE),
        Tool::new(
            "update_author",
            "Change an author profile (name, slug, biography, photo, linked account). It shows at once on every \
             published entry of the author. Changing the name, slug, biography or photo here labels the profile \
             `ai_generated`; only a person can lower the label. Send the `version` you read so that you do not overwrite a change \
             someone else made (`precondition_failed`). Returns the author with its new `version`.",
            move |tenant: TenantContext, principal: Principal, input: UpdateAuthorInput| {
                let service = update.clone();
                let principal = via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let changes = AuthorChanges {
                        name: input.name,
                        slug: input.slug,
                        bio: input.bio,
                        photo_file_id: input.photo_file_id,
                        clear_photo: input.clear_photo,
                        user_id: input.user_id,
                        clear_user: input.clear_user,
                        ai_label: None,
                    };
                    let author =
                        service.update(&tenant, &principal, input.id, changes, expected).await?;
                    Ok::<_, Error>(AuthorResponse::from(author))
                }
            },
        )
        .requires(CONTENT_MANAGE),
        Tool::new(
            "delete_author",
            "Delete an author profile for good and remove it from every post and page, published ones included (the \
             entries stay); it cannot be restored. Its photo stops being public; `public_photo` in the answer is a photo that is still \
             open because something else uses the file, for someone who manages files to make private. Send the `version` you read, or `*`.",
            move |tenant: TenantContext, principal: Principal, input: AuthorVersion| {
                let service = delete.clone();
                let principal = via_tool(principal);
                async move {
                    let expected = expected_version(&input.version)?;
                    let photo = service.delete(&tenant, &principal, input.id, expected).await?;
                    Ok::<_, Error>(DeletedAuthorResponse::new(input.id, photo))
                }
            },
        )
        .idempotent()
        .destructive()
        .requires(CONTENT_MANAGE),
    ]
}
