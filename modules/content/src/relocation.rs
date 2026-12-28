//! Tách một nhánh thành khách riêng, gộp hai khách (`Manifest::relocation` của core): từng bảng, từng loại job đi theo thế nào. Lý do
//! và việc người vận hành làm trước / sau: `docs/DECISIONS.md`, mục "Tách / gộp khách".
//!
//! Core đổi `tenant_id`, giữ khoá và mọi ID trỏ nhau, chuyển job đang chờ theo bản ghi. Thứ hai khách cùng giữ một bản chép thì khai từng bảng
//! không đủ: `relocation_check.rs`. Người
//! hẹn lịch được chụp quyền ở khách cũ: đổi sang khách mới lúc lịch chạy (`schedules_run.rs`). Ảnh đi theo liên kết file
//! (`held_files.rs`, `seo.rs`…), không khai ở đây.

use autoxide_kernel::job::Job as _;
use autoxide_kernel::tenancy::{OnSplit, Relocation};

use crate::closing::SettleFiles;
use crate::moved_units::TellMoved;
use crate::notice::{TellPublishers, TellScheduler};
use crate::relocation_images::SettleMerged;
use crate::restrictions_clean::CLEAN;
use crate::revisions::PruneRevisions;
use crate::schedules_run::RunSchedule;

/// Thêm bảng hay loại job mới thì thêm vào đây: bảng chưa khai chặn mọi lượt tách / gộp, job chưa khai ở lại khách cũ.
pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        // Dữ liệu của một website (nút). Sổ lệnh ẩn (`content_restriction`) theo nút chứ không theo mục: nó phải giữ đủ hạn
        // luật định kể cả khi mục đã bị xoá.
        .by_org(&[
            "content_entry",
            "content_redirect",
            "content_placement",
            "content_restriction",
            "content_prefix",
        ])
        // Chuyên mục và tác giả ở nút trên mà bài của nhánh dùng thì chép sang, kèm các chuyên mục trên nó; phần còn lại ở nút trên
        // không sang.
        .shared_tree_from_above("content_term", "parent_id", &[("content_entry_term", "term_id")])
        .shared_from_above("content_author", &[("content_entry_author", "author_id")])
        // Sổ hồ sơ đã xoá: tách thì hai bên cùng nhớ, gộp thì sổ của khách bị gộp sang theo.
        .copy_on_split(&["content_author_erased"])
        // Dấu của chính lượt tách (`split_mark.rs`): khách mới có dấu của mình, không nhận của ai.
        .ephemeral(&["content_split"])
        // Phần của một mục: đi đúng lúc mục đi, không bao giờ tách rời.
        .follow("content_published", "entry_id", "content_entry")
        .follow("content_seo", "entry_id", "content_entry")
        .follow("content_entry_ai", "entry_id", "content_entry")
        .follow("content_revision", "entry_id", "content_entry")
        .follow("content_schedule", "entry_id", "content_entry")
        // Hai bảng nối theo MỤC: "bài này gắn gì" là của bài.
        .follow("content_entry_term", "entry_id", "content_entry")
        .follow("content_entry_author", "entry_id", "content_entry")
        .follow("content_term_text", "term_id", "content_term")
        .follow("content_term_seo", "term_id", "content_term")
        .follow("content_banner", "placement_id", "content_placement")
        // Dòng khoá, không mang dữ liệu: khách mới tự tạo khi cần; gộp thì dòng của khách nhận ở lại.
        .one_per_tenant(
            &["content_page_lock", "content_redirect_lock", "content_term_lock"],
            OnSplit::Stay,
        )
        .follow_jobs(RunSchedule::KIND, "schedule_id", "content_schedule")
        .follow_jobs(PruneRevisions::KIND, "entry_id", "content_entry")
        .follow_jobs(SettleFiles::KIND, "entry_id", "content_entry")
        // Lượt báo gộp của khách cũ ở lại; khách mới tự xếp lượt của mình cho việc còn dở (`notice::after_split`).
        .stay_jobs(&[TellPublishers::KIND, TellScheduler::KIND, TellMoved::KIND])
        // Việc nốt của một lượt gộp ở khách đã nhận.
        .stay_jobs(&[SettleMerged::KIND])
        // Job dọn của cả database, không của khách nào.
        .ephemeral_jobs(&[CLEAN])
}
