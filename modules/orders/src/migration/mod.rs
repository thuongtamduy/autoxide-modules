//! Migration của module, theo thứ tự chạy. Bản đã lên `main` thì không sửa: thêm file mới.

mod m0001_base;
mod m0002_no_cash;
// Không có `m0003`: hai nhánh làm song song đã chia số trước, và số 4 lên `main` trước. Migration mới luôn xếp cuối, không chen vào giữa các bản đã chạy.
mod m0004_discount_copy;
mod m0005_delivery;
mod m0006_points;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_base::Base),
        Box::new(m0002_no_cash::NoCash),
        Box::new(m0004_discount_copy::DiscountCopy),
        Box::new(m0005_delivery::Delivery),
        Box::new(m0006_points::Points),
    ]
}
