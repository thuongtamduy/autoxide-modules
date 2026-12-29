//! Dữ liệu về người mà module giữ: xuất, và xoá khi tài khoản bị xoá hay người đó yêu cầu. Kernel cho mỗi module MỘT
//! `PersonalData`, MỘT `SubjectData` và (khi module tắt) MỘT bên nhận `USER_DELETED`, nên gom ở một kiểu [`People`]: cùng
//! code khi module bật (`Module::start`) và khi bị tắt (`Module::dormant`; không có outbox nên không có event).
//!
//! - Người có tài khoản: hồ sơ tác giả liên kết bị xoá; mục, phiên bản, lịch, yêu cầu duyệt họ làm ở lại (thuộc website),
//!   chỉ bỏ dấu người làm. Riêng sổ ẩn vì lý do pháp lý giữ ID người xử lý tới hết hạn luật đặt (`restrictions.rs`).
//! - Người không có tài khoản: hồ sơ tác giả (khách mời viết bài) là "person record" của kernel, tra theo id hồ sơ
//!   (`Subject::Contact`). Module không có cột email hay số điện thoại nào.
//! - Người khiếu nại có thể được nêu tên trong chữ tự do của sổ ẩn: phần đó là hồ sơ pháp lý, không xoá theo yêu cầu mà tự xoá khi hết hạn
//!   (`restrictions_clean.rs`); bản xuất nói rõ ([`kept_text`]).

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, Subject, SubjectData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::ai_label::EntryAi;
use crate::api::RESTRICTION_MONTHS;
use crate::authors::{self, Author};
use crate::authors_erased;
use crate::entity::{Entry, EntryListing};
use crate::held_files::HeldFiles;
use crate::restrictions::Restriction;
use crate::restrictions_clean;
use crate::revisions::{Revision, RevisionListing};
use crate::schedules::Schedule;
use crate::{ai_label, revisions, schedules, tree};

/// Nói trước phần sẽ còn lại sau khi xoá, và vì sao (Luật 91/2025/QH15 Điều 14 khoản 2, 5).
/// `text_months`: hạn chữ tự do đang đặt trên máy chủ. Mức của luật và mức của chương trình để riêng: đừng nói cả 24 tháng là luật đòi.
fn kept_text(text_months: u32) -> String {
    format!(
        "The record of content hidden for a legal reason is not erased on request: the law wants it kept for at least 12 \
         months, and it is a legal record. Its basis, reference, note and reasons may name the person who complained; this \
         server erases them {text_months} months after the restriction is lifted, and the rest of the record after \
         {RESTRICTION_MONTHS} months."
    )
}

pub(crate) struct People {
    /// `None`: module đang tắt.
    outbox: Option<Outbox>,
    held: HeldFiles,
    /// Số tháng giữ chữ tự do của sổ ẩn (`restrictions_clean.rs`).
    text_months: u32,
}

impl People {
    pub(crate) fn new(outbox: Option<Outbox>, held: HeldFiles, text_months: u32) -> Self {
        People { outbox, held, text_months }
    }

    /// Như khi module tắt và không có `files`.
    #[cfg(test)]
    pub(crate) fn offline() -> Self {
        People::new(None, HeldFiles::default(), crate::api::RESTRICTION_TEXT_MONTHS)
    }

    /// Đóng ảnh của các hồ sơ `authors` (đọc bản mới nhất), trước transaction xoá chúng. Đóng đích danh: người trong ảnh đòi xoá dữ liệu của họ,
    /// nên ảnh phải thôi mở được dù ai tải nó lên hay bài nào còn dùng nó (Luật 91/2025/QH15).
    async fn drop_photos(&self, tenant: &TenantContext, authors: &[Author]) -> Result<(), Error> {
        // Không có người gọi: ghi là hệ thống (id rỗng), không quyền nào — gỡ liên kết không đòi quyền.
        let nobody = Principal::new(Uuid::nil(), Vec::<String>::new());
        for author in authors {
            self.held.erase_photo(tenant, &nobody, author.id, author.photo_file_id).await?;
        }
        Ok(())
    }

