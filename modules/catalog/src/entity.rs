//! Bảng `catalog_…`. Riêng của module: module khác hỏi qua `api::Catalog`.
//!
//! `scope = tenant`: handle `tenant.db()` tự lọc theo khách ở MỌI truy vấn. `soft_delete`: xoá là vào thùng rác, mọi truy vấn mặc
//! định chỉ thấy dòng còn sống.

use autoxide_kernel::db::{Record, TenantKey};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

/// Danh mục sản phẩm, dạng cây.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_category", scope = tenant)]
pub(crate) struct Category {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website); dữ liệu của cả khách mang nút gốc (`= tenant_id`).
    pub org_id: Uuid,
    pub parent_id: Option<Uuid>,
    /// Thứ tự giữa các danh mục cùng cha, nhỏ trước; bằng nhau thì theo thứ tự tạo.
    pub sort_order: i32,
    /// `false`: ẩn khỏi website, cùng mọi thứ dưới nó.
    pub visible: bool,
    /// Ảnh của danh mục (file của module `files`).
    pub image_file_id: Option<Uuid>,
    /// Khoá tìm của tìm kiếm chung (`search/finder.rs`).
    pub search_key: String,
    pub created_at: Timestamp,
    /// Đổi mỗi lần sửa; cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

/// Tên, slug, mô tả của danh mục trong một ngôn ngữ.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_category_text", scope = tenant)]
pub(crate) struct CategoryText {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub category_id: Uuid,
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub meta_title: String,
    pub meta_description: String,
    /// Trống: địa chỉ của chính trang. Dạng lưu: `seo/meta.rs`.
    pub canonical_url: String,
    pub noindex: bool,
    /// Chữ mô tả ảnh của danh mục.
    pub image_alt: String,
    /// `none`, `ai_assisted` hay `ai_generated` (`ai_label.rs`).
    pub ai_label: String,
}

