//! Migration của module, theo thứ tự chạy. Bản đã lên `main` thì không sửa: thêm file mới.

mod m0001_base;
mod m0002_restricted_goods;
mod m0003_compared_costs;
mod m0004_one_settings_row;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_base::Base),
        Box::new(m0002_restricted_goods::Migration),
        Box::new(m0003_compared_costs::Migration),
        Box::new(m0004_one_settings_row::Migration),
    ]
}
