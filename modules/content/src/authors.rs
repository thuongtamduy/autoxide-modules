//! Tác giả: hồ sơ (`content_author`) và việc gắn tác giả vào mục theo thứ tự (`content_entry_author`).
//!
//! Hồ sơ tác giả là dữ liệu cá nhân (tên, giới thiệu, ảnh, tài khoản liên kết): khai `retention` ở `lib.rs`, có bản
//! xuất theo người dùng (`PersonalData`), và xoá khi tài khoản liên kết bị xoá. Hồ sơ KHÔNG che theo quyền: giới thiệu
//! tác giả vốn để hiển thị công khai trên website; người đọc hồ sơ là người đọc nội dung, không phải người dùng khác.
//! Hồ sơ mang nhãn AI (`ai_label.rs`, hiện ngay trên website như phần còn lại của hồ sơ).
//! Event không mang tên / slug (làm từ tên) / giới thiệu (chỉ ID) để nhật ký audit không giữ thêm một bản dữ liệu cá nhân.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    Executor, Queries as _, Record, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Delivered, Event, EventHandler, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use serde::Serialize;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel, LiveEdit};
use crate::entity::EntryListing;
use crate::held_files::{HeldFiles, PublicPhoto};
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ};
use crate::scope;
use crate::slug;

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<autoxide_kernel::db::Col<Author, Uuid>> = None;

pub(crate) const NAME_MAX_LENGTH: usize = 200;
pub(crate) const BIO_MAX_LENGTH: usize = 2000;
/// Số tác giả tối đa của một mục (giới hạn để một request không ghi vô hạn dòng).
pub(crate) const AUTHORS_PER_ENTRY_MAX: usize = 20;

/// Hồ sơ tác giả. Riêng của module.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_author", scope = tenant)]
pub(crate) struct Author {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    pub name: String,
    /// Duy nhất theo khách.
    pub slug: String,
    pub bio: String,
    /// Ảnh: ID file của module `files`. Chỉ giữ ID, không foreign key.
    pub photo_file_id: Option<Uuid>,
    /// Tài khoản liên kết (tuỳ chọn, chỉ giữ ID); hồ sơ bị xoá khi tài khoản đó bị xoá.
    pub user_id: Option<Uuid>,
    pub created_at: Timestamp,
    /// Đổi mỗi lần sửa; cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
    /// Nhãn AI của hồ sơ (`none`, `ai_assisted`, `ai_generated`; `ai_label.rs`).
    pub ai_label: String,
}

/// Một tác giả của một mục, ở một vị trí (từ 0).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry_author", scope = tenant)]
pub(crate) struct EntryAuthor {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub entry_id: Uuid,
    pub author_id: Uuid,
    pub position: i32,
}

// ---- event ----------------------------------------------------------------------------------------------------

pub(crate) const AUTHOR_CREATED: EventInfo =
    EventInfo::of::<AuthorCreated>("An author profile was created.").about_unit();
pub(crate) const AUTHOR_UPDATED: EventInfo =
    EventInfo::of::<AuthorUpdated>("An author profile was changed.").about_unit();
pub(crate) const AUTHOR_DELETED: EventInfo =
    EventInfo::of::<AuthorDeleted>("An author profile was deleted.").about_unit();
pub(crate) const ENTRY_AUTHORS_SET: EventInfo =
    EventInfo::of::<EntryAuthorsSet>("The authors of a post or page were set.").about_unit();

pub(crate) fn events() -> Vec<EventInfo> {
    vec![AUTHOR_CREATED, AUTHOR_UPDATED, AUTHOR_DELETED, ENTRY_AUTHORS_SET]
}

/// An author profile, as events tell it: no name, slug (made from the name) or biography.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AuthorSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    /// Whether the profile is linked to a user account.
    pub linked_to_user: bool,
    /// AI label of the profile: `none`, `ai_assisted` or `ai_generated`.
    pub ai_label: String,
}

/// Payload of `content.author_created`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AuthorCreated(pub Change<AuthorSnapshot>);
impl Event for AuthorCreated {
    const NAME: &'static str = "content.author_created";
}

