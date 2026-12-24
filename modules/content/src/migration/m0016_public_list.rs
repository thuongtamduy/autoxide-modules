//! Index cho danh sách bài đã đăng của endpoint công khai: lọc theo (ngôn ngữ, loại), sắp theo ngày đăng rồi id —
//! keyset `(published_at, entry_id)` đi thẳng trong index, không sắp lại cả bảng.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0016_public_list"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("content_published_list_idx").on(
                "content_published",
                ["tenant_id", "locale", "kind", "published_at", "entry_id"],
            ),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("content_published_list_idx", "content_published");
    }
}
