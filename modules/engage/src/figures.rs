//! Số liệu của module trên trang tổng quan (`GET /api/v1/kernel/figures`): bài form chưa đọc, bình luận chờ duyệt, người đang đăng ký bản tin. Mỗi
//! số bằng đúng số dòng danh sách quản trị cho cùng người gọi xem, trong các nút đang hỏi; một câu đếm, trên index.
//!
//! Đếm không đưa ra dữ liệu của ai nên không ghi nhật ký đọc dữ liệu nhạy cảm, như số bài ở danh sách form.

use std::sync::Arc;

use autoxide_kernel::db::{Col, Cond, Queries as _, Record, count_distinct};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::comments::entity::{Comment, status};
use crate::forms::{NEW, SubmissionRow};
use crate::newsletter::entity::{SUBSCRIBED, Subscription};
use crate::permissions::{COMMENTS_READ, FORMS_READ, NEWSLETTER_READ};

pub(crate) fn start(context: &mut StartContext<'_>) -> Result<(), Error> {
    context.contribute::<dyn FigureSource>(Arc::new(UnreadSubmissions))?;
    context.contribute::<dyn FigureSource>(Arc::new(PendingComments))?;
    context.contribute::<dyn FigureSource>(Arc::new(Subscribers))
}

/// Dòng người gọi xem được, trong các nút đang hỏi. Không bảng nào ở đây có "chủ".
fn seen<R: Record>(scope: &CallerScope<'_>, org: Col<R, Uuid>) -> Result<Cond<R>, Error> {
    let no_owner: Option<Col<R, Uuid>> = None;
    scope.filter(org, no_owner)
}

struct UnreadSubmissions;

#[autoxide_kernel::async_trait]
impl FigureSource for UnreadSubmissions {
    fn figure(&self) -> Figure {
        Figure::count(
            "engage.unread_submissions",
            "Form submissions not read yet",
            FORMS_READ.permission(),
        )
        .screen("engage.form_submissions")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let read = scope.tenant().db().read();
        let unread = read
            .find::<SubmissionRow>()
            .filter(seen(scope, SubmissionRow::ORG_ID)?)
            .filter(SubmissionRow::STATUS.eq(NEW.to_owned()));
        Ok(FigureValue::Count(unread.count().await?))
    }
}

struct PendingComments;

#[autoxide_kernel::async_trait]
impl FigureSource for PendingComments {
    fn figure(&self) -> Figure {
        Figure::count(
            "engage.pending_comments",
            "Comments waiting for approval",
            COMMENTS_READ.permission(),
        )
        .screen("engage.comments")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        let read = scope.tenant().db().read();
        let pending = read
            .find::<Comment>()
            .filter(seen(scope, Comment::ORG_ID)?)
            .filter(Comment::STATUS.eq(status::PENDING.to_owned()));
        Ok(FigureValue::Count(pending.count().await?))
    }
}

/// Người đang nhận ít nhất một danh sách: mỗi người một lần dù ở mấy danh sách, như `GET /engage/newsletter/subscribers?status=subscribed`.
struct Subscribers;

#[autoxide_kernel::async_trait]
impl FigureSource for Subscribers {
    fn figure(&self) -> Figure {
        Figure::count(
            "engage.newsletter_subscribers",
            "Newsletter subscribers",
            NEWSLETTER_READ.permission(),
        )
        .screen("engage.newsletter_subscribers")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        // Đếm trên bảng đăng ký, không nối sang bảng người: đăng ký luôn cùng nút với người đăng ký, và index có đủ cột cần đọc.
        let read = scope.tenant().db().read();
        let counted = read
            .find::<Subscription>()
            .filter(seen(scope, Subscription::ORG_ID)?)
            .filter(Subscription::STATUS.eq(SUBSCRIBED.to_owned()))
            .select((count_distinct(Subscription::SUBSCRIBER_ID),))
            .all()
            .await?;
        Ok(FigureValue::Count(counted.first().map_or(0, |(people,)| *people)))
    }
}
