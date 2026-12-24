//! Đọc bình luận cho website, không cần đăng nhập: gốc của một bài, trả lời của một gốc, số đếm.
//!
//! Chỉ trả bình luận của bài ĐANG đăng mà website thấy được, chỉ dòng `listed`. Gốc không còn hiện mà còn trả lời đang hiện
//! vẫn có mặt nhưng KHÔNG kèm chữ hay tên ([`Shown::text`] rỗng).

use std::collections::HashMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use content::api::SiteChoice;
use uuid::Uuid;

use super::entity::{Comment, Thread, status};
use super::service::{Comments, not_found};

/// Một dòng của luồng như người đọc thấy.
pub(crate) struct Shown {
    pub comment: Comment,
    /// Tên người được trả lời, khi bình luận đó còn hiện.
    pub reply_to_name: Option<String>,
}

impl Shown {
    /// Chữ và tên chỉ ra ngoài khi bình luận đang hiện.
    pub(crate) fn text(&self) -> Option<(&str, &str)> {
        self.comment
            .is(status::PUBLISHED)
            .then_some((self.comment.author_name.as_str(), self.comment.body.as_str()))
    }
}

/// Số bình luận đang hiện của một bài.
pub(crate) struct Count {
    pub entry_id: Uuid,
    pub count: i32,
    /// Còn nhận bình luận mới (chưa xét công tắc của khách).
    pub open: bool,
}

impl Comments {
    /// Bình luận gốc của bài.
    pub(crate) async fn roots(
        &self,
        tenant: &TenantContext,
        entry_id: Uuid,
        site: SiteChoice<'_>,
        page: &PageRequest,
    ) -> Result<Page<Shown>, Error> {
        self.live_entry(tenant, entry_id, site).await?;
        let page = tenant
            .db()
            .read()
            .find::<Comment>()
            .filter(Comment::ENTRY_ID.eq(entry_id))
            .filter(Comment::ROOT_ID.is_null())
            .filter(Comment::LISTED.eq(true))
            .page(Comment::ID, page)
            .await?;
        Ok(page.map(|comment| Shown { comment, reply_to_name: None }))
    }

    /// Trả lời dưới bình luận gốc `id`.
    pub(crate) async fn replies(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        site: SiteChoice<'_>,
        page: &PageRequest,
    ) -> Result<Page<Shown>, Error> {
        let read = tenant.db().read();
        let root = read
            .find::<Comment>()
            .filter(Comment::ID.eq(id))
            .filter(Comment::ROOT_ID.is_null())
            .filter(Comment::LISTED.eq(true))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // Bài thôi đăng hay của website khác: như bình luận không có, không nói về bài.
        self.live_entry(tenant, root.entry_id, site).await.map_err(|error| {
            if error.code() == "engage.comment_entry_not_found" { not_found(id) } else { error }
        })?;
        let page = read
            .find::<Comment>()
            .filter(Comment::ENTRY_ID.eq(root.entry_id))
            .filter(Comment::ROOT_ID.eq(Some(id)))
            .filter(Comment::LISTED.eq(true))
            .page(Comment::ID, page)
            .await?;
        // Tên người được trả lời: một câu cho cả trang.
        let mut targets: Vec<Uuid> =
            page.data.iter().filter_map(|comment| comment.reply_to_id).collect();
        targets.sort_unstable();
        targets.dedup();
        let names: HashMap<Uuid, String> = if targets.is_empty() {
            HashMap::new()
        } else {
            read.find::<Comment>()
                .filter(Comment::ID.is_in(targets))
                .filter(Comment::STATUS.eq(status::PUBLISHED.to_owned()))
                .all()
                .await?
                .into_iter()
                .map(|comment| (comment.id, comment.author_name))
                .collect()
        };
        Ok(page.map(|comment| Shown {
            reply_to_name: comment.reply_to_id.and_then(|target| names.get(&target).cloned()),
            comment,
        }))
    }

    /// Số bình luận của từng bài trong `ids` mà người đọc thấy được (bài khác bị bỏ qua). Hai câu của `content`, một câu
    /// của module này, không phụ thuộc số bài.
    pub(crate) async fn counts(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
        site: SiteChoice<'_>,
    ) -> Result<Vec<Count>, Error> {
        let website = self.website(tenant, site).await?;
        let shown: Vec<Uuid> = self
            .content
            .published_entries(tenant, ids)
            .await?
            .into_iter()
            .filter(|entry| website.shows(entry))
            .map(|entry| entry.id)
            .collect();
        if shown.is_empty() {
            return Ok(Vec::new());
        }
        let threads: HashMap<Uuid, Thread> = tenant
            .db()
            .read()
            .find::<Thread>()
            .filter(Thread::ENTRY_ID.is_in(shown.iter().copied()))
            .all()
            .await?
            .into_iter()
            .map(|thread| (thread.entry_id, thread))
            .collect();
        Ok(shown
            .into_iter()
            .map(|entry_id| {
                let thread = threads.get(&entry_id);
                Count {
                    entry_id,
                    count: thread.map_or(0, |thread| thread.comment_count),
                    open: thread.is_none_or(|thread| !thread.closed),
                }
            })
            .collect())
    }
}
