//! Tìm menu theo tên ở ô tìm kiếm chung: cột `search_text` (khoá từ của core, `find.rs`) và chỉ mục chữ của nó. Bước dữ liệu điền cột cho
//! menu có sẵn.

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::search::{create_text_index, drop_text_index, word_key};
use uuid::Uuid;

/// Số menu mỗi lượt của bước dữ liệu.
const BATCH: u64 = 500;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0007_search"
    }

    // Giá trị mặc định chỉ để thêm được cột NOT NULL vào bảng đã có dòng: bước dữ liệu ghi giá trị thật ngay sau đó.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("menus_menu").add_column(schema::text("search_text").default("")),
        );
        plan.data(Fill);
        create_text_index(plan, "menus_menu", "search_text");
    }

    fn down(&self, plan: &mut Plan) {
        drop_text_index(plan, "menus_menu", "search_text");
        plan.alter_table(Alter::table("menus_menu").drop_column("search_text"));
    }
}

/// Bảng như bước dữ liệu này thấy nó. Không khai ở `Manifest::records`: migration chạy mãi trên schema của thời nó.
#[derive(Record)]
#[record(table = "menus_menu", scope = tenant)]
struct Menu {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    search_text: String,
}

struct Fill;

// `#[async_trait]`: `DataStep` được gọi qua `dyn`.
#[autoxide_kernel::async_trait]
impl DataStep for Fill {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let find = db.find::<Menu>().filter(Menu::ID.gt(after));
            let rows = find.order_asc(Menu::ID).limit(BATCH).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            let filled =
                rows.into_iter().map(|row| Menu { search_text: word_key(&row.name), ..row });
            db.update_by_key(filled, [Menu::SEARCH_TEXT.updated()]).await?;
        }
    }
}
