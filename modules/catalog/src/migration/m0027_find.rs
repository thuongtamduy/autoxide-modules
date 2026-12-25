//! Tìm kiếm chung và số liệu tổng quan của core: khoá tìm của sản phẩm, danh mục, thương hiệu (`search/finder.rs`), và index để đếm hàng sắp bị
//! hay đã bị ngừng bán theo nút (`readiness/figures.rs`).

use std::collections::HashMap;

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::search::{create_text_index, drop_text_index};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::search::finder::{key_of, product_key};

const TABLES: [&str; 3] = ["catalog_product", "catalog_category", "catalog_brand"];
const ISSUES: &str = "catalog_sale_issue";
const ISSUES_INDEX: &str = "catalog_sale_issue_state_idx";
/// Số dòng mỗi lượt của bước dữ liệu; nhỏ khi test, để phần nối tiếp luôn được chạy.
const BATCH: u64 = if cfg!(test) { 3 } else { 200 };

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0027_find"
    }

    fn up(&self, plan: &mut Plan) {
        for table in TABLES {
            plan.alter_table(
                Alter::table(table).add_column(schema::text("search_key").default("")),
            );
        }
        plan.data(FillKeys);
        // Sau khi điền: dựng chỉ mục một lần rẻ hơn sửa nó theo từng dòng.
        for table in TABLES {
            create_text_index(plan, table, "search_key");
        }
        plan.create_index(Index::new(ISSUES_INDEX).on(ISSUES, ["tenant_id", "state", "org_id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(ISSUES_INDEX, ISSUES);
        for table in TABLES.into_iter().rev() {
            drop_text_index(plan, table, "search_key");
            plan.alter_table(Alter::table(table).drop_column("search_key"));
        }
    }
}

// Các bảng như bước dữ liệu của migration này thấy chúng (xem `m0019_sort_and_search.rs`). Không khai ở `Manifest::records`.

#[derive(Record)]
#[record(table = "catalog_product", scope = tenant, soft_delete)]
struct Product {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    search_key: String,
    deleted_at: Option<Timestamp>,
    deleted_by: Option<Uuid>,
}

#[derive(Record)]
#[record(table = "catalog_product_text", scope = tenant, soft_delete)]
struct ProductText {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    product_id: Uuid,
    locale: String,
    name: String,
    deleted_at: Option<Timestamp>,
    deleted_by: Option<Uuid>,
}

#[derive(Record)]
#[record(table = "catalog_variant", scope = tenant, soft_delete)]
struct Variant {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    product_id: Uuid,
    sku: String,
    barcode: Option<String>,
    deleted_at: Option<Timestamp>,
    deleted_by: Option<Uuid>,
}

#[derive(Record)]
#[record(table = "catalog_category", scope = tenant)]
struct Category {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    search_key: String,
}

#[derive(Record)]
#[record(table = "catalog_category_text", scope = tenant)]
struct CategoryText {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    category_id: Uuid,
    locale: String,
    name: String,
}

#[derive(Record)]
#[record(table = "catalog_brand", scope = tenant)]
struct Brand {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    search_key: String,
}

/// Khoá của mọi dòng có sẵn, gồm cả hàng trong thùng rác. Tính trong Rust (bỏ dấu tiếng Việt), chạy lại cho cùng kết quả.
///
/// Đi theo (ID, khách), không chỉ ID: tách khách CHÉP danh mục, thương hiệu dùng chung nên hai khách trong một database có thể cùng giữ một ID, mỗi bên
/// một tên. Chữ cũng ghép theo cả hai.
struct FillKeys;

// `#[async_trait]`: `DataStep` được gọi qua `dyn`.
#[autoxide_kernel::async_trait]
impl DataStep for FillKeys {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        products(db).await?;
        categories(db).await?;
        brands(db).await
    }
}

async fn products(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        // ID sản phẩm là khoá chính một mình nó: không hai khách nào trùng, nên đi theo ID là đủ.
        let find = db.find::<Product>().with_deleted().filter(Product::ID.gt(after));
        let rows = find.order_asc(Product::ID).limit(BATCH).all().await?;
        let Some(last) = rows.last() else { return Ok(()) };
        after = last.id;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let mut names: HashMap<Uuid, Vec<String>> = HashMap::new();
        let find = db.find::<ProductText>().with_deleted();
        let find = find.filter(ProductText::PRODUCT_ID.is_in(ids.clone()));
        for text in find.order_asc(ProductText::LOCALE).all().await? {
            names.entry(text.product_id).or_default().push(text.name);
        }
        let mut codes: HashMap<Uuid, Vec<String>> = HashMap::new();
        let find = db.find::<Variant>().with_deleted().filter(Variant::PRODUCT_ID.is_in(ids));
        for variant in find.order_asc(Variant::ID).all().await? {
            let codes = codes.entry(variant.product_id).or_default();
            codes.extend([Some(variant.sku), variant.barcode].into_iter().flatten());
        }
        let rows = rows.into_iter().map(|row| {
            let names = names.remove(&row.id).unwrap_or_default();
            let codes = codes.remove(&row.id).unwrap_or_default();
            let names = names.iter().map(String::as_str);
            Product { search_key: product_key(names, codes.iter().map(String::as_str)), ..row }
        });
        db.update_by_key(rows, [Product::SEARCH_KEY.updated()]).await?;
    }
}

async fn categories(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Category>().filter(Category::ID.gt(after)).order_asc(Category::ID);
        let ids = find.limit(BATCH).select((Category::ID,)).all().await?;
        let Some((last,)) = ids.last().copied() else { return Ok(()) };
        // Đọc lại cả khoảng: hai khách cùng giữ một ID mà lượt cắt ngang giữa hai dòng thì dòng sau bị bỏ sót.
        let within = Category::ID.gt(after);
        let rows = db.find::<Category>().filter(within).filter(Category::ID.lte(last));
        let rows = rows.all().await?;
        after = last;
        let find = db.find::<CategoryText>();
        let find = find.filter(CategoryText::CATEGORY_ID.is_in(rows.iter().map(|row| row.id)));
        let mut names: HashMap<(Uuid, Uuid), Vec<String>> = HashMap::new();
        for text in find.order_asc(CategoryText::LOCALE).all().await? {
            let owner = (text.tenant_id.as_uuid(), text.category_id);
            names.entry(owner).or_default().push(text.name);
        }
        let rows = rows.into_iter().map(|row| {
            let names = names.remove(&(row.tenant_id.as_uuid(), row.id)).unwrap_or_default();
            Category { search_key: key_of(names.iter().map(String::as_str)), ..row }
        });
        db.update_by_key(rows, [Category::SEARCH_KEY.updated()]).await?;
    }
}

async fn brands(db: &MigrationDb<'_>) -> Result<(), Error> {
    let mut after = Uuid::nil();
    loop {
        let find = db.find::<Brand>().filter(Brand::ID.gt(after)).order_asc(Brand::ID);
        let ids = find.limit(BATCH).select((Brand::ID,)).all().await?;
        let Some((last,)) = ids.last().copied() else { return Ok(()) };
        // Cả khoảng, như [`categories`].
        let rows = db.find::<Brand>().filter(Brand::ID.gt(after)).filter(Brand::ID.lte(last));
        let rows = rows.all().await?;
        after = last;
        let rows =
            rows.into_iter().map(|row| Brand { search_key: key_of([row.name.as_str()]), ..row });
        db.update_by_key(rows, [Brand::SEARCH_KEY.updated()]).await?;
    }
}
