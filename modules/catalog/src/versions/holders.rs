//! Xoá tên người đứng tên một giấy tờ khỏi các bản đã đăng, theo yêu cầu của người đó. Bản đã đăng chỉ trỏ tới dòng tên, nên xoá ở đó là mọi bản
//! cũ, và chứng cứ của mọi lệnh ẩn, thôi có tên; không bản nào bị sửa.
//!
//! Giấy tờ còn dùng thì luật buộc hiện tên nó đang ghi, nên tên ĐANG dùng không xoá được: thôi dùng giấy trước, hay sửa tên trên giấy.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use content::api::check_erase_reason;
use serde::Serialize;
use uuid::Uuid;

use super::entity::DocumentHolder;
use super::read::VersionService;
use crate::documents::entity::Document;
use crate::documents::files::queue_holder_erased;
use crate::documents::not_found;
use crate::permissions::{CATALOG_DOCUMENTS_READ, CATALOG_DOCUMENTS_WRITE};
use crate::rules::applied::today;
use crate::scope;

/// Payload of `catalog.document_holder_erased`.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct DocumentHolderErased {
    /// Unit of the organization tree of the document.
    pub org_id: Uuid,
    pub document_id: Uuid,
}

impl Event for DocumentHolderErased {
    const NAME: &'static str = "catalog.document_holder_erased";
}

pub(super) const ERASED: EventInfo = EventInfo::of::<DocumentHolderErased>(
    "The name of whom a document was issued to was erased from the old versions of product pages.",
)
.about_unit();

impl VersionService {
    /// Xoá tên người đứng tên giấy tờ `document`. Trả số tên đã xoá (0: không còn gì để xoá). Cần `catalog.documents.write` ở nút của giấy tờ.
    pub(crate) async fn erase_holder(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        document: Uuid,
        why: &str,
    ) -> Result<u64, Error> {
        let why = check_erase_reason(why)?;
        let hidden = || not_found(document);
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Document>().filter(Document::ID.eq(document)).for_update();
        let found = find.one().await?;
        let names = transaction.find::<DocumentHolder>();
        let names = names.filter(DocumentHolder::DOCUMENT_ID.eq(document));
        let names = names.filter(DocumentHolder::ERASED_AT.is_null()).all().await?;
        // Giấy nháp đã xoá không có dòng nào ở đây; giấy đã xác nhận thì không xoá được. Vẫn lấy nút ở dòng tên cho chắc.
        let org = found.as_ref().map(|row| row.org_id).or(names.first().map(|row| row.org_id));
        let org = org.ok_or_else(hidden)?;
        // Không được xem giấy tờ thì báo như không có, như chính các endpoint của giấy tờ.
        let at = scope::target(org);
        let seen = principal.require_at(&transaction, &CATALOG_DOCUMENTS_READ, at).await;
        seen.map_err(|error| if scope::is_scope_error(&error) { hidden() } else { error })?;
        principal.require_at(&transaction, &CATALOG_DOCUMENTS_WRITE, at).await?;
        let withdrawn = |row: &Document| row.withdrawn_on.is_some_and(|gone| gone <= today());
        let (over, in_use) = match found {
            Some(row) if withdrawn(&row) => (Some(row), None),
            other => (None, other),
        };
        let current = in_use.as_ref().map(|row| row.holder.clone());
        let (kept, gone): (Vec<_>, Vec<_>) =
            names.into_iter().partition(|row| Some(&row.name) == current.as_ref());
        if gone.is_empty() && !kept.is_empty() {
            return Err(Error::conflict(
                "catalog.document_holder_in_use",
                "The document is still in use, so buyers must see this name: withdraw the document, or change the name on it, \
                 first.",
            ));
        }
        let ids: Vec<Uuid> = gone.iter().map(|row| row.id).collect();
        let mut erased = ids.len() as u64;
        if !ids.is_empty() {
            transaction
                .update::<DocumentHolder>()
                .set(DocumentHolder::NAME, String::new())
                .set(DocumentHolder::ERASED_AT, Some(Timestamp::now()))
                .set(DocumentHolder::ERASE_REASON, Some(why))
                .filter(DocumentHolder::ID.is_in(ids))
                .exec()
                .await?;
        }
        if in_use.is_none() {
            // Giấy đã thôi dùng không sửa được nữa, nên tên trên chính nó cũng xoá ở đây.
            let update = transaction.update::<Document>().set(Document::HOLDER, String::new());
            let update = update.set(Document::UPDATED_AT, Timestamp::now());
            let update = update.filter(Document::ID.eq(document));
            erased += update.filter(Document::HOLDER.ne(String::new())).exec().await?;
        }
        if let Some(document) = &over {
            // Bản quét cũng thường mang tên này, kể cả khi giấy không ghi ai đứng tên: từ đây người có quyền trên file xoá được nó.
            queue_holder_erased(&transaction, tenant, document).await?;
        }
        if erased == 0 {
            transaction.commit().await?;
            return Ok(0);
        }
        let event = DocumentHolderErased { org_id: org, document_id: document };
        let subject = Some(format!("catalog.document:{document}"));
        let actor = modules_common::caller::actor(principal);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        tracing::info!(document_id = %document, "holder of a document erased from old versions");
        Ok(erased)
    }
}
