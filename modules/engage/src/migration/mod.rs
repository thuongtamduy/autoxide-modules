//! Migration của module, theo thứ tự chạy. Migration đã phát hành không sửa: thêm file mới và một dòng cuối [`all`].

mod m0001_base;
mod m0002_forms;
mod m0003_newsletter;
mod m0004_comments;
mod m0005_core_contracts;
mod m0006_relocation;
mod m0007_shared_keys;
mod m0008_find_and_figures;
mod m0009_arrivals;
mod m0010_tenants_stand_alone;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_base::Migration),
        Box::new(m0002_forms::Migration),
        Box::new(m0003_newsletter::Migration),
        Box::new(m0004_comments::Migration),
        Box::new(m0005_core_contracts::Migration),
        Box::new(m0006_relocation::Migration),
        Box::new(m0007_shared_keys::Migration),
        Box::new(m0008_find_and_figures::Migration),
        Box::new(m0009_arrivals::Migration),
        Box::new(m0010_tenants_stand_alone::Migration),
    ]
}
