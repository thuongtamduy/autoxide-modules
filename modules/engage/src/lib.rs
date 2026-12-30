//! Module `engage`: form của website, bản tin qua email, bình luận dưới bài viết. API only; trang quản trị và website
//! gọi nó.
//!
//! Ba phần (`forms`, `newsletter`, `comments`) không gọi nhau. Mỗi phần tự khai và tự đăng ký mọi thứ của nó trong
//! file gốc cùng tên (`Section`), file con nằm trong thư mục cùng tên — nên thêm việc cho một phần không phải sửa file
//! này. Dùng chung: công tắc (`switches.rs`), giới hạn số lần gửi (`limits.rs`), gửi mail (`mail.rs`), dữ liệu cá nhân
//! theo tài khoản, email, số điện thoại (`people.rs`), thông báo cho người xử lý (`notice.rs`).
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.

pub mod api;
mod comments;
mod figures;
mod find;
mod forms;
mod limits;
mod mail;
mod migration;
mod moderation;
mod newsletter;
mod notice;
mod people;
mod permissions;
mod reconcile;
mod row_version;
mod switches;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::unstable::content::ContentSource;

/// The `engage` module, for a server to register: `Autoxide::new().module(engage::module)`. Register it AFTER `content`.
pub fn module() -> impl Module {
    EngageModule::default()
}

#[derive(Default)]
struct EngageModule {
    forms: forms::Section,
    newsletter: newsletter::Section,
    comments: comments::Section,
}

impl EngageModule {
    /// Dữ liệu cá nhân của ba phần, cho [`people`] đăng ký một lần.
    fn person_parts(&self) -> Vec<Arc<dyn people::PersonPart>> {
        vec![self.forms.person_part(), self.newsletter.person_part(), self.comments.person_part()]
    }
}

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `engage.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/engage/ERRORS.md";

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó (route, tool MCP, event, job).
impl Module for EngageModule {
    fn manifest(&self) -> Manifest {
        // Tên là tiền tố của mọi thứ module sở hữu: bảng (`engage_…`), route (`/api/v1/engage`), permission, event,
        // mã lỗi, tool MCP (`engage.…`).
        let manifest =
            Manifest::new("engage", "Engage: website forms, email newsletters and comments.")
                // `auth`: event xoá tài khoản, hỏi tài khoản đã xác thực số điện thoại chưa. `content`: bài được bình luận. `mail`: gửi thư.
                .depends_on(["auth", "content", "mail"])
                .optional::<dyn autoxide_notifications::api::Notifier>()
                .after_missed_events(reconcile::KIND)
                .migrations(migration::all)
                // Nút của lệnh chặn quyết định người đó bị cấm ở đâu: không để lệnh gắn lại hàng loạt của core đổi nó.
                .access_scoped(["engage_comment_block"])
                .permissions(permissions::all())
                .translation("vi", include_str!("../locales/vi.json"))
                .error_docs(ERROR_DOCS)
                .unstable(|unstable| {
                    let (kinds, fields) = (moderation::KINDS, moderation::FIELDS);
                    unstable.content(kinds.iter().copied(), fields.iter().copied())
                });
        let manifest = limits::declare(switches::declare(manifest));
        self.comments.declare(self.newsletter.declare(self.forms.declare(manifest)))
    }

    // `configure` chạy trước `start`: biến cấu hình sai thì khởi động báo nêu tên biến.
    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.forms.configure(reader)?;
        self.newsletter.configure(reader)?;
        self.comments.configure(reader)
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // `moderation` dùng "nếu có": không cài thì không ai đọc phần khai này.
        context.contribute::<dyn ContentSource>(Arc::new(moderation::Declared))?;
        let mailer = mail::mailer(context)?;
        switches::start(context)?;
        self.forms.start(context, &mailer)?;
        self.newsletter.start(context, &mailer)?;
        let comments = self.comments.start(context, &mailer)?;
        reconcile::start(context, comments)?;
        notice::start(context)?;
        find::start(context)?;
        figures::start(context)?;
        people::start(context, self.person_parts())
    }

    // Chế độ ngủ: module bị tắt (AUTOXIDE_MODULES) thì vẫn phải xuất / xoá dữ liệu cá nhân nó đang giữ.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        self.forms.dormant(context)?;
        self.newsletter.dormant(context)?;
        self.comments.dormant(context)?;
        people::dormant(context, self.person_parts())
    }
}
