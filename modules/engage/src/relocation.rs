//! Tách một nhánh thành khách riêng, gộp hai khách (`Manifest::relocation` của core): từng bảng, từng loại job của module đi theo thế
//! nào. Lý do và việc người vận hành làm trước / sau: `docs/DECISIONS.md`. Việc làm tiếp sau khi dữ liệu đã sang:
//! `newsletter/homes.rs`; link trong thư đã gửi: `newsletter/links.rs`.

use autoxide_kernel::job::Job as _;
use autoxide_kernel::tenancy::Relocation;

use crate::comments::privacy::CLEANUP as COMMENTS_CLEANUP;
use crate::forms::retention::{ApplyRetention, CLEANUP as FORMS_CLEANUP};
use crate::newsletter::{
    CLEANUP as NEWSLETTER_CLEANUP, ProcessSignup, RunCampaign, WithdrawConsent,
};
use crate::notice;

/// Thêm bảng hay loại job mới thì thêm vào đây: bảng chưa khai chặn mọi lượt tách / gộp, job chưa khai ở lại khách cũ. Bảng phụ của
/// kernel (`engage_events`, `_jobs`, `_throttle`, `_antispam_nonces`) core tự biết.
pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        // Mọi dòng ghi nút (website) của nó, kể cả dòng con: bằng chứng đồng ý, sổ duyệt phải đi đúng nút của mình cả khi thứ
        // nó nói tới đã bị xoá.
        .by_org(&[
            "engage_form",
            "engage_form_version",
            "engage_form_submission",
            "engage_form_submission_email",
            "engage_form_submission_phone",
        ])
        .by_org(&[
            "engage_newsletter_list",
            "engage_newsletter_subscriber",
            "engage_newsletter_subscription",
            "engage_newsletter_request",
            "engage_newsletter_consent",
            "engage_newsletter_campaign",
            "engage_newsletter_delivery",
        ])
        .by_org(&[
            "engage_comment_thread",
            "engage_comment",
            "engage_comment_report",
            "engage_comment_action",
        ])
        // Lệnh chặn ở nút trên cũng ràng buộc nhánh: chép sang, để việc tách không gỡ lệnh nào. Dòng không gửi thì `homes.rs` bỏ email
        // của bản chép.
        .binding_below(&["engage_comment_block", "engage_newsletter_blocked"])
        // Nút của lệnh chặn quyết định người đó bị cấm ở đâu: không để lệnh gắn lại hàng loạt của core đổi nó.
        .access_scoped(&["engage_comment_block"])
        // Tên hiển thị của người bình luận trong CẢ khách, không theo website: chép sang khách mới là đưa tên của người chưa
        // từng tới đó. Tách thì ở lại (tên đã in dưới từng bình luận đi theo bình luận); gộp thì sang.
        .stay(&["engage_comment_account"])
        // Chỉ ID khách: khách mới cần biết khách cũ, xem `newsletter/homes.rs`.
        .copy_on_split(&["engage_newsletter_home"])
        .follow_jobs(ApplyRetention::KIND, "form_id", "engage_form")
        .follow_jobs(ProcessSignup::KIND, "request_id", "engage_newsletter_request")
        // Báo việc chờ ở lại khi tách: khách cũ vẫn có việc của mình. Khi gộp thì lượt đang chờ mất; khách nhận được báo từ việc mới đầu tiên.
        .stay_jobs(&[notice::KIND])
        // Rút đồng ý ở sổ của module `privacy`, mà sổ đó ở lại khách cũ khi tách.
        .stay_jobs(&[WithdrawConsent::KIND])
        // Lượt gửi của một đợt bản tin CỐ Ý không đi theo đợt: người nhận đồng ý với người gửi cũ, nên đợt dừng chờ người của khách
        // mới xem (`homes.rs`), và bấm gửi tiếp thì có lượt mới. Còn lại là job dọn của cả database, không của khách nào.
        .ephemeral_jobs(&[RunCampaign::KIND, FORMS_CLEANUP, NEWSLETTER_CLEANUP, COMMENTS_CLEANUP])
}
