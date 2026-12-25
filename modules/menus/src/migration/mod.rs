//! Migration của module, theo thứ tự chạy. Migration đã phát hành không sửa: thêm file mới và một dòng cuối [`all`].

mod m0001_create_menu;
mod m0002_item_look;
mod m0003_item_feature;
mod m0004_item_term;
mod m0005_org;
mod m0006_item_catalog;
mod m0007_search;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_menu::Migration),
        Box::new(m0002_item_look::Migration),
        Box::new(m0003_item_feature::Migration),
        Box::new(m0004_item_term::Migration),
        Box::new(m0005_org::Migration),
        Box::new(m0006_item_catalog::Migration),
        Box::new(m0007_search::Migration),
    ]
}
