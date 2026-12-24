//! Index cho câu "mục có SEO `noindex`" của sitemap (`sitemap.rs`): `(tenant_id, stage, noindex, entry_id)`.
//!
//! Sitemap index đọc id theo từng khối, mỗi khối loại mục `noindex`. PostgreSQL làm việc loại đó bằng cách nối với danh
//! sách mục `noindex` của khách; không có index này thì mỗi khối phải duyệt mọi dòng SEO để lọc ra vài dòng, nên tổng công
//! tăng theo bình phương số mục (200 000 mục: 3,5 giây, có index: 0,1 giây).

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0025_seo_noindex_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("content_seo_noindex_idx")
                .on("content_seo", ["tenant_id", "stage", "noindex", "entry_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("content_seo_noindex_idx", "content_seo");
    }
}
