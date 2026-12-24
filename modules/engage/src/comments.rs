//! Bình luận dưới bài của `content` (chỉ giữ ID bài): trả lời theo luồng, duyệt, báo vi phạm, chặn.
//!
//! File con trong `comments/`; bảng ở migration `m0004`. Mọi thứ của phần này đăng ký trong [`Section`], không sửa `lib.rs`.
//!
//! | File | Việc |
//! | --- | --- |
//! | `entity.rs`, `service.rs` | bảng; khoá luồng, ghi kèm số đếm, nhật ký — phần chung của mọi lệnh ghi |
//! | `text.rs` | kiểm chữ, dựng HTML đã thoát |
//! | `law.rs` | mọi con số luật đặt (hạn xử lý, hạn giữ, ngưỡng chặn) |
//! | `accounts.rs` | hỏi `auth` về xác thực số di động, tên hiển thị |
//! | `writing.rs`, `reading.rs` | người đọc viết / sửa / xoá; đọc công khai |
//! | `reports.rs`, `moderation.rs`, `commenters.rs`, `threads.rs` | báo vi phạm, duyệt, chặn, đóng / mở theo bài |
//! | `privacy.rs` | xuất, xoá theo tài khoản, dọn theo hạn lưu |

pub(crate) mod accounts;
pub(crate) mod commenters;
pub(crate) mod entity;
mod events;
mod http_admin;
mod http_public;
pub(crate) mod law;
mod moderation;
pub(crate) mod privacy;
mod reading;
mod reports;
mod scope;
pub(crate) mod service;
mod settings;
mod text;
pub(crate) mod threads;
mod tools;
mod views;
mod writing;

use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::access::AccountVerification;
use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{DormantContext, Manifest, StartContext};
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantSettings;

use crate::mail::SharedMailer;
use crate::people::PersonPart;
use crate::reconcile::{self, Reconcile};

/// Phần `comments` của module.
#[derive(Default)]
pub(crate) struct Section {}

impl Section {
    /// Khai thêm vào manifest: record, event, cài đặt theo khách, hạn lưu dữ liệu, lịch job.
    pub(crate) fn declare(&self, manifest: Manifest) -> Manifest {
        manifest
            .records(entity::records())
            .events(events::all())
            .tenant_settings([settings::HELD_WORDS])
            .retention(privacy::retention())
            .schedules([Schedule::new(
                privacy::CLEANUP,
                privacy::CLEANUP,
                Duration::from_secs(24 * 3_600),
            )])
            .cross_tenant([privacy::SWEEP])
    }

    /// Chưa có biến cấu hình nào: mọi thứ là cài đặt theo khách hay con số luật đặt.
    pub(crate) fn configure(&mut self, _reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        Ok(())
    }

    /// Dựng service, đăng ký route, tool MCP, job, event nghe.
    pub(crate) fn start(
        &mut self,
        context: &mut StartContext<'_>,
        _mailer: &SharedMailer,
    ) -> Result<(), Error> {
        let comments = Arc::new(service::Comments::new(
            context.kernel()?,
            context.require::<dyn content::api::Content>()?,
            context.require::<dyn AccountVerification>()?,
            context.require::<dyn TenantSettings>().ok(),
            context.require::<SecretKey>()?,
            (*context.require::<SensitiveReads>()?).clone(),
        ));
        for event in threads::WATCHED {
            // Bài bị xoá thì bình luận của nó phải được hẹn xoá (Luật 91/2025/QH15 Điều 14 khoản 1: hết mục đích thì xoá). Gói của khách
            // đang chỉ đọc mà thiếu dấu này thì event bị bỏ hẳn, không giao lại.
            let watched = Subscription::new(event, comments.clone());
            context.subscribe(watched.allowed_while_read_only())?;
        }
        context.job(JobRegistration::new(privacy::CLEANUP, Arc::new(privacy::Cleanup)))?;
        let reconcile = Reconcile { comments: comments.clone(), jobs: context.kernel()? };
        context.job(JobRegistration::new(reconcile::KIND, Arc::new(reconcile)))?;
        context.routes(http_public::routes(comments.clone()))?;
        context.routes(http_admin::routes(comments.clone()))?;
        context.tools(tools::all(&comments))
    }

    /// Module bị tắt: vẫn dọn theo hạn lưu.
    pub(crate) fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.retention_job(JobRegistration::new(privacy::CLEANUP, Arc::new(privacy::Cleanup)))
    }
    /// Dữ liệu gắn với tài khoản (xuất, `USER_DELETED`), đăng ký chung ở `people.rs` cả khi module bật lẫn tắt.
    pub(crate) fn person_part(&self) -> Arc<dyn PersonPart> {
        Arc::new(privacy::CommentPerson)
    }
}
