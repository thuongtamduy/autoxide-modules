//! Sắp và tìm ở danh sách công khai: giá theo từng khoảng giờ (`catalog_price_span`, `price_spans.rs`), index theo ngày mở bán, chỉ mục
//! tìm của chữ sản phẩm và từ đồng nghĩa (`search.rs`).
//!
//! `catalog_product_text.search_folded` đổi nghĩa: từ "tên và tóm tắt đã bỏ dấu" thành khoá từ của core (`word_key`), thêm thương hiệu, SKU, mã
//! vạch. Bước dữ liệu tính lại cho dòng có sẵn. Lùi thì cột còn nguyên khoá từ, bản cũ vẫn tìm được trên nó.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::search::{create_text_index, drop_text_index, word_key};
use uuid::Uuid;

use crate::entity;
use crate::price_plans::entity as plans;
use crate::price_spans::{self, Key};

/// Số sản phẩm mỗi lượt của các bước dữ liệu.
const BATCH: u64 = 200;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0019_sort_and_search"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("catalog_price_span")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("product_id"))
                .column(schema::uuid("variant_id"))
                .column(schema::uuid("org_id"))
                .column(schema::boolean("at_home"))
                .column(schema::boolean("whole"))
                .column(schema::string_len("currency", 3))
                .column(schema::big_integer("amount_minor"))
                .column(schema::timestamp_with_time_zone("starts_at"))
                .column(schema::timestamp_with_time_zone("ends_at")),
        );
        for (name, columns) in [
            // Sắp theo giá ở website của một nút, và ở website cả khách.
            (
                "catalog_price_span_org_idx",
                &["tenant_id", "org_id", "currency", "whole", "amount_minor", "product_id"][..],
            ),
            (
                "catalog_price_span_home_idx",
                &["tenant_id", "at_home", "currency", "whole", "amount_minor", "product_id"],
            ),
            // Lọc theo giá: từ một biến thể, một sản phẩm sang giá của nó. Đủ các cột so bằng, để SQLite chưa có thống kê cũng chọn index này
            // chứ không phải hai index trên.
            (
                "catalog_price_span_variant_idx",
                &["tenant_id", "variant_id", "whole", "currency", "org_id"],
            ),
            (
                "catalog_price_span_product_idx",
                &["tenant_id", "product_id", "whole", "currency", "org_id"],
            ),
        ] {
            plan.create_index(Index::new(name).on("catalog_price_span", columns.iter().copied()));
        }
        plan.data(FillSpans);
        plan.create_index(
            Index::new("catalog_product_opened_idx")
                .on("catalog_product", ["tenant_id", "status", "first_active_at", "id"])
                .live_only(),
        );
        plan.data(FillWordKeys);
        create_text_index(plan, "catalog_product_text", "search_folded");
        plan.create_table(
            Table::new("catalog_synonym")
                .column(schema::uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::text("terms"))
                .column(schema::timestamp_with_time_zone("created_at"))
                .column(schema::timestamp_with_time_zone("updated_at"))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("catalog_synonym");
        drop_text_index(plan, "catalog_product_text", "search_folded");
        plan.drop_index("catalog_product_opened_idx", "catalog_product");
        plan.drop_table("catalog_price_span");
    }
}

// Các bảng như bước dữ liệu của migration này thấy chúng: record của module theo schema hiện tại, còn migration chạy mãi trên schema của
// thời nó. Không khai ở `Manifest::records`.

#[derive(Record, Clone)]
#[record(table = "catalog_product", scope = tenant, soft_delete)]
struct Product {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    kind: String,
    status: String,
    brand_id: Option<Uuid>,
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
    active: bool,
    deleted_at: Option<Timestamp>,
    deleted_by: Option<Uuid>,
}

#[derive(Record)]
#[record(table = "catalog_price", scope = tenant)]
struct Price {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    variant_id: Uuid,
    currency: String,
    amount_minor: i64,
    tax_included: bool,
    applies_from: Option<Timestamp>,
}

#[derive(Record)]
#[record(table = "catalog_brand", scope = tenant)]
struct Brand {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
}

#[derive(Record)]
#[record(table = "catalog_product_text", scope = tenant, soft_delete)]
struct Text {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    product_id: Uuid,
    name: String,
    summary: String,
    search_folded: String,
    deleted_at: Option<Timestamp>,
    deleted_by: Option<Uuid>,
}