/// Thương hiệu. Tên riêng nên không dịch.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_brand", scope = tenant)]
pub(crate) struct Brand {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub name: String,
    pub name_folded: String,
    pub slug: String,
    pub logo_file_id: Option<Uuid>,
    /// Khoá tìm của tìm kiếm chung (`search/finder.rs`).
    pub search_key: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Sản phẩm. `updated_at` là phiên bản của CẢ khối: bản dịch, biến thể, giá, danh mục, ảnh đổi thì nó đổi.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_product", scope = tenant, soft_delete)]
pub(crate) struct Product {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    /// `physical`, `digital`, `service` hay `bundle`.
    pub kind: String,
    /// `draft`, `active` hay `inactive`.
    pub status: String,
    pub brand_id: Option<Uuid>,
    /// Nhãn nhóm thuế suất, chỉ để module khác đọc.
    pub tax_category: Option<String>,
    /// Tuỳ chọn (màu, cỡ…) dạng JSON đã kiểm (`options.rs`).
    pub options: String,
    /// Lần đầu mở bán.
    pub first_active_at: Option<Timestamp>,
    /// Tên mọi ngôn ngữ, SKU, mã vạch đã bỏ dấu, cho ô tìm của trang quản trị.
    pub search_folded: String,
    /// Khoá tìm của tìm kiếm chung (`search/finder.rs`).
    pub search_key: String,
    /// Lý do luật miễn ghi nhãn cho hàng này, do một người xác nhận (`rules/pack/vn.json`, `exemptions`).
    pub label_exemption: Option<String>,
    /// Bảo hành, JSON đã kiểm (`variants_warranty.rs`).
    pub warranty: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Tài khoản, loại bên gọi, khoá API đã tạo nó: cho quyền `_own`. Không bao giờ đổi, trừ khi tài khoản bị xoá.
    pub created_by: Option<Uuid>,
    pub creator_kind: String,
    pub creator_key_id: Option<Uuid>,
    pub deleted_at: Option<Timestamp>,
    pub deleted_by: Option<Uuid>,
}

/// Chữ của sản phẩm trong một ngôn ngữ. Vào thùng rác cùng sản phẩm để nhả slug.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_product_text", scope = tenant, soft_delete)]
pub(crate) struct ProductText {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub summary: String,
    pub description: String,
    /// Đơn vị bán (cái, hộp, kg); trống khi không đặt.
    pub unit: String,
    /// Tên và tóm tắt đã bỏ dấu, cho ô tìm của website.
    pub search_folded: String,
    pub meta_title: String,
    pub meta_description: String,
    /// Trống: địa chỉ của chính trang. Dạng lưu: `seo/meta.rs`.
    pub canonical_url: String,
    pub noindex: bool,
    /// `none`, `ai_assisted` hay `ai_generated` (`ai_label.rs`).
    pub ai_label: String,
    /// Một người đã mở bán sản phẩm với đúng chữ này (chỉ khi có nhãn).
    pub ai_reviewed: bool,
    pub deleted_at: Option<Timestamp>,
    pub deleted_by: Option<Uuid>,
}

/// Cùng bảng `catalog_product_text`, mọi cột trừ mô tả (tới 20.000 ký tự mỗi ngôn ngữ) và SEO, cho danh sách. Chỉ đọc.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_product_text", scope = tenant, soft_delete)]
pub(crate) struct ProductTextLine {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub summary: String,
    pub unit: String,
    pub search_folded: String,
    pub ai_label: String,
    pub ai_reviewed: bool,
    pub deleted_at: Option<Timestamp>,
    pub deleted_by: Option<Uuid>,
}

impl From<ProductTextLine> for ProductText {
    /// Chữ với mô tả và SEO trống: chỉ để hiện trong danh sách, không bao giờ ghi lại.
    fn from(line: ProductTextLine) -> Self {
        ProductText {
            id: line.id,
            tenant_id: line.tenant_id,
            product_id: line.product_id,
            locale: line.locale,
            name: line.name,
            slug: line.slug,
            summary: line.summary,
            description: String::new(),
            unit: line.unit,
            search_folded: line.search_folded,
            meta_title: String::new(),
            meta_description: String::new(),
            canonical_url: String::new(),
            noindex: false,
            ai_label: line.ai_label,
            ai_reviewed: line.ai_reviewed,
            deleted_at: line.deleted_at,
            deleted_by: line.deleted_by,
        }
    }
}

/// Biến thể: thứ thật sự được bán. Vào thùng rác cùng sản phẩm để nhả SKU, mã vạch.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_variant", scope = tenant, soft_delete)]
pub(crate) struct Variant {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    /// Như người bán gõ.
    pub sku: String,
    /// `sku` viết hoa: duy nhất trong khách, không phân biệt hoa thường.
    pub sku_key: String,
    pub barcode: Option<String>,
    /// Giá trị của từng tuỳ chọn, JSON `{"color":"red"}`.
    pub options: String,
    /// `options` thành một chuỗi, để database giữ không trùng tổ hợp trong một sản phẩm.
    pub option_key: String,
    /// `false`: không bán, không hiện trên website.
    pub active: bool,
    /// Ảnh riêng của biến thể: một trong các ảnh của sản phẩm.
    pub image_file_id: Option<Uuid>,
    pub weight_grams: Option<i32>,
    pub length_mm: Option<i32>,
    pub width_mm: Option<i32>,
    pub height_mm: Option<i32>,
    /// Lượng tịnh, hạn dùng kể từ ngày sản xuất, kho theo dõi gì: đọc và ghi qua `variants_facts::Facts`.
    pub net_value: Option<i32>,
    pub net_unit: Option<String>,
    pub net_count: Option<i32>,
    pub shelf_life_value: Option<i32>,
    pub shelf_life_unit: Option<String>,
    pub track_lots: bool,
    pub track_serials: bool,
    pub track_expiry: bool,
    /// Điều kiện tải của hàng số: đọc qua `digital::Terms`.
    pub download_max: Option<i32>,
    pub download_days: Option<i32>,
    pub download_updates: String,
    pub deleted_at: Option<Timestamp>,
    pub deleted_by: Option<Uuid>,
}

/// Giá niêm yết của một biến thể trong một tiền tệ. Không tính toán gì ở đây (`prices.rs`). Giá người mua trả tại một nút còn tuỳ giá
/// đặt riêng: `price_plans.rs`.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_price", scope = tenant)]
pub(crate) struct Price {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub variant_id: Uuid,
    /// Mã ISO 4217.
    pub currency: String,
    /// Đơn vị nhỏ nhất của tiền tệ.
    pub amount_minor: i64,
    /// Giá so sánh do người bán gõ. Nay không nhận và không hiện (`price_plans/compare_at.rs`).
    pub compare_at_minor: Option<i64>,
    pub tax_included: bool,
    /// Áp dụng từ lúc này; `None`: đặt từ trước khi có cột này.
    pub applies_from: Option<Timestamp>,
}

/// Sản phẩm nằm ở danh mục nào; `sort_order` 0 là danh mục chính.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_product_category", scope = tenant)]
pub(crate) struct ProductCategory {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    pub category_id: Uuid,
    pub sort_order: i32,
}

/// Ảnh của sản phẩm (file của module `files`), theo thứ tự; ảnh đầu là ảnh đại diện.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_product_image", scope = tenant)]
pub(crate) struct ProductImage {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub product_id: Uuid,
    pub file_id: Uuid,
    pub sort_order: i32,
    /// Chữ mô tả ảnh, JSON `{"vi": "…"}`.
    pub alts: String,
}
