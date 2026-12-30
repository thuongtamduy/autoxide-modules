//! Cài đặt khuyến mại: mỗi nút đúng một dòng. Trước đây một nút có thể mang thêm bản chép phần của các nút từng ở trên nó (`home_id`, `level`). Ở đây các dòng của một nút gộp làm một theo
//! đúng thứ tự mà bản trước đọc chúng, và lời khai hàng cấm khuyến mại CỘNG lại: nâng cấp không gỡ giới hạn hay lời khai nào.
//!
//! Lùi: hai cột trở lại, mỗi dòng là phần của chính nút nó. Các bản chép đã gộp thì không tách ra lại.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::time::Timestamp;
use serde_json::Value;
use uuid::Uuid;

const TABLE: &str = "promotions_settings";
const OLD_INDEX: &str = "promotions_settings_org_idx";
const INDEX: &str = "promotions_settings_unit_key";

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_one_settings_row"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(OneRow);
        // Bước trên đã ghi phần chung lên một dòng và nhận dòng đó là của chính nút; còn lại là bản chép.
        plan.sql("DELETE FROM promotions_settings WHERE home_id <> org_id");
        plan.drop_index(OLD_INDEX, TABLE);
        plan.create_index(Index::unique(INDEX).on(TABLE, ["tenant_id", "org_id"]));
        for column in ["home_id", "level"] {
            // migration-safety: lõi 0.10 đòi dừng mọi máy chủ của bản trước khi nâng cấp, nên không bản cũ nào còn đọc hai cột.
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }

    // Dựng lại cả bảng để hai cột về đúng chỗ cũ và không nhận `NULL`. `level` 1: bản trước tự đánh lại theo cây.
    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, TABLE);
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("home_id")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::integer("level").default(1)));
        plan.sql("UPDATE promotions_settings SET home_id = org_id");
        plan.rebuild_table(Rebuild::to(before()));
        plan.create_index(Index::new(OLD_INDEX).on(TABLE, ["tenant_id", "org_id"]));
    }
}

/// `promotions_settings` như m0002 để lại.
fn before() -> Table {
    Table::new(TABLE)
        .column(schema::pk_uuid("id"))
        .column(schema::uuid("tenant_id"))
        .column(schema::uuid("org_id"))
        .column(schema::uuid("home_id"))
        .column(schema::integer("level"))
        .column(schema::integer_null("max_percent"))
        .column(schema::integer_null("max_codes"))
        .column(schema::string_len_null("seller_name", 200))
        .column(schema::string_len_null("seller_address", 300))
        .column(schema::string_len_null("seller_phone", 32))
        .column(schema::string_len_null("area", 200))
        .column(schema::timestamp_with_time_zone("updated_at"))
        .column(schema::text("restricted_goods").default("[]"))
}

/// Bảng như bước dữ liệu của migration này thấy nó. Không khai ở `Manifest::records`.
#[derive(Record, Clone)]
#[record(table = "promotions_settings", scope = tenant)]
struct Settings {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    org_id: Uuid,
    home_id: Uuid,
    level: i32,
    max_percent: Option<i32>,
    max_codes: Option<i32>,
    seller_name: Option<String>,
    seller_address: Option<String>,
    seller_phone: Option<String>,
    area: Option<String>,
    restricted_goods: String,
    updated_at: Timestamp,
}

/// Ghi phần chung của các dòng cùng nút lên một dòng, dòng của chính nút nếu có. Bảng nhỏ: chỉ nút nào đặt gì mới có dòng.
struct OneRow;

// `#[async_trait]`: `DataStep` được gọi qua `dyn`.
#[autoxide_kernel::async_trait]
impl DataStep for OneRow {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut units: BTreeMap<(Uuid, Uuid), Vec<Settings>> = BTreeMap::new();
        for row in db.find::<Settings>().order_asc(Settings::ID).all().await? {
            units.entry((row.tenant_id.as_uuid(), row.org_id)).or_default().push(row);
        }
        for mut rows in units.into_values() {
            // Nút chỉ có đúng dòng của mình: không có gì để gộp.
            if rows.iter().all(|row| row.home_id == row.org_id) && rows.len() == 1 {
                continue;
            }
            // Dòng của chính nút trước, rồi các bản chép từ gần tới xa.
            rows.sort_by_key(|row| {
                (row.home_id != row.org_id, Reverse(row.level), Reverse(row.updated_at), row.id)
            });
            let kept = merged(&rows)?;
            db.update_by_key(
                [kept],
                [
                    Settings::HOME_ID.updated(),
                    Settings::MAX_PERCENT.updated(),
                    Settings::MAX_CODES.updated(),
                    Settings::SELLER_NAME.updated(),
                    Settings::SELLER_ADDRESS.updated(),
                    Settings::SELLER_PHONE.updated(),
                    Settings::AREA.updated(),
                    Settings::RESTRICTED_GOODS.updated(),
                    Settings::UPDATED_AT.updated(),
                ],
            )
            .await?;
        }
        Ok(())
    }
}

/// Một dòng nói thay cả `rows`: mỗi mục lấy của dòng đầu tiên có đặt, lời khai hàng cấm thì cộng.
fn merged(rows: &[Settings]) -> Result<Settings, Error> {
    let first = rows.first().ok_or_else(|| Error::internal("a unit without settings"))?;
    // So theo chữ của từng lời khai: cùng một lời khai thì mọi bản ghi nó giống hệt nhau.
    let mut goods = BTreeSet::new();
    for row in rows {
        let said: Vec<Value> =
            serde_json::from_str(&row.restricted_goods).map_err(Error::internal)?;
        goods.extend(said.iter().map(Value::to_string));
    }
    let goods: Vec<String> = goods.into_iter().collect();
    Ok(Settings {
        max_percent: rows.iter().find_map(|row| row.max_percent),
        max_codes: rows.iter().find_map(|row| row.max_codes),
        seller_name: rows.iter().find_map(|row| row.seller_name.clone()),
        seller_address: rows.iter().find_map(|row| row.seller_address.clone()),
        seller_phone: rows.iter().find_map(|row| row.seller_phone.clone()),
        area: rows.iter().find_map(|row| row.area.clone()),
        restricted_goods: format!("[{}]", goods.join(",")),
        updated_at: rows.iter().map(|row| row.updated_at).max().unwrap_or(first.updated_at),
        home_id: first.org_id,
        ..first.clone()
    })
}
