//! Tìm kiếm chung và số liệu tổng quan (`find.rs`, `figures.rs`): cột `search_text` (khoá từ của core) cùng chỉ mục chữ ở form, danh sách bản
//! tin, đợt gửi; hai index cho hai số đếm. Bước dữ liệu điền cột cho dòng có sẵn.

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::search::{create_text_index, drop_text_index, word_key};
use uuid::Uuid;

const FORM: &str = "engage_form";
const LIST: &str = "engage_newsletter_list";
const CAMPAIGN: &str = "engage_newsletter_campaign";
const SUBMISSION: &str = "engage_form_submission";
const SUBSCRIPTION: &str = "engage_newsletter_subscription";

/// Số dòng mỗi lượt của bước dữ liệu.
const BATCH: u64 = 500;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0008_find_and_figures"
    }

    // Giá trị mặc định chỉ để thêm được cột NOT NULL vào bảng đã có dòng: bước dữ liệu ghi giá trị thật ngay sau đó.
    fn up(&self, plan: &mut Plan) {
        for table in [FORM, LIST, CAMPAIGN] {
            let column = schema::text("search_text").default("");
            plan.alter_table(Alter::table(table).add_column(column));
        }
        plan.data(Fill);
        for table in [FORM, LIST, CAMPAIGN] {
            create_text_index(plan, table, "search_text");
        }
        // Bài chưa đọc của mọi form: ít so với cả bảng, nên trạng thái đứng trước nút.
        plan.create_index(
            Index::new("engage_form_submission_unread_idx")
                .on(SUBMISSION, ["tenant_id", "status", "org_id"]),
        );
        // Người đang nhận: đủ cột để đếm mà không đọc bảng, và người đứng đầu để tìm đăng ký của MỘT người theo trạng thái (lọc danh sách người đăng
        // ký) vẫn đi thẳng tới người đó. Nút hay trạng thái đứng đầu thì SQLite không có thống kê chọn nhầm index này cho câu đó và đi qua cả khách.
        // Nó thay index theo người của `m0003`, vốn là phần đầu của nó.
        plan.create_index(
            Index::new("engage_newsletter_subscription_receiving_idx")
                .on(SUBSCRIPTION, ["tenant_id", "subscriber_id", "status", "org_id"]),
        );
        plan.drop_index("engage_newsletter_subscription_person_idx", SUBSCRIPTION);
    }

    fn down(&self, plan: &mut Plan) {
        plan.create_index(
            Index::new("engage_newsletter_subscription_person_idx")
                .on(SUBSCRIPTION, ["tenant_id", "subscriber_id"]),
        );
        plan.drop_index("engage_newsletter_subscription_receiving_idx", SUBSCRIPTION);
        plan.drop_index("engage_form_submission_unread_idx", SUBMISSION);
        for table in [CAMPAIGN, LIST, FORM] {
            drop_text_index(plan, table, "search_text");
            plan.alter_table(Alter::table(table).drop_column("search_text"));
        }
    }
}

// Các bảng như bước dữ liệu này thấy chúng. Không khai ở `Manifest::records`: migration chạy mãi trên schema của thời nó.

#[derive(Record)]
#[record(table = "engage_form", scope = tenant)]
struct Form {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    key: String,
    name: String,
    search_text: String,
}

#[derive(Record)]
#[record(table = "engage_newsletter_list", scope = tenant)]
struct List {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    key: String,
    name: String,
    search_text: String,
}

#[derive(Record)]
#[record(table = "engage_newsletter_campaign", scope = tenant)]
struct Campaign {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    subject: String,
    search_text: String,
}

struct Fill;

// `#[async_trait]`: `DataStep` được gọi qua `dyn`.
#[autoxide_kernel::async_trait]
impl DataStep for Fill {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        forms(db).await?;
        lists(db).await?;
        campaigns(db).await
    }
}

async fn forms(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Form>().filter(Form::ID.gt(after));
        let rows = find.order_asc(Form::ID).limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.id;
        let rows = rows.into_iter().map(|row| {
            let search_text = word_key(&format!("{} {}", row.name, row.key));
            Form { search_text, ..row }
        });
        db.update_by_key(rows, [Form::SEARCH_TEXT.updated()]).await?;
    }
}

async fn lists(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<List>().filter(List::ID.gt(after));
        let rows = find.order_asc(List::ID).limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.id;
        let rows = rows.into_iter().map(|row| {
            let search_text = word_key(&format!("{} {}", row.name, row.key));
            List { search_text, ..row }
        });
        db.update_by_key(rows, [List::SEARCH_TEXT.updated()]).await?;
    }
}

async fn campaigns(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Campaign>().filter(Campaign::ID.gt(after));
        let rows = find.order_asc(Campaign::ID).limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.id;
        let rows =
            rows.into_iter().map(|row| Campaign { search_text: word_key(&row.subject), ..row });
        db.update_by_key(rows, [Campaign::SEARCH_TEXT.updated()]).await?;
    }
}