    /// Các hồ sơ `authors` vừa bị xoá: ảnh nào vẫn mở được công khai (hồ sơ vừa đổi ảnh đúng lúc xoá) thì ghi log cho người vận hành — hai đường xoá này
    /// (`SubjectData::erase`, event) không có chỗ trả lời cho người yêu cầu; họ thấy địa chỉ ảnh trong bản xuất trước khi
    /// xoá (`photo_public_url`). Ảnh do chính người bị xoá tải lên thì `files` xoá theo tài khoản, có thể ngay sau dòng
    /// log này.
    async fn report_photos(&self, tenant: &TenantContext, authors: &[Author]) {
        for author in authors {
            match self.held.still_public(tenant, author.photo_file_id).await {
                Ok(None) => {}
                Ok(Some(photo)) => tracing::warn!(
                    author_id = %author.id, file_id = %photo.file_id,
                    "photo of an erased content author is still public: make it private in `files` unless its uploader is being erased too"
                ),
                Err(error) => tracing::warn!(
                    author_id = %author.id, file_id = ?author.photo_file_id, %error,
                    "content author erased; whether its photo is still public is unknown"
                ),
            }
        }
    }

    /// Lời báo cho người không có tài khoản. Module không tìm được một người trong chữ tự do của sổ ẩn, nên báo khi sổ còn chữ: nhân sự xử lý
    /// yêu cầu tự tra sổ. Không báo khi sổ không có gì, để câu trả lời "không giữ gì" vẫn đúng.
    async fn kept_by_law(&self, tenant: &TenantContext) -> Result<Option<String>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Restriction>().filter(restrictions_clean::with_text());
        Ok(find.exists().await?.then(|| kept_text(self.text_months)))
    }

    /// Hồ sơ tác giả trong bản xuất. `photo_public_url`: địa chỉ ai cũng mở được của ảnh — nhân sự xử lý yêu cầu xoá thử lại nó sau
    /// khi xoá: xoá theo yêu cầu thì ảnh phải thôi mở được.
    async fn profile(&self, tenant: &TenantContext, author: &Author) -> Result<Value, Error> {
        let photo = self.held.still_public(tenant, author.photo_file_id).await?;
        Ok(json!({
            "id": author.id,
            "name": author.name,
            "slug": author.slug,
            "bio": author.bio,
            "photo_file_id": author.photo_file_id,
            "photo_public_url": photo.map(|photo| photo.url),
            "ai_label": author.ai_label,
            "created_at": author.created_at,
            "updated_at": author.updated_at,
        }))
    }

    /// Một tài khoản bị xoá: bài viết thuộc website nên ở lại, chỉ bỏ dấu người tạo (`created_by` thành `NULL`). Event
    /// được gửi lại tới khi handler thành công, nên chạy hai lần phải an toàn — lần hai không còn gì để đổi.
    async fn forget_user(&self, tenant: &TenantContext, user_id: Uuid) -> Result<(), Error> {
        let linked = Author::USER_ID.eq(Some(user_id));
        let read = tenant.db().read_latest();
        let authors = read.find::<Author>().filter(linked.clone()).all().await?;
        self.drop_photos(tenant, &authors).await?;
        let transaction = tenant.db().begin_write().await?;
        // Câu `UPDATE` dưới đây khoá nhiều dòng mục theo thứ tự quét; việc đổi cây trang cũng khoá nhiều dòng (theo cấp).
        // Lấy khoá cây trước như mọi việc đổi cây để hai bên chạy lần lượt, không kẹt nhau (deadlock) trên PostgreSQL.
        tree::lock_tree(&transaction, tenant).await?;
        // Khoá mọi mục của người đó TRƯỚC khi chạm dòng nhãn AI: mọi lệnh khác khoá mục rồi mới tới dòng nhãn, làm ngược lại
        // thì PostgreSQL có thể báo kẹt khoá và huỷ lệnh của biên tập viên.
        transaction
            .find::<EntryListing>()
            .filter(EntryListing::CREATED_BY.eq(Some(user_id)))
            .order_asc(EntryListing::ID)
            .for_update()
            .all()
            .await?;
        // Khoá API đã tạo mục cũng nối về người đó: bỏ khi còn biết mục nào của họ.
        let theirs = transaction.sub(Entry::ID).filter(Entry::CREATED_BY.eq(Some(user_id)));
        transaction
            .update::<EntryAi>()
            .set(EntryAi::CREATOR_KEY_ID, None)
            .filter(EntryAi::ENTRY_ID.in_sub(theirs))
            .exec()
            .await?;
        let entries = transaction
            .update::<Entry>()
            .set(Entry::CREATED_BY, None)
            .filter(Entry::CREATED_BY.eq(Some(user_id)))
            .exec()
            .await?;
        // Lịch người đó hẹn: lịch còn chờ thành `failed` (không chạy như người đã bị xoá) và báo người đăng bài, bỏ dấu người hẹn.
        // TRƯỚC phiên bản: câu này chờ lịch của họ đang chạy dở, mà lịch đó ghi một phiên bản mang id họ.
        schedules::forget_user(&transaction, tenant, self.outbox.as_ref(), user_id).await?;
        // Phiên bản người đó lưu: nội dung ở lại, chỉ bỏ dấu người lưu (như mục).
        revisions::forget_user(&transaction, user_id).await?;
        // Hồ sơ tác giả liên kết với tài khoản là dữ liệu cá nhân của chính họ: xoá hẳn, cùng transaction. Sau mọi khoá trên
        // mục (đặt tác giả cho bài khoá mục rồi mới tới hồ sơ).
        let authors = transaction.find::<Author>().filter(linked).for_update().all().await?;
        authors::erase(&transaction, tenant, self.outbox.as_ref(), &authors).await?;
        // Yêu cầu duyệt người đó gửi: vẫn chờ, chỉ bỏ dấu người gửi.
        ai_label::forget_user(&transaction, user_id).await?;
        transaction.commit().await?;
        tracing::info!(
            user_id = %user_id, entries, authors = authors.len(),
            "creator of content entries forgotten, author profiles deleted"
        );
        self.report_photos(tenant, &authors).await;
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for People {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        match deleted_user(event) {
            Some(user_id) => self.forget_user(&event.tenant, user_id).await,
            None => Ok(()),
        }
    }
}

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    /// Hồ sơ tác giả liên kết với tài khoản, mục người đó tạo, phiên bản họ lưu (kể cả ở mục người khác tạo), lịch họ hẹn, yêu cầu duyệt họ gửi, lệnh
    /// ẩn vì lý do pháp lý họ đặt / gỡ.
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read();
        let authors = read
            .find::<Author>()
            .filter(Author::USER_ID.eq(Some(user_id)))
            .order_asc(Author::ID)
            .all()
            .await?;
        let mut profiles = Vec::with_capacity(authors.len());
        for author in &authors {
            profiles.push(self.profile(tenant, author).await?);
        }
        let entries = read
            .find::<EntryListing>()
            .filter(EntryListing::CREATED_BY.eq(Some(user_id)))
            .order_asc(EntryListing::ID)
            .all()
            .await?;
        let revisions = read
            .find::<RevisionListing>()
            .filter(RevisionListing::CREATED_BY.eq(Some(user_id)))
            .order_asc(RevisionListing::ID)
            .all()
            .await?;
        let schedules = read
            .find::<Schedule>()
            .filter(Schedule::CREATED_BY.eq(Some(user_id)))
            .order_asc(Schedule::ID)
            .all()
            .await?;
        let reviews = read
            .find::<EntryAi>()
            .filter(EntryAi::REVIEW_REQUESTED_BY.eq(Some(user_id)))
            .order_asc(EntryAi::ENTRY_ID)
            .all()
            .await?;
        let restrictions = read
            .find::<Restriction>()
            .filter(
                Cond::any()
                    .with(Restriction::RESTRICTED_BY.eq(user_id))
                    .with(Restriction::LIFTED_BY.eq(Some(user_id)))
                    .with(Restriction::CONTENT_ERASED_BY.eq(Some(user_id))),
            )
            .order_asc(Restriction::ID)
            .all()
            .await?;
        let kept = kept_text(self.text_months);
        Ok(json!({
            "authors": profiles,
            "entries": entries.iter().map(|entry| json!({
                "id": entry.id,
                "kind": entry.kind,
                "locale": entry.locale,
                "title": entry.title,
                "status": entry.status,
                "created_at": entry.created_at,
            })).collect::<Vec<_>>(),
            // Việc người đó làm, không kèm nội dung: mục có thể của người khác.
            "revisions": revisions.iter().map(|revision| json!({
                "id": revision.id,
                "entry_id": revision.entry_id,
                "reason": revision.reason,
                "created_at": revision.created_at,
            })).collect::<Vec<_>>(),
            "schedules": schedules.iter().map(|schedule| json!({
                "id": schedule.id,
                "entry_id": schedule.entry_id,
                "action": schedule.action,
                "run_at": schedule.run_at,
                "status": schedule.status,
                "created_at": schedule.created_at,
            })).collect::<Vec<_>>(),
            "review_requests": reviews.iter().map(|row| json!({
                "entry_id": row.entry_id,
                "requested_at": row.review_requested_at,
            })).collect::<Vec<_>>(),
            // Việc người đó làm, không kèm căn cứ hay nội dung: đó là hồ sơ của website, có thể nhắc tới người khác.
            "restrictions": restrictions.iter().map(|row| json!({
                "id": row.id,
                "entry_id": row.entry_id,
                "hidden_at": (row.restricted_by == user_id).then_some(row.created_at),
                "lifted_at": row.lifted_at.filter(|_| row.lifted_by == Some(user_id)),
                "content_erased_at": row
                    .content_erased_at
                    .filter(|_| row.content_erased_by == Some(user_id)),
                // Trong từng dòng, không ở cấp ngoài: `privacy` của core đếm mỗi chữ ở cấp ngoài là một mục còn giữ, nên người không còn gì ở
                // đây cũng thành "còn dữ liệu". Vì vậy người khiếu nại CÓ tài khoản không thấy lời này: họ có nó ở danh mục lưu trữ của `privacy`.
                "kept_after_erasure": kept,
            })).collect::<Vec<_>>(),
        }))
    }

    /// Những tài khoản mà [`Self::forget_user`] còn dấu để bỏ: người tạo mục, lưu phiên bản, hẹn lịch, gửi duyệt. Không nêu tài khoản liên kết của hồ sơ tác giả: ID đó do người quản lý gõ, không ai kiểm là có thật, mà ID không
    /// có tài khoản thì mọi module xoá thứ ghi theo nó. Người đó còn dấu ở chỗ khác thì hồ sơ của họ vẫn được xoá cùng. Không nêu người đặt lệnh ẩn vì lý do pháp lý: dấu ở đó giữ tới hết hạn luật đặt.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        Ok(page.merge([
            page.read(read.find::<EntryListing>(), EntryListing::CREATED_BY).await?,
            page.read(read.find::<Revision>(), Revision::CREATED_BY).await?,
            page.read(read.find::<Schedule>(), Schedule::CREATED_BY).await?,
            page.read(read.find::<EntryAi>(), EntryAi::REVIEW_REQUESTED_BY).await?,
        ]))
    }
}

