//! Index cho danh sách chuyên mục gốc (`GET /terms?root=true`): lọc `tenant_id = ? AND kind = 'category' AND parent_id
//! IS NULL`, sắp và phân trang theo `id`.
//!
//! Index một phần (`WHERE parent_id IS NULL`), không phải index thường có `parent_id` ở giữa: PostgreSQL không coi `IS
//! NULL` là "một giá trị cố định" khi xét thứ tự, nên với `(…, parent_id, id)` nó đọc hết chuyên mục gốc rồi sắp lại cho
//! mỗi trang. Cột `NULL` không nằm trong khoá index nên hai database cũng không khác nhau ở cách xếp `NULL`.
//!
//! Không thêm `org_id` vào khoá: index rộng hơn `content_term_kind_idx` thì SQLite (ước lượng theo độ rộng) chọn index cũ
//! và phải bỏ qua từng chuyên mục con. Phạm vi của người gọi lọc trên dòng: chuyên mục gốc ít, đọc thêm không đáng kể.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const NAME: &str = "content_term_root_idx";
const TABLE: &str = "content_term";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0022_term_root_index"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new(NAME).on(TABLE, ["tenant_id", "kind", "id"]).filter("\"parent_id\" IS NULL"),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(NAME, TABLE);
    }
}
