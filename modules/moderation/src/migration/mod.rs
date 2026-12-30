//! Migration của module, theo thứ tự chạy. Đã phát hành thì không sửa: thêm file mới vào cuối.

mod m0001_create;
mod m0002_ai;
mod m0003_drop_ai_unit;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create::Migration),
        Box::new(m0002_ai::Migration),
        Box::new(m0003_drop_ai_unit::Migration),
    ]
}