#[derive(Record)]
#[record(table = "catalog_price_plan", scope = tenant)]
struct PricePlan {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    product_id: Uuid,
    variant_id: Uuid,
    currency: String,
    price_list_id: Option<Uuid>,
    temporary: bool,
    amount_minor: i64,
    tax_included: bool,
    starts_at: Timestamp,
    ends_at: Option<Timestamp>,
    state: String,
    due_at: Option<Timestamp>,
    before_minor: Option<i64>,
    batch_id: Uuid,
    created_at: Timestamp,
}

async fn products_after(db: &MigrationDb<'_>, after: Uuid) -> Result<Vec<Product>, Error> {
    let find = db.find::<Product>().with_deleted().filter(Product::ID.gt(after));
    find.order_asc(Product::ID).limit(BATCH).all().await
}

/// Giá theo khoảng giờ của mọi hàng đang bán, gồm giá đặt riêng và giá đã hẹn: đúng những dòng `price_spans::sync` ghi, tính bằng chính hàm
/// của nó để hai bên không lệch. Chỉ cách ĐỌC là của schema lúc này.
struct FillSpans;

// `#[async_trait]`: `DataStep` được gọi qua `dyn`.
#[autoxide_kernel::async_trait]
impl DataStep for FillSpans {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let now = Timestamp::now();
        let mut after = Uuid::nil();
        loop {
            let products = products_after(db, after).await?;
            let Some(last) = products.last() else { return Ok(()) };
            after = last.id;
            let live = products.into_iter().filter(|product| product.deleted_at.is_none());
            let sold: Vec<Product> = live.filter(|product| product.status == "active").collect();
            fill(db, &sold, now).await?;
        }
    }
}

async fn fill(db: &MigrationDb<'_>, sold: &[Product], now: Timestamp) -> Result<(), Error> {
    let ids: Vec<Uuid> = sold.iter().map(|product| product.id).collect();
    let find = db.find::<Variant>().filter(Variant::ACTIVE.eq(true));
    let variants = find.filter(Variant::PRODUCT_ID.is_in(ids.clone())).all().await?;
    let of: HashMap<Uuid, Uuid> = variants.iter().map(|row| (row.id, row.product_id)).collect();
    let find = db.find::<Price>().filter(Price::VARIANT_ID.is_in(of.keys().copied()));
    let mut prices: HashMap<Uuid, Vec<entity::Price>> = HashMap::new();
    for price in find.all().await?.into_iter().map(entity::Price::from) {
        if let Some(product) = of.get(&price.variant_id).filter(|_| price_spans::chargeable(&price))
        {
            prices.entry(*product).or_default().push(price);
        }
    }
    let open = PricePlan::STATE.is_in(["waiting".to_owned(), "running".to_owned()]);
    let find = db.find::<PricePlan>().filter(open).filter(PricePlan::PRICE_LIST_ID.is_null());
    let mut plans: HashMap<Uuid, Vec<plans::PricePlan>> = HashMap::new();
    let mut units: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
    for plan in find.filter(PricePlan::PRODUCT_ID.is_in(ids)).all().await? {
        units.entry(plan.tenant_id.as_uuid()).or_default().insert(plan.org_id);
        plans.entry(plan.product_id).or_default().push(plan.into());
    }
    // Theo khách: tách khách giữ nguyên ID nút, nên hai khách có thể cùng có một nút, với các nút trên khác nhau.
    let mut chains = HashMap::new();
    for (tenant, units) in units {
        let above = price_spans::chains(db, TenantId::from_uuid(tenant), &units).await?;
        chains.insert(tenant, above);
    }
    let none = HashMap::new();
    for product in sold {
        let prices = prices.get(&product.id).map(Vec::as_slice).unwrap_or_default();
        let plans = plans.get(&product.id).map(Vec::as_slice).unwrap_or_default();
        let (prices, plans) = (prices.iter().collect::<Vec<_>>(), plans.iter().collect::<Vec<_>>());
        let of = (product.org_id, product.kind == "bundle");
        let chains = chains.get(&product.tenant_id.as_uuid()).unwrap_or(&none);
        for key in price_spans::wanted(of, &prices, &plans, chains, now) {
            insert(db, product, key).await?;
        }
    }
    Ok(())
}