#[autoxide_kernel::async_trait]
impl SubjectData for People {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        let author = match subject {
            Subject::Contact(id) => {
                tenant.db().read().find::<Author>().filter(Author::ID.eq(*id)).one().await?
            }
            Subject::Email(_) | Subject::Phone(_) => None,
            _ => return Ok(Value::Null),
        };
        let mut found = serde_json::Map::new();
        if let Some(author) = author {
            found.insert("authors".to_owned(), json!([self.profile(tenant, &author).await?]));
        }
        if let Some(kept) = self.kept_by_law(tenant).await? {
            found.insert("kept_after_erasure".to_owned(), json!(kept));
        }
        Ok(if found.is_empty() { Value::Null } else { Value::Object(found) })
    }

    /// Xoá hồ sơ tác giả của người đó và gỡ khỏi mọi mục; bài viết ở lại.
    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Subject::Contact(id) = subject else { return Ok(()) };
        let read = tenant.db().read_latest();
        let found = read.find::<Author>().filter(Author::ID.eq(*id)).all().await?;
        self.drop_photos(tenant, &found).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá: lệnh xoá tay cùng hồ sơ chạy song song thì bên sau thấy không còn gì, không phát event lần hai.
        let author =
            transaction.find::<Author>().filter(Author::ID.eq(*id)).for_update().all().await?;
        authors::erase(&transaction, tenant, self.outbox.as_ref(), &author).await?;
        // Kể cả khi không thấy hồ sơ: người quản lý có thể đã xoá tay nó trước khi người đó đòi, mà một nhánh đã tách còn giữ bản chép.
        authors_erased::remember(&transaction, tenant.id(), [*id]).await?;
        transaction.commit().await?;
        if author.is_empty() {
            return Ok(());
        }
        tracing::info!(author_id = %id, "content author erased on request");
        self.report_photos(tenant, &author).await;
        Ok(())
    }
}
