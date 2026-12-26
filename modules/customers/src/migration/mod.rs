//! Migration của module, theo thứ tự chạy. Migration đã phát hành không sửa: thêm file mới và một dòng cuối [`all`].

mod m0001_create_customer;
mod m0002_address_group_label_note;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_customer::Migration),
        Box::new(m0002_address_group_label_note::Migration),
    ]
}
