//! Quyền đăng: `content.publish`, hay `content.publish_own` với mục do CHÍNH bên gọi tạo. Mọi đường đăng / gỡ / lưu trữ và
//! đặt / huỷ lịch (REST, tool MCP, job lịch) hỏi quyền ở đây.
//!
//! "Người tạo" là một nghĩa duy nhất cho cả ba quyền `_own` (`ai_label::owns`): cùng tài khoản, cùng khoá API, cùng loại bên
//! gọi với lúc TẠO dòng mục, không bao giờ đổi. Vì vậy: bản dịch thuộc người tạo bản dịch, không thuộc người viết bản gốc;
//! chuyển mục sang website khác không đổi người tạo (nhưng cần quyền ở nút mới); mục tạo qua MCP / khoá API không thuộc người
//! đó khi họ đăng nhập; tài khoản bị xoá thì mục không còn của ai.
//!
//! Quyền hẹp hơn `content.publish` ở ba chỗ, vì các việc này động tới hơn một bài của mình:
//! - mục nhãn `ai_generated` vẫn cần một người có `content.publish` (người duyệt không phải là chính người viết), và đăng
//!   bằng `_own` không tính là đã duyệt (`ai_label::at_publish`);
//! - đăng lại một trang với slug mới mà trang con đang đăng phải đổi địa chỉ theo ([`subpages_would_move`]);
//! - đăng một trang vào địa chỉ của bài viết đang đăng, làm bài đó khuất đi ([`ensure_hides_no_post`]).

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use uuid::Uuid;

use crate::addresses::Mounts;
use crate::ai_label::{find, hide, owns};
use crate::entity::Entry;
use crate::permissions::{CONTENT_PUBLISH, CONTENT_PUBLISH_OWN};
use crate::public::PublishedListing;
use crate::scope;
use crate::service::EntryKind;

/// Có một trong hai là qua được cổng đầu của handler (`scope::may_attempt_any`); service kiểm nút và người tạo.
pub(crate) const EITHER: [&ScopedPermission; 2] = [&CONTENT_PUBLISH, &CONTENT_PUBLISH_OWN];

/// Bên gọi đăng được mục nhờ quyền nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PublishRight {
    /// `content.publish` ở nút của mục.
    Any,
    /// Chỉ `content.publish_own`, và là mục của mình.
    Own,
}

/// Được đăng / gỡ mục `entry` (đã khoá trong `transaction`): `content.publish` ở nút của mục, hay `content.publish_own` ở đó
/// khi là mục của mình. Không được: 403 nêu `content.publish`; mục ngoài phạm vi đọc thì 404 như không có. Người chỉ có
/// `content.publish` không tốn câu truy vấn nào thêm.
pub(crate) async fn require(
    transaction: &TenantTx,
    principal: &Principal,
    entry: &Entry,
) -> Result<PublishRight, Error> {
    let target = scope::target(entry.org_id);
    let full = principal.require_write_at(transaction, &CONTENT_PUBLISH, target).await;
    let Err(error) = full else { return Ok(PublishRight::Any) };
    // Nút đang khoá, cần xác nhận lại…: lỗi đó phải tới người gọi, không đi vòng bằng quyền hẹp hơn.
    if !scope::is_scope_error(&error) {
        return Err(error);
    }
    if scope::allows(principal, transaction, &CONTENT_PUBLISH_OWN, entry.org_id).await?
        && owns(principal, entry, find(transaction, entry.id).await?.as_ref())
    {
        principal.require_write_at(transaction, &CONTENT_PUBLISH_OWN, target).await?;
        return Ok(PublishRight::Own);
    }
    Err(hide(transaction, principal, entry, error).await?)
}

/// Trang ở địa chỉ mới `path` không che bài viết đang đăng nào: ở cùng địa chỉ thì trang thắng (website đặt bài viết ở gốc, hay
/// trang có từ trước khi đặt tiền tố), nên che là gỡ bài của người khác xuống. Có thì 403.
/// Xét bài của mọi website trong khách: địa chỉ là chung, và request không nêu website thấy bài của tất cả.
pub(crate) async fn ensure_hides_no_post(
    transaction: &TenantTx,
    mounts: &Mounts,
    page: &Entry,
    path: &str,
) -> Result<(), Error> {
    let posts = mounts.posts_at(path);
    if posts.is_empty() {
        return Ok(());
    }
    let hides = transaction
        .find::<PublishedListing>()
        .filter(PublishedListing::KIND.eq(EntryKind::Post.as_str().to_owned()))
        .filter(PublishedListing::LOCALE.eq(page.locale.clone()))
        .filter(PublishedListing::PATH.is_in(posts))
        .exists()
        .await?;
    if hides { Err(hides_post(path)) } else { Ok(()) }
}

fn hides_post(path: &str) -> Error {
    Error::forbidden(
        "content.publish_own_hides_post",
        "A published post is at `{path}`, and this page would hide it, which takes `content.publish`. Choose another slug, or ask someone with that permission.",
    )
    .with_param("path", path)
}

/// Đăng trang `id` bằng `content.publish_own` sẽ đổi địa chỉ đang đăng của các trang con.
pub(crate) fn subpages_would_move(id: Uuid) -> Error {
    Error::forbidden(
        "content.publish_own_moves_subpages",
        "Publishing page `{id}` with its new slug would change the address of published subpages, which takes `content.publish`. Keep the slug, or ask someone with that permission.",
    )
    .with_param("id", id)
}
