//! Migration của module, theo thứ tự chạy. Migration đã phát hành không sửa: thêm file mới và một dòng cuối [`all`].

mod m0001_create_category;
mod m0002_create_brand;
mod m0003_create_product;
mod m0010_create_attribute;
mod m0011_create_attribute_value;
mod m0012_create_rule;
mod m0013_create_document;
mod m0014_collections;
mod m0015_address;
mod m0016_seo;
mod m0017_price_history;
mod m0018_price_plans;
mod m0019_sort_and_search;
mod m0020_create_export;
mod m0021_bundles_related;
mod m0022_digital;
mod m0023_ai_label;
mod m0024_restrictions_versions;
mod m0025_measures;
mod m0026_sale_notice;
mod m0027_find;
mod m0028_drop_export;
mod m0029_stock;
mod m0030_drop_restriction_copies;

use autoxide_kernel::migration::Migration;

pub(crate) fn all() -> Vec<Box<dyn Migration>> {
    vec![
        Box::new(m0001_create_category::Migration),
        Box::new(m0002_create_brand::Migration),
        Box::new(m0003_create_product::Migration),
        // Thuộc tính: m0010, m0011.
        Box::new(m0010_create_attribute::Migration),
        Box::new(m0011_create_attribute_value::Migration),
        //
        // Điều kiện bán theo luật: m0012, m0013.
        Box::new(m0012_create_rule::Migration),
        Box::new(m0013_create_document::Migration),
        // Bộ sưu tập.
        Box::new(m0014_collections::Migration),
        //
        // Địa chỉ và SEO: m0015, m0016.
        Box::new(m0015_address::Migration),
        Box::new(m0016_seo::Migration),
        //
        // Giá nâng cao.
        Box::new(m0017_price_history::Migration),
        Box::new(m0018_price_plans::Migration),
        //
        // Sắp và tìm.
        Box::new(m0019_sort_and_search::Migration),
        //
        // Nhập / xuất file.
        Box::new(m0020_create_export::Migration),
        //
        // Combo, gợi ý mua kèm.
        Box::new(m0021_bundles_related::Migration),
        //
        // Hàng số.
        Box::new(m0022_digital::Migration),
        //
        // Nhãn AI, người tạo: m0023.
        Box::new(m0023_ai_label::Migration),
        //
        // Ẩn vì lý do pháp lý, bản đã đăng: m0024.
        Box::new(m0024_restrictions_versions::Migration),
        // Lượng tịnh, hạn dùng, bảo hành, cách kho theo dõi.
        Box::new(m0025_measures::Migration),
        // Hàng bị ngừng bán đã báo cho ai chưa.
        Box::new(m0026_sale_notice::Migration),
        // Tìm kiếm chung và số liệu tổng quan.
        Box::new(m0027_find::Migration),
        // File xuất chuyển sang khung của core.
        Box::new(m0028_drop_export::Migration),
        // Lọc hàng còn / hết.
        Box::new(m0029_stock::Migration),
        // Sổ lệnh ẩn: bỏ hai cột nói dòng được chép từ đâu.
        Box::new(m0030_drop_restriction_copies::Migration),
    ]
}
