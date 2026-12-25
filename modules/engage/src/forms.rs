//! Form của website (form liên hệ, khảo sát): người quản trị tạo form, người xem gửi bài, người phụ trách đọc hộp thư.
//!
//! - `fields.rs`, `texts.rs`, `rules.rs`: định nghĩa form và luật kiểm; `answers.rs`: kiểm câu trả lời.
//! - `service.rs`: quản trị form; `submit.rs`: nhận bài; `inbox.rs`: hộp thư, dữ liệu theo email; `export.rs`: CSV;
//!   `notify.rs`: thư báo. REST ở `http*.rs`, MCP ở `tools.rs`, cùng gọi `FormService`.
//! - `retention.rs`: xoá theo hạn lưu; `person.rs`: dữ liệu theo tài khoản. Hai việc này chạy cả khi module tắt.
//! - `scope.rs`: quyền theo nút tổ chức. `events.rs`, `entity.rs`: event và bảng (migration `m0002`).

mod answers;
mod entity;
mod events;
mod export;
mod fields;
mod http;
mod http_inbox;
mod http_public;
mod inbox;
mod notify;
mod person;
pub(crate) mod retention;
mod rules;
mod scope;
mod service;
mod submit;
mod texts;
mod tools;

// `notice.rs` hỏi nút nào còn bài mới, `figures.rs` đếm chúng, `find.rs` tìm form.
pub(crate) use {entity::FormRow, entity::SubmissionRow, inbox::NEW};
// Test đọc thẳng bảng để thấy cả dòng mà API không trả ra.
#[cfg(test)]
pub(crate) use {
    entity::{SubmissionEmailRow, SubmissionPhoneRow, VersionRow},
    person::FormsPerson,
    rules::plus_days,
};

use std::sync::Arc;

use autoxide_kernel::antispam::{Limits, SpamGuard};
use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{DormantContext, Manifest, StartContext};
use autoxide_kernel::privacy::SensitiveReads;
use autoxide_kernel::tenancy::TenantSettings;

use crate::forms::service::FormService;
use crate::limits;
use crate::mail::SharedMailer;
use crate::people::PersonPart;
use crate::switches::Switches;

/// Phần `forms` của module; giữ cấu hình đọc ở `configure` để dùng ở `start`.
#[derive(Default)]
pub(crate) struct Section {}

impl Section {
    /// Khai thêm vào manifest: record, event, cài đặt theo khách, hạn lưu dữ liệu, lịch job.
    pub(crate) fn declare(&self, manifest: Manifest) -> Manifest {
        manifest
            .records(entity::records())
            .events(events::all())
            .schedules([retention::schedule()])
            .cross_tenant([retention::SWEEP])
            .retention(retention::policies())
    }

    /// Đọc biến `APP_ENGAGE_FORMS_…`.
    pub(crate) fn configure(&mut self, _reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        Ok(())
    }

    /// Dựng service, đăng ký route, tool MCP, job, event nghe.
    pub(crate) fn start(
        &mut self,
        context: &mut StartContext<'_>,
        mailer: &SharedMailer,
    ) -> Result<(), Error> {
        let service = Arc::new(FormService {
            outbox: context.kernel()?,
            jobs: context.kernel()?,
            // Thiếu cài đặt theo khách (chương trình rút gọn): dùng mặc định, như `switches.rs`.
            switches: Switches::new(context.require::<dyn TenantSettings>().ok()),
            guard: context.require::<SpamGuard>()?,
            guard_limits: Limits::default()
                .user(Some(limits::throttle(submit::PER_CALLER, submit::HOUR)?)),
            mailer: mailer.clone(),
            translations: context.translations().clone(),
            reads: (*context.require::<SensitiveReads>()?).clone(),
        });
        context.job(retention::job())?;
        context.job(retention::apply_job())?;
        context.tools(tools::all(&service))?;
        context.routes(http::routes(service.clone()))?;
        context.routes(http_inbox::routes(service.clone()))?;
        context.routes(http_public::routes(service))
    }

    /// Module bị tắt: xuất / xoá dữ liệu cá nhân, dọn theo hạn lưu.
    pub(crate) fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.retention_job(retention::job())
    }

    /// Dữ liệu gắn với tài khoản (xuất, `USER_DELETED`), đăng ký chung ở `people.rs` cả khi module bật lẫn tắt.
    pub(crate) fn person_part(&self) -> Arc<dyn PersonPart> {
        Arc::new(person::FormsPerson)
    }
}
