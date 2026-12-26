//! The server: every official Autoxide module, plus the business modules of this repository.
//!
//! `Autoxide::run` gives it the standard command line (`serve`, `migrate up`, `doctor`, `openapi`, `config`…).

use std::process::ExitCode;

fn main() -> ExitCode {
    autoxide::Autoxide::new()
        // Tên chương trình lấy từ `[[bin]] name` trong `server/Cargo.toml`: đổi tên chỉ sửa một chỗ đó.
        .name(env!("CARGO_BIN_NAME"))
        .version(env!("CARGO_PKG_VERSION"))
        // Mỗi module một dòng, theo thứ tự khởi động: module dùng trait của module khác đứng sau nó.
        .module(content::module)
        .module(menus::module)
        .module(engage::module)
        .module(catalog::module)
        .module(customers::module)
        .module(inventory::module)
        .module(orders::module)
        // CUỐI CÙNG: đọc phần khai trường của mọi module đứng trước nó. Module mới thì chèn lên trên dòng này.
        .module(moderation::module)
        .run()
}
