//! Module `customers`: khách mua hàng của cửa hàng — hồ sơ, sổ địa chỉ, nhóm, nhãn, ghi chú nội bộ; và phần chính người mua tự xem, tự sửa. API only; trang
//! quản trị và website gọi nó.
//!
//! A module crate shows two things to the outside: `pub mod api` (what other modules may use) and `pub fn module()`
//! (for the server). Everything else stays private.

mod addresses;
pub mod api;
mod contacts;
mod duplicates;
mod entity;
mod events;
mod figures;
mod files;
mod find;
mod groups;
mod http;
mod labels;
mod law;
mod members;
mod merge;
mod migration;
mod moderation;
mod notes;
mod own;
mod people;
mod permissions;
mod reader;
mod relocation;
mod scope;
mod service;
mod settings;
mod text;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_address::api::AdministrativeUnits;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Subscription;
use autoxide_kernel::find::FinderSource;
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{
    DataCategory, Keep, PersonalData, RetentionPolicy, SensitiveReads, SubjectData, USER_DELETED,
};
use autoxide_kernel::tenancy::TenantSettings;

use crate::people::People;
use crate::service::CustomerService;

/// The `customers` module, for a server to register: `Autoxide::new().module(customers::module)`.
pub fn module() -> impl Module {
    CustomersModule
}

struct CustomersModule;

/// Trang mô tả mã lỗi của module (`ERRORS.md`, mỗi mã một anchor): `type` của lỗi `customers.…` trỏ tới đây.
const ERROR_DOCS: &str =
    "https://github.com/thuongtamduy/autoxide-modules/blob/main/modules/customers/ERRORS.md";

// Hợp đồng module: `manifest` khai mọi thứ biết trước khi server chạy (kernel có thể gọi nhiều lần, nên phải rẻ);
// `start` dựng service và đăng ký thứ cần nó (route, tool MCP, event, job).
impl Module for CustomersModule {
    fn manifest(&self) -> Manifest {
        // Tên là tiền tố của mọi thứ module sở hữu: bảng (`customers_…`), route (`/api/v1/customers`), permission, event,
        // mã lỗi, tool MCP (`customers.…`).
        Manifest::new(
            "customers",
            "Customers: profiles, address book, groups with price lists, labels and internal notes; and the buyer's own profile.",
        )
        // `auth`: event xoá tài khoản. `address`: tỉnh, xã. Không cần `catalog`: bảng giá của nhóm chỉ giữ ID.
        .depends_on(["auth", "address"])
        .optional::<dyn autoxide_notifications::api::Notifier>()
        .migrations(migration::all)
        .relocation(relocation::relocation())
        .records(entity::records())
        .tenant_settings(settings::all())
        .permissions(permissions::all())
        .events(events::all())
        .schedules([duplicates::schedule()])
        .retention(retention())
        .translation("vi", include_str!("../locales/vi.json"))
        .error_docs(ERROR_DOCS)
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // `moderation` dùng "nếu có": không cài thì không ai đọc phần khai này.
        context.contribute::<dyn ::moderation::api::Source>(Arc::new(moderation::Declared))?;
        let reads = (*context.require::<SensitiveReads>()?).clone();
        let service = Arc::new(CustomerService {
            outbox: context.kernel()?,
            reads: reads.clone(),
            settings: settings::Settings(context.require::<dyn TenantSettings>().ok()),
            units: context.require::<dyn AdministrativeUnits>()?,
        });
        context.routes(http::routes(&service))?;
        context.tools(tools::all(&service))?;
        context.contribute::<dyn FinderSource>(Arc::new(find::Customers(reads)))?;
        figures::start(context)?;
        duplicates::start(context)?;
        let people = Arc::new(People { outbox: Some(context.kernel()?) });
        context.contribute::<dyn PersonalData>(people.clone())?;
        context.contribute::<dyn SubjectData>(people.clone())?;
        context.subscribe(Subscription::new(USER_DELETED, people))?;
        context.provide::<dyn api::Customers>(Arc::new(reader::Reader))
    }

    // Chế độ ngủ: module bị tắt (AUTOXIDE_MODULES) thì vẫn phải xuất / xoá dữ liệu cá nhân nó đang giữ.
    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        let people = Arc::new(People { outbox: None });
        context.personal_data(people.clone())?;
        context.subject_data(people.clone())?;
        context.on_user_deleted(people)
    }
}

/// Giữ gì, tới bao giờ. Hồ sơ giữ tới khi bị xoá: lâu không mua thì xoá cần biết lần mua cuối, là việc của module đơn hàng (`docs/DECISIONS.md`).
fn retention() -> [RetentionPolicy; 2] {
    [
        RetentionPolicy::new(
            "customers.profile",
            "Customers: name, contacts, birth date, addresses, group and labels. Kept until the customer is deleted, asks for it, or \
             deletes their account.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
        RetentionPolicy::new(
            "customers.note",
            "Internal notes of staff about customers. Kept as long as the customer.",
            DataCategory::Basic,
            Keep::UntilDeleted,
        ),
    ]
}
