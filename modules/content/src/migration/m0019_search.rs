//! Tìm kiếm bài (C18): cột `search_folded` (tiêu đề + tóm tắt, chữ thường, bỏ dấu — [`folded`]; m0032 đổi nghĩa) trên bản nháp
//! (`content_entry`) và bản đã đăng (`content_published`; danh sách công khai chỉ tìm trong bản đã đăng). Bước dữ
//! liệu điền cột cho các dòng có sẵn. Không index: tìm "chứa" (`LIKE '%…%'`) không dùng được index; nó lọc các dòng
//! mà index của danh sách (keyset) đã chọn.

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use modules_common::text::fold_words;
use uuid::Uuid;

/// Giá trị cột như bản này ghi: tiêu đề và tóm tắt đã bỏ dấu, ngăn bằng một dấu xuống dòng.
fn folded(title: &str, excerpt: &str) -> String {
    format!("{}\n{}", fold_words(title), fold_words(excerpt))
}

/// Dòng đọc mỗi lượt khi điền cột cho dữ liệu cũ.
const BATCH: u64 = 500;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0019_search"
    }

    // Giá trị mặc định chỉ để thêm được cột NOT NULL vào bảng đã có dòng; bước dữ liệu ghi giá trị thật ngay sau đó, và
    // mọi chỗ ghi tiêu đề / tóm tắt ghi luôn cột này.
    fn up(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.alter_table(
                Alter::table(table).add_column(schema::text("search_folded").default("")),
            );
        }
        plan.data(FillSearchFolded);
    }

    fn down(&self, plan: &mut Plan) {
        for table in TABLES.iter().rev() {
            plan.alter_table(Alter::table(table).drop_column("search_folded"));
        }
    }
}

/// Bảng có cột tìm kiếm.
const TABLES: [&str; 2] = ["content_entry", "content_published"];

/// Hai bảng như bước dữ liệu của migration này thấy chúng: chỉ các cột nó cần, theo schema lúc đó. Không phải record của
/// module (`entity::Entry`, `publish::Published`): record đó theo schema hiện tại, còn migration chạy mãi trên schema của
/// thời nó. Không khai ở `Manifest::records`.
#[derive(Record)]
#[record(table = "content_entry", scope = tenant)]
struct Draft {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    title: String,
    excerpt: String,
    search_folded: String,
}

#[derive(Record)]
#[record(table = "content_published", scope = tenant)]
struct Live {
    #[record(primary_key)]
    entry_id: Uuid,
    tenant_id: TenantKey,
    title: String,
    excerpt: String,
    search_folded: String,
}

/// Điền `search_folded` cho mọi dòng có sẵn của mọi khách. Cột tính trong Rust (bỏ dấu tiếng Việt) nên không viết được
/// bằng một câu `UPDATE` thuần SQL chạy như nhau trên hai database: đọc từng lô theo khoá (không nạp cả bảng),
/// `update_by_key` ghi mỗi lô bằng một câu. Giá trị tính từ chính dòng nên chạy lại cho cùng kết quả.
struct FillSearchFolded;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for FillSearchFolded {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        fill_drafts(db).await?;
        fill_live(db).await
    }
}

async fn fill_drafts(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Draft>().filter(Draft::ID.gt(after)).order_asc(Draft::ID);
        let rows = find.limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.id;
        let filled = rows
            .into_iter()
            .map(|row| Draft { search_folded: folded(&row.title, &row.excerpt), ..row });
        db.update_by_key(filled, [Draft::SEARCH_FOLDED.updated()]).await?;
    }
}

async fn fill_live(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Live>().filter(Live::ENTRY_ID.gt(after)).order_asc(Live::ENTRY_ID);
        let rows = find.limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.entry_id;
        let filled = rows
            .into_iter()
            .map(|row| Live { search_folded: folded(&row.title, &row.excerpt), ..row });
        db.update_by_key(filled, [Live::SEARCH_FOLDED.updated()]).await?;
    }
}
