//! Code dùng chung của các module nghiệp vụ (`modules/*`). Đây không phải module và không nằm trong `modules/`.
//!
//! Được vào: thứ mà từ hai module trở lên cần với CÙNG luật, chỉ dựa trên phần ổn định của kernel. Không được vào: bảng, route,
//! quyền, event, migration, khái niệm của một ngành, và câu chữ gửi cho client. Mã lỗi (`<module>.…`) và câu của `FieldError` ở lại
//! module, vì bản dịch của chúng nằm trong `locales/vi.json` của module và luật `i18n` của core chỉ đọc mã nguồn module. Hàm ở
//! đây trả kết quả (`bool`, `Option`, [`languages::ListProblem`]) hoặc nhận sẵn lỗi của bên gọi. Chi tiết: `docs/DECISIONS.md`, mục
//! "Crate dùng chung".

pub mod caller;
pub mod contact;
pub mod csv;
pub mod languages;
pub mod parts;
#[doc(hidden)]
pub mod people_check;
pub mod scope;
pub mod settings;
pub mod slug;
pub mod text;

// Thư viện chỉ có mặt để bật sẵn tính năng (`Cargo.toml`): nêu tên ở đây để cargo không báo là khai thừa.
use {same_rand as _, same_reqwest as _, same_tracing_subscriber as _};

#[cfg(test)]
mod scope_tests;
