//! Tìm kiếm chung và số liệu tổng quan (`find.rs`, `figures.rs`): chỉ mục tìm cho chữ của mục, bản đã đăng và tên chuyên mục / thẻ; index đếm
//! lịch hỏng gần đây.
//!
//! `search_folded` của mục và bản đã đăng đổi nghĩa: từ "chữ đã bỏ dấu" (m0019) thành khoá từ của core (`word_key`). Bước dữ liệu tính lại
//! cho dòng có sẵn. Lùi thì cột còn nguyên khoá từ: bản cũ vẫn tìm được trên nó, trừ dấu câu.

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::search::{create_text_index, drop_text_index, word_key};
use uuid::Uuid;

/// Dòng đọc mỗi lượt của bước dữ liệu.
const BATCH: u64 = 500;
const COLUMN: &str = "search_folded";
const TABLES: [&str; 3] = ["content_entry", "content_published", "content_term_text"];

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0032_find"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("content_term_text").add_column(schema::text(COLUMN).default("")),
        );
        // Điền trước, dựng chỉ mục sau: dựng một lần cho cả bảng rẻ hơn cập nhật từng dòng.
        plan.data(FillWordKeys);
        for table in TABLES {
            create_text_index(plan, table, COLUMN);
        }
        // Trên SQLite bộ tìm đọc trước vài dòng của khách theo khoá để chọn đường đi; không có index này thì nó phải sắp mọi bài đã đăng.
        plan.create_index(
            Index::new("content_published_entry_idx")
                .on("content_published", ["tenant_id", "entry_id"]),
        );
        plan.create_index(
            Index::new("content_schedule_finished_idx")
                .on("content_schedule", ["tenant_id", "status", "finished_at", "org_id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index("content_schedule_finished_idx", "content_schedule");
        plan.drop_index("content_published_entry_idx", "content_published");
        for table in TABLES.into_iter().rev() {
            drop_text_index(plan, table, COLUMN);
        }
        plan.alter_table(Alter::table("content_term_text").drop_column(COLUMN));
    }
}

// Các bảng như bước dữ liệu của migration này thấy chúng: record của module theo schema hiện tại, còn migration chạy mãi trên schema của
// thời nó. Không khai ở `Manifest::records`.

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

#[derive(Record)]
#[record(table = "content_term_text", scope = tenant)]
struct Name {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    search_folded: String,
}

/// Tính `search_folded` từ chính chữ của dòng, nên chạy lại cho cùng kết quả.
struct FillWordKeys;

#[autoxide_kernel::async_trait]
impl DataStep for FillWordKeys {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        drafts(db).await?;
        live(db).await?;
        names(db).await
    }
}

async fn drafts(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Draft>().filter(Draft::ID.gt(after)).order_asc(Draft::ID);
        let rows = find.limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.id;
        let filled = rows.into_iter().map(|row| {
            let search_folded = word_key(&format!("{} {}", row.title, row.excerpt));
            Draft { search_folded, ..row }
        });
        db.update_by_key(filled, [Draft::SEARCH_FOLDED.updated()]).await?;
    }
}

async fn live(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Live>().filter(Live::ENTRY_ID.gt(after)).order_asc(Live::ENTRY_ID);
        let rows = find.limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.entry_id;
        let filled = rows.into_iter().map(|row| {
            let search_folded = word_key(&format!("{} {}", row.title, row.excerpt));
            Live { search_folded, ..row }
        });
        db.update_by_key(filled, [Live::SEARCH_FOLDED.updated()]).await?;
    }
}

/// Khoá chính là (khách, id) và hai khách có thể giữ cùng một `id` (m0031): đi theo `id` thì hai dòng cùng `id` có thể nằm hai bên ranh giới của một
/// lô, nên mỗi lượt lấy trọn các dòng của `id` cuối.
async fn names(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Name>().filter(Name::ID.gt(after)).order_asc(Name::ID);
        let mut rows = find.limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.id;
        rows.retain(|row| row.id != after);
        rows.extend(db.find::<Name>().filter(Name::ID.eq(after)).all().await?);
        let filled = rows.into_iter().map(|row| Name { search_folded: word_key(&row.name), ..row });
        db.update_by_key(filled, [Name::SEARCH_FOLDED.updated()]).await?;
    }
}
