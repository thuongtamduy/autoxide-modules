//! Migration của module, theo thứ tự chạy. Bản đã lên `main` thì không sửa: thêm file mới.

mod m0001_base;
mod m0002_no_cash;
mod m0003_delivery;
mod m0004_discount_copy;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_base::Base),
        Box::new(m0002_no_cash::NoCash),
        Box::new(m0003_delivery::Delivery),
        Box::new(m0004_discount_copy::DiscountCopy),
    ]
}