/// Payload of `content.author_updated`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AuthorUpdated(pub Change<AuthorSnapshot>);
impl Event for AuthorUpdated {
    const NAME: &'static str = "content.author_updated";
}

/// Payload of `content.author_deleted`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct AuthorDeleted(pub Change<AuthorSnapshot>);
impl Event for AuthorDeleted {
    const NAME: &'static str = "content.author_deleted";
}

/// Payload of `content.entry_authors_set`: the author ids of an entry, in order, before and after.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryAuthorsSet {
    /// Unit of the organization tree (website) of the entry; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub before: Vec<Uuid>,
    pub after: Vec<Uuid>,
}
impl Event for EntryAuthorsSet {
    const NAME: &'static str = "content.entry_authors_set";
}

fn author_subject(id: Uuid) -> Option<String> {
    Some(format!("content.author:{id}"))
}

fn snapshot(author: &Author) -> AuthorSnapshot {
    AuthorSnapshot {
        org_id: author.org_id,
        linked_to_user: author.user_id.is_some(),
        ai_label: author.ai_label.clone(),
    }
}

// ---- service --------------------------------------------------------------------------------------------------

/// Dữ liệu tác giả mới, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct NewAuthor {
    pub name: String,
    pub slug: Option<String>,
    pub bio: Option<String>,
    pub photo_file_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    /// Nút tổ chức (website) của hồ sơ; `None`: nút duy nhất người tạo được quản lý (gốc khi toàn khách). C16.
    pub org_id: Option<Uuid>,
    /// Nhãn AI người tạo khai (chưa kiểm); `None`: `none`, hay `ai_generated` khi bên tạo không phải người.
    pub ai_label: Option<String>,
}

/// Thay đổi hồ sơ: trường `None` giữ nguyên; `clear_*` bỏ liên kết (tách riêng vì JSON không phân biệt "không gửi"
/// với "gửi null" khi dùng `Option<Uuid>`).
#[derive(Debug, Clone, Default)]
pub(crate) struct AuthorChanges {
    pub name: Option<String>,
    pub slug: Option<String>,
    pub bio: Option<String>,
    pub photo_file_id: Option<Uuid>,
    pub clear_photo: bool,
    pub user_id: Option<Uuid>,
    pub clear_user: bool,
    /// Nhãn AI mới (chưa kiểm); hạ nhãn theo luật của `ai_label.rs`.
    pub ai_label: Option<String>,
}

impl AuthorChanges {
    /// Lệnh có đổi phần người đọc thấy (mọi trường trừ tài khoản liên kết và nhãn).
    fn writes_content(&self) -> bool {
        self.name.is_some()
            || self.slug.is_some()
            || self.bio.is_some()
            || self.photo_file_id.is_some()
            || self.clear_photo
    }
}

pub(crate) struct AuthorService {
    outbox: Outbox,
    /// Giữ ảnh chân dung khi tài khoản người tải lên bị xoá (`held_files.rs`).
    held: HeldFiles,
}

impl AuthorService {
    pub(crate) fn new(outbox: Outbox, held: HeldFiles) -> Self {
        AuthorService { outbox, held }
    }