impl From<Price> for entity::Price {
    fn from(row: Price) -> Self {
        entity::Price {
            id: row.id,
            tenant_id: row.tenant_id,
            variant_id: row.variant_id,
            currency: row.currency,
            amount_minor: row.amount_minor,
            compare_at_minor: None,
            tax_included: row.tax_included,
            applies_from: row.applies_from,
        }
    }
}

impl From<PricePlan> for plans::PricePlan {
    fn from(row: PricePlan) -> Self {
        plans::PricePlan {
            id: row.id,
            tenant_id: row.tenant_id,
            org_id: row.org_id,
            product_id: row.product_id,
            variant_id: row.variant_id,
            currency: row.currency,
            price_list_id: row.price_list_id,
            temporary: row.temporary,
            amount_minor: row.amount_minor,
            tax_included: row.tax_included,
            starts_at: row.starts_at,
            ends_at: row.ends_at,
            state: row.state,
            due_at: row.due_at,
            before_minor: row.before_minor,
            batch_id: row.batch_id,
            created_at: row.created_at,
        }
    }
}

/// Bước dữ liệu của core chỉ đọc và sửa được bằng record, chưa thêm dòng được: viết SQL.
async fn insert(db: &MigrationDb<'_>, product: &Product, key: Key) -> Result<(), Error> {
    let (variant_id, whole, org_id, currency, starts_at, ends_at, amount_minor) = key;
    let insert = "INSERT INTO catalog_price_span (id, tenant_id, product_id, variant_id, org_id, at_home, whole, currency, \
                  amount_minor, starts_at, ends_at) VALUES (:id, :owner, :product, :variant, :org, :at_home, :whole, :currency, \
                  :amount, :starts, :ends)";
    db.sql(insert)
        .bind("id", Uuid::now_v7())
        .bind("owner", product.tenant_id.as_uuid())
        .bind("product", product.id)
        .bind("variant", variant_id)
        .bind("org", org_id)
        .bind("at_home", org_id == product.org_id)
        .bind("whole", whole)
        .bind("currency", currency)
        .bind("amount", amount_minor)
        .bind("starts", starts_at)
        .bind("ends", ends_at)
        .execute()
        .await?;
    Ok(())
}

/// Khoá từ của mọi dòng chữ có sẵn, gồm cả dòng trong thùng rác. Tính trong Rust (bỏ dấu tiếng Việt), chạy lại cho cùng kết quả.
struct FillWordKeys;

#[autoxide_kernel::async_trait]
impl DataStep for FillWordKeys {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let products = products_after(db, after).await?;
            let Some(last) = products.last() else { return Ok(()) };
            after = last.id;
            let find = db.find::<Brand>();
            let find = find.filter(Brand::ID.is_in(products.iter().filter_map(|one| one.brand_id)));
            // Khoá là (khách, id): hai khách tách ra từ một có thể cùng giữ một ID, mỗi bên một tên.
            let brands = find.all().await?.into_iter();
            let brands: HashMap<(Uuid, Uuid), String> =
                brands.map(|row| ((row.tenant_id.as_uuid(), row.id), row.name)).collect();
            let ids: Vec<Uuid> = products.iter().map(|product| product.id).collect();
            let mut words: HashMap<Uuid, String> = HashMap::new();
            for product in &products {
                let owner = product.tenant_id.as_uuid();
                let brand = product.brand_id.and_then(|id| brands.get(&(owner, id)));
                words.insert(product.id, brand.cloned().unwrap_or_default());
            }
            let find = db.find::<Variant>().with_deleted().filter(Variant::ACTIVE.eq(true));
            for row in find.filter(Variant::PRODUCT_ID.is_in(ids.clone())).all().await? {
                let words = words.entry(row.product_id).or_default();
                for code in [Some(row.sku), row.barcode].into_iter().flatten() {
                    let whole: String = code.chars().filter(|one| one.is_alphanumeric()).collect();
                    *words = format!("{words} {code} {whole}");
                }
            }
            let find = db.find::<Text>().with_deleted().filter(Text::PRODUCT_ID.is_in(ids));
            let rows = find.all().await?.into_iter().map(|row| {
                let more = words.get(&row.product_id).map(String::as_str).unwrap_or_default();
                let search_folded = word_key(&format!("{} {more} {}", row.name, row.summary));
                Text { search_folded, ..row }
            });
            db.update_by_key(rows, [Text::SEARCH_FOLDED.updated()]).await?;
        }
    }
}
