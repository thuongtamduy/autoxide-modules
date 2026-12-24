//! Index cho sitemap của endpoint công khai: các tệp sitemap là khoảng keyset theo id mục trong một (ngôn ngữ, loại),
//! nên đọc `(tenant_id, locale, kind, entry_id)` theo thứ tự id đi thẳng trong index, không sắp lại cả bảng.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0017_sitemap"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("content_published_sitemap_idx")
                .on("content_published", ["tenant_id", "locale", "kind", "entry_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("content_published_sitemap_idx", "content_published");
    }
}