    /// Tạo hồ sơ. Slug trùng hay tài khoản đã có hồ sơ: `content.author_conflict`.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewAuthor,
    ) -> Result<Author, Error> {
        let mut problems = Vec::new();
        let name = check_name(&input.name, &mut problems);
        let slug = match &input.slug {
            Some(given) => check_slug(given, &mut problems),
            None => match slug::from_title(&name) {
                Some(made) => made,
                None => {
                    if !name.is_empty() {
                        problems.push(FieldError::new(
                            "slug",
                            "required",
                            "is required when the name has no letter or digit",
                        ));
                    }
                    String::new()
                }
            },
        };
        let bio = input.bio.as_deref().map(|bio| check_bio(bio, &mut problems));
        let asked = AiLabel::check(input.ai_label.as_deref(), "ai_label", &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let org = scope::unit_for_new(tenant, principal, &CONTENT_MANAGE, input.org_id).await?;
        let now = Timestamp::now();
        let mut author = Author {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            name,
            slug,
            bio: bio.unwrap_or_default(),
            photo_file_id: input.photo_file_id,
            user_id: input.user_id,
            created_at: now,
            updated_at: now,
            ai_label: AiLabel::None.as_str().to_owned(),
        };
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &CONTENT_MANAGE, scope::target(org)).await?;
        let edit =
            LiveEdit { id: author.id, org, before: AiLabel::None, asked, writes_content: true };
        let label = ai_label::live_label(&transaction, principal, edit).await?;
        author.ai_label = label.as_str().to_owned();
        // Unique index quyết (slug, tài khoản), không phải một câu đọc trước.
        transaction.insert(author.clone()).exec().await.map_err(conflict)?;
        let event = AuthorCreated(Change::created(snapshot(&author)));
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                author_subject(author.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(author_id = %author.id, "content author created");
        self.held.hold_photo(tenant, principal, author.id, author.photo_file_id).await;
        Ok(author)
    }

    /// Một trang danh sách, mới nhất trước trừ khi request nói khác.
    /// Chỉ hồ sơ trong phạm vi `content.read` của người gọi (index `(tenant_id, org_id, id)`).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<Author>, Error> {
        let scope = principal.scope(&CONTENT_READ, Author::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        read.find::<Author>().filter(scope).page(Author::ID, page).await
    }

    /// Ngoài phạm vi `content.read`: như không có (`content.author_not_found`).
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Author, Error> {
        let read = tenant.db().read();
        let author = read
            .find::<Author>()
            .filter(Author::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, &CONTENT_READ, author.org_id, || not_found(id)).await?;
        Ok(author)
    }

    /// Sửa hồ sơ. `expected`: phiên bản đã đọc (`If-Match`); người khác sửa trước thì 412. Bên gọi không phải người đổi
    /// phần người đọc thấy thì hồ sơ mang `ai_generated`; hạ nhãn cần một người có `content.publish`.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: AuthorChanges,
        expected: Option<Timestamp>,
    ) -> Result<Author, Error> {
        let mut problems = Vec::new();
        let name = changes.name.as_deref().map(|name| check_name(name, &mut problems));
        let slug = changes.slug.as_deref().map(|slug| check_slug(slug, &mut problems));
        let bio = changes.bio.as_deref().map(|bio| check_bio(bio, &mut problems));
        let asked = AiLabel::check(changes.ai_label.as_deref(), "ai_label", &mut problems);
        if changes.clear_photo && changes.photo_file_id.is_some() {
            problems.push(FieldError::new(
                "clear_photo",
                "conflict",
                "cannot be combined with `photo_file_id`",
            ));
        }
        if changes.clear_user && changes.user_id.is_some() {
            problems.push(FieldError::new(
                "clear_user",
                "conflict",
                "cannot be combined with `user_id`",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Hai hồ sơ trao slug hay tài khoản cho nhau chờ nhau ở index duy nhất: database huỷ một bên, bên đó chạy lại (như
        // `terms.rs`).
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            // Khoá dòng: nhãn AI tính từ nhãn đang lưu, nên hai lần sửa đồng thời phải đi lần lượt (một lần hạ nhãn không
            // được xoá mất nhãn agent vừa ghi).
            let before = transaction
                .find::<Author>()
                .filter(Author::ID.eq(id))
                .for_update()
                .one()
                .await?
                .ok_or_else(|| not_found(id))?;
            scope::write(principal, &transaction, &CONTENT_MANAGE, before.org_id, || not_found(id))
                .await?;
            // Phiên bản trước nhãn: người cầm bản cũ nhận 412, không phải lỗi nhãn tính từ bản mới.
            if expected.is_some_and(|expected| expected != before.updated_at) {
                return Err(version::changed());
            }
            let edit = LiveEdit {
                id,
                org: before.org_id,
                before: AiLabel::stored(&before.ai_label),
                asked,
                writes_content: changes.writes_content(),
            };
            let label = ai_label::live_label(&transaction, principal, edit).await?;
            let mut update = transaction
                .update::<Author>()
                .set(Author::AI_LABEL, label.as_str().to_owned())
                .set(Author::UPDATED_AT, Timestamp::now())
                .filter(Author::ID.eq(id));
            if let Some(name) = &name {
                update = update.set(Author::NAME, name.clone());
            }
            if let Some(slug) = &slug {
                update = update.set(Author::SLUG, slug.clone());
            }
            if let Some(bio) = &bio {
                update = update.set(Author::BIO, bio.clone());
            }
            if let Some(photo) = changes.photo_file_id {
                update = update.set(Author::PHOTO_FILE_ID, Some(photo));
            } else if changes.clear_photo {
                update = update.set(Author::PHOTO_FILE_ID, None);
            }
            if let Some(user) = changes.user_id {
                update = update.set(Author::USER_ID, Some(user));
            } else if changes.clear_user {
                update = update.set(Author::USER_ID, None);
            }
            if let Some(expected) = expected {
                update = update.filter(Author::UPDATED_AT.eq(expected));
            }
            let changed = update.returning().await.map_err(conflict)?;
            let Some(after) = changed.into_iter().next() else {
                return Err(version::changed());
            };
            let event = AuthorUpdated(Change::updated(snapshot(&before), snapshot(&after)));
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    modules_common::caller::actor(principal),
                    author_subject(id),
                    &event,
                )
                .await?;
            // Sửa được mà không đọc được hồ sơ (hai quyền ở hai nhánh): câu trả lời không nói tài khoản liên kết.
            let shown = shown_to(&transaction, principal, vec![after]).await?;
            let after = shown.into_iter().next().ok_or_else(|| not_found(id))?;
            transaction.commit().await?;
            Ok(after)
        };
        let after = tenant.db().write_with_retry(attempt).await?;
        if changes.photo_file_id.is_some() {
            self.held.hold_photo(tenant, principal, id, after.photo_file_id).await;
        }
        Ok(after)
    }

    /// Xoá hồ sơ và gỡ khỏi mọi mục, cùng một transaction, rồi đóng ảnh gắn vào nó. Bài viết ở lại (chỉ mất dòng tác giả). Trả ảnh
    /// của hồ sơ nếu file vẫn mở được công khai (`HeldFiles::still_public`): người xoá phải tự gỡ nó ở `files`.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Option<PublicPhoto>, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Author>()
            .filter(Author::ID.eq(id))
            // Khoá: ảnh báo còn công khai phải là ảnh lúc xoá, không phải ảnh trước một lần sửa đang chạy.
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        scope::write(principal, &transaction, &CONTENT_MANAGE, before.org_id, || not_found(id))
            .await?;
        // Xoá hồ sơ TRƯỚC, bảng nối sau: câu xoá hồ sơ chờ khoá dòng của `set_entry_authors` đang chạy (PostgreSQL),
        // nên không thể còn dòng nối mồ côi sau khi cả hai xong.
        let mut delete = transaction.delete::<Author>().filter(Author::ID.eq(id));
        if let Some(expected) = expected {
            delete = delete.filter(Author::UPDATED_AT.eq(expected));
        }
        if delete.exec().await? == 0 {
            return Err(version::changed());
        }
        transaction.delete::<EntryAuthor>().filter(EntryAuthor::AUTHOR_ID.eq(id)).exec().await?;
        let event = AuthorDeleted(Change::deleted(snapshot(&before)));
        self.outbox
            .record(
                &transaction,
                tenant,
                modules_common::caller::actor(principal),
                author_subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        // Hồ sơ đã xoá xong: ảnh gắn vào nó thôi công khai. Hỏng thì event của lệnh này làm lại; không hỏi được `files` thì chỉ ghi
        // log, không báo lỗi cho lệnh đã thành công.
        if let Err(error) = self.held.drop_photo(tenant, principal, id).await {
            tracing::warn!(author_id = %id, %error, "photo of a deleted content author not closed; its event tries again");
        }
        let photo = self.held.still_public(tenant, before.photo_file_id).await;
        Ok(photo.unwrap_or_else(|error| {
            tracing::warn!(author_id = %id, file_id = ?before.photo_file_id, %error, "content author deleted; whether its photo is still public is unknown");
            None
        }))
    }

    /// Tác giả của mục `entry_id`, đúng thứ tự đã đặt. Không có mục: `content.entry_not_found`.
    pub(crate) async fn entry_authors(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
    ) -> Result<Vec<Author>, Error> {
        let read = tenant.db().read();
        let entry = read
            .find::<EntryListing>()
            .filter(EntryListing::ID.eq(entry_id))
            .one()
            .await?
            .ok_or_else(|| entry_not_found(entry_id))?;
        scope::read(principal, &read, &CONTENT_READ, entry.org_id, || entry_not_found(entry_id))
            .await?;
        let links = read
            .find::<EntryAuthor>()
            .filter(EntryAuthor::ENTRY_ID.eq(entry_id))
            .order_asc(EntryAuthor::POSITION)
            .all()
            .await?;
        if links.is_empty() {
            return Ok(Vec::new());
        }
        let found = read
            .find::<Author>()
            .filter(Author::ID.is_in(links.iter().map(|link| link.author_id)))
            .all()
            .await?;
        // Theo thứ tự của bảng nối; dòng nối thiếu hồ sơ (không xảy ra: xoá hồ sơ gỡ cả dòng nối) thì bỏ qua.
        let ordered = links
            .iter()
            .filter_map(|link| found.iter().find(|author| author.id == link.author_id).cloned())
            .collect();
        shown_to(&read, principal, ordered).await
    }

    /// Đặt tác giả của mục `entry_id` đúng như danh sách (thứ tự là thứ tự hiển thị); danh sách rỗng gỡ hết.
    /// Hiện ngay trên bản đã đăng, nên mục đang đăng cần thêm `content.publish`. `expected` (`If-Match`): phiên bản
    /// của mục; trả kèm phiên bản mới của mục.
    pub(crate) async fn set_entry_authors(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        author_ids: Vec<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<(Vec<Author>, Timestamp), Error> {
        let mut problems = Vec::new();
        if author_ids.len() > AUTHORS_PER_ENTRY_MAX {
            problems.push(
                FieldError::new("author_ids", "length", "must have at most {authors_max} authors")
                    .with_param("authors_max", AUTHORS_PER_ENTRY_MAX),
            );
        }
        let mut seen = std::collections::HashSet::new();
        if !author_ids.iter().all(|id| seen.insert(*id)) {
            problems.push(FieldError::new("author_ids", "unique", "must not repeat an author"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng mục và các hồ sơ (PostgreSQL; SQLite đã tuần tự nhờ `BEGIN IMMEDIATE`): xoá mục / hồ sơ đồng thời
        // phải chờ, nên không ghi được dòng nối trỏ vào thứ vừa bị xoá. Khoá mục cũng kiểm quyền đăng và phiên bản.
        let (mut version, entry_org) =
            crate::publish::lock_for_live_change(&transaction, principal, entry_id, expected)
                .await?;
        let authors = if author_ids.is_empty() {
            Vec::new()
        } else {
            transaction
                .find::<Author>()
                .filter(Author::ID.is_in(author_ids.iter().copied()))
                .order_asc(Author::ID)
                .for_update()
                .all()
                .await?
        };
        // Chỉ hồ sơ của nút mục hay nút trên nó (website của mục thấy được); hồ sơ của nhánh khác báo như không có.
        let chain = if authors.iter().all(|author| author.org_id == entry_org) {
            vec![entry_org]
        } else {
            crate::scope::chain(&transaction, tenant, entry_org).await?
        };
        if let Some(missing) = author_ids.iter().find(|id| {
            !authors.iter().any(|author| author.id == **id && chain.contains(&author.org_id))
        }) {
            return Err(not_found(*missing));
        }
        let before: Vec<Uuid> = transaction
            .find::<EntryAuthor>()
            .filter(EntryAuthor::ENTRY_ID.eq(entry_id))
            .order_asc(EntryAuthor::POSITION)
            .all()
            .await?
            .into_iter()
            .map(|link| link.author_id)
            .collect();
        transaction
            .delete::<EntryAuthor>()
            .filter(EntryAuthor::ENTRY_ID.eq(entry_id))
            .exec()
            .await?;
        let tenant_key = TenantKey::new(tenant.id());
        let rows: Vec<EntryAuthor> = author_ids
            .iter()
            .zip(0i32..)
            .map(|(author_id, position)| EntryAuthor {
                id: Uuid::now_v7(),
                tenant_id: tenant_key,
                entry_id,
                author_id: *author_id,
                position,
            })
            .collect();
        transaction.insert_many(rows).exec().await?;
        // Danh sách như cũ: không đổi phiên bản của mục, không event (người khác đang sửa mục không bị 412 vô cớ).
        if before != author_ids {
            version = crate::publish::touch(&transaction, entry_id).await?;
            let event = EntryAuthorsSet { org_id: entry_org, before, after: author_ids.clone() };
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    modules_common::caller::actor(principal),
                    crate::events::subject(entry_id),
                    &event,
                )
                .await?;
        }
        // Trả theo đúng thứ tự đã đặt. Kiểm phạm vi đọc TRƯỚC khi commit: hỏng thì cả lệnh hỏng, không báo lỗi cho một lệnh
        // đã xong.
        let ordered = author_ids
            .iter()
            .filter_map(|id| authors.iter().find(|author| author.id == *id).cloned())
            .collect();
        let ordered = shown_to(&transaction, principal, ordered).await?;
        transaction.commit().await?;
        Ok((ordered, version))
    }
}

/// Hồ sơ `authors` (của một mục) như `principal` được thấy: hồ sơ ở nút họ không đọc được thì bỏ tài khoản liên kết.
/// Tác giả của nút trên gắn được vào bài và hiện trên website (tên, giới thiệu, ảnh), nhưng "tài khoản nào đứng sau hồ sơ"
/// thì website không nói — chỉ người đọc được hồ sơ (`GET /authors/{id}`) mới biết.
async fn shown_to<D: Executor>(
    db: &D,
    principal: &Principal,
    mut authors: Vec<Author>,
) -> Result<Vec<Author>, Error> {
    // Mỗi nút hỏi một lần: tác giả của một bài thường chung một, hai nút.
    let mut readable: HashMap<Uuid, bool> = HashMap::new();
    for author in authors.iter_mut().filter(|author| author.user_id.is_some()) {
        let allowed = match readable.get(&author.org_id) {
            Some(known) => *known,
            None => {
                let known = scope::allows(principal, db, &CONTENT_READ, author.org_id).await?;
                readable.insert(author.org_id, known);
                known
            }
        };
        if !allowed {
            author.user_id = None;
        }
    }
    Ok(authors)
}

// ---- dùng chung với EntryService (cùng transaction) ----------------------------------------------------------

/// Gỡ mọi dòng tác giả của mục `entry_id` (gọi khi xoá mục, cùng transaction).
pub(crate) async fn detach_entry(transaction: &TenantTx, entry_id: Uuid) -> Result<(), Error> {
    transaction.delete::<EntryAuthor>().filter(EntryAuthor::ENTRY_ID.eq(entry_id)).exec().await?;
    Ok(())
}

/// Xoá các hồ sơ `authors` (đọc trong `transaction`) và gỡ khỏi mọi mục, kèm event khi có `outbox` (module đang bật): người
/// đó bị xoá tài khoản hay đòi xoá dữ liệu.
pub(crate) async fn erase(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    authors: &[Author],
) -> Result<(), Error> {
    if authors.is_empty() {
        return Ok(());
    }
    // Xoá theo đúng danh sách id đã đọc (không theo tài khoản lần nữa): hồ sơ nào bị xoá thì dòng nối của nó cũng bị xoá.
    // Hồ sơ TRƯỚC, bảng nối sau, như `AuthorService::delete`: chờ khoá của `set_entry_authors` đang chạy rồi mới dọn
    // bảng nối, nên không còn dòng nối mồ côi.
    let ids: Vec<Uuid> = authors.iter().map(|author| author.id).collect();
    transaction.delete::<Author>().filter(Author::ID.is_in(ids.iter().copied())).exec().await?;
    transaction.delete::<EntryAuthor>().filter(EntryAuthor::AUTHOR_ID.is_in(ids)).exec().await?;
    let Some(outbox) = outbox else { return Ok(()) };
    for author in authors {
        // Như xoá tay: nơi giữ bản sao (bộ nhớ đệm của website) biết để bỏ hồ sơ. Không mang tên hay id tài khoản.
        let event = AuthorDeleted(Change::deleted(snapshot(author)));
        outbox
            .record(transaction, tenant, Actor::system(), author_subject(author.id), &event)
            .await?;
    }
    Ok(())
}

/// Event của hồ sơ tác giả làm đổi ảnh: gỡ ảnh không còn dùng (`held_files.rs`).
#[autoxide_kernel::async_trait]
impl EventHandler for AuthorService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(id) = crate::events::subject_id(event, "content.author:") else { return Ok(()) };
        let principal = crate::seo::event_principal(&event.actor);
        self.held.settle_photo(&event.tenant, &principal, id, &[]).await
    }
}

/// Event mà [`AuthorService`] nghe để đối chiếu ảnh.
pub(crate) fn watched_events() -> [&'static str; 2] {
    [AuthorUpdated::NAME, AuthorDeleted::NAME]
}

// ---- kiểm dữ liệu vào -----------------------------------------------------------------------------------------

fn check_name(name: &str, problems: &mut Vec<FieldError>) -> String {
    let name = name.trim();
    // PostgreSQL không lưu được ký tự NUL (SQLite thì được): từ chối ở cả hai để hai database cùng hành vi.
    if !(1..=NAME_MAX_LENGTH).contains(&name.chars().count()) || name.contains('\0') {
        problems.push(
            FieldError::new(
                "name",
                "length",
                "must be 1 to {name_max_length} characters, not only spaces",
            )
            .with_param("name_max_length", NAME_MAX_LENGTH),
        );
    }
    name.to_owned()
}

fn check_slug(slug: &str, problems: &mut Vec<FieldError>) -> String {
    if !slug::is_valid(slug) {
        problems.push(
            FieldError::new(
                "slug",
                "format",
                "must be lower-case letters a-z and digits joined by single `-`, at most {slug_max_length} characters",
            )
            .with_param("slug_max_length", slug::MAX_LENGTH),
        );
    }
    slug.to_owned()
}

fn check_bio(bio: &str, problems: &mut Vec<FieldError>) -> String {
    let bio = bio.trim();
    if bio.chars().count() > BIO_MAX_LENGTH || bio.contains('\0') {
        problems.push(
            FieldError::new("bio", "length", "must be at most {bio_max_length} characters")
                .with_param("bio_max_length", BIO_MAX_LENGTH),
        );
    }
    bio.to_owned()
}

/// Lỗi trùng của `content_author`: slug hay tài khoản. Hai unique index cùng cho một mã lỗi: database không nói index
/// nào vi phạm theo cách chung cho cả SQLite và PostgreSQL, nên không đoán.
fn conflict(error: Error) -> Error {
    if is_unique_violation(&error) {
        Error::conflict(
            "content.author_conflict",
            "Another author profile already uses this slug or is linked to the same user account.",
        )
    } else {
        error
    }
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("content.author_not_found", "There is no author `{id}`.").with_param("id", id)
}

fn entry_not_found(id: Uuid) -> Error {
    Error::not_found("content.entry_not_found", "There is no entry `{id}`.").with_param("id", id)
}
